//! The only unsafe module in the adapter. ABI checked against pinned td_json_client.h.
//! TDLib is loaded at run time from an absolute path: `tdjson.dll` on Windows,
//! `libtdjson.so` on Linux. Only the loading differs; the four C functions
//! and their use are the same.
use crate::client::Transport;
use crate::requests::Error;
use std::ffi::{CStr, CString, c_char, c_void};
use std::marker::PhantomData;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static ACTIVE: AtomicBool = AtomicBool::new(false);
type Create = unsafe extern "C" fn() -> i32;
type Send = unsafe extern "C" fn(i32, *const c_char);
type Receive = unsafe extern "C" fn(f64) -> *const c_char;
type Execute = unsafe extern "C" fn(*const c_char) -> *const c_char;

#[cfg(windows)]
mod os {
    use std::ffi::{CStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    pub(super) fn load(path: &Path) -> Option<*mut c_void> {
        let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return None;
        }
        wide.push(0);
        // Absolute DLL path; safe DLL directory + OS defaults, never cwd/PATH.
        let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0x100 | 0x1000) };
        (!handle.is_null()).then_some(handle)
    }

    pub(super) fn symbol(handle: *mut c_void, name: &CStr) -> *mut c_void {
        unsafe { GetProcAddress(handle, name.as_ptr().cast()) }
    }

    pub(super) fn unload(handle: *mut c_void) {
        unsafe {
            FreeLibrary(handle);
        }
    }
}

#[cfg(unix)]
mod os {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    /// Resolve every symbol now, and keep them out of the global namespace.
    const RTLD_NOW: c_int = 2;
    const RTLD_LOCAL: c_int = 0;

    // In glibc since 2.34; libdl keeps older systems linking.
    #[link(name = "dl")]
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    pub(super) fn load(path: &Path) -> Option<*mut c_void> {
        // An absolute path containing a slash: dlopen never searches
        // LD_LIBRARY_PATH or the cwd for it.
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        (!handle.is_null()).then_some(handle)
    }

    pub(super) fn symbol(handle: *mut c_void, name: &CStr) -> *mut c_void {
        unsafe { dlsym(handle, name.as_ptr()) }
    }

    pub(super) fn unload(handle: *mut c_void) {
        unsafe {
            dlclose(handle);
        }
    }
}

struct Library {
    handle: *mut c_void,
    unload: bool,
}

impl Drop for Library {
    fn drop(&mut self) {
        if self.unload {
            // No client exists, or authorizationStateClosed was received.
            os::unload(self.handle);
            ACTIVE.store(false, Ordering::Release);
        }
        // An unclosed TDLib client may have running threads. Keep both the
        // module and process-global receive ownership pinned until exit.
    }
}

pub(crate) struct Native {
    library: Library,
    client: i32,
    send: Send,
    receive: Receive,
    // All functions, pointer copies and module teardown stay on one thread.
    _not_send: PhantomData<Rc<()>>,
}

impl Native {
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        if !path.is_absolute() {
            return Err(Error::Native);
        }
        if ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error::Native);
        }
        let Some(handle) = os::load(path) else {
            ACTIVE.store(false, Ordering::Release);
            return Err(Error::Native);
        };
        let mut library = Library {
            handle,
            unload: true,
        };
        let symbol = |name: &CStr| -> Result<*mut c_void, Error> {
            let pointer = os::symbol(handle, name);
            if pointer.is_null() {
                Err(Error::Native)
            } else {
                Ok(pointer)
            }
        };
        // Four exact x64 C signatures from the pinned header.
        let create: Create = unsafe { std::mem::transmute(symbol(c"td_create_client_id")?) };
        let send: Send = unsafe { std::mem::transmute(symbol(c"td_send")?) };
        let receive: Receive = unsafe { std::mem::transmute(symbol(c"td_receive")?) };
        let execute: Execute = unsafe { std::mem::transmute(symbol(c"td_execute")?) };
        let pointer = unsafe {
            execute(c"{\"@type\":\"setLogVerbosityLevel\",\"new_verbosity_level\":0}".as_ptr())
        };
        if pointer.is_null() {
            return Err(Error::Native);
        }
        // Copy before any further TDLib call can invalidate its storage.
        let owned = unsafe { CStr::from_ptr(pointer) }.to_bytes().to_owned();
        let value: serde_json::Value = serde_json::from_slice(&owned).map_err(|_| Error::Native)?;
        if value["@type"] != "ok" {
            return Err(Error::Native);
        }
        let client = unsafe { create() };
        if client <= 0 {
            return Err(Error::Native);
        }
        library.unload = false;
        Ok(Self {
            library,
            client,
            send,
            receive,
            _not_send: PhantomData,
        })
    }
}

impl Transport for Native {
    fn client_id(&self) -> i32 {
        self.client
    }

    fn send(&mut self, json: &str) -> Result<(), Error> {
        let request = CString::new(json).map_err(|_| Error::InvalidRequest)?;
        unsafe {
            (self.send)(self.client, request.as_ptr());
        }
        Ok(())
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, Error> {
        let pointer = unsafe { (self.receive)(timeout.as_secs_f64()) };
        if pointer.is_null() {
            return Ok(None);
        }
        // TDLib owns pointer. Return only Rust-owned bytes; no native borrow escapes.
        Ok(Some(
            unsafe { CStr::from_ptr(pointer) }.to_bytes().to_owned(),
        ))
    }

    fn confirmed_closed(&mut self) {
        self.library.unload = true;
    }
}
