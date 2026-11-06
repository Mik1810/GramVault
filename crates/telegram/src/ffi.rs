//! The only unsafe module in the adapter. ABI checked against pinned td_json_client.h.
use crate::client::Transport;
use crate::requests::Error;
use std::path::Path;
use std::time::Duration;

#[cfg(not(windows))]
pub(crate) struct Native;

#[cfg(not(windows))]
impl Native {
    pub(crate) fn open(_: &Path) -> Result<Self, Error> {
        Err(Error::Native)
    }
}

#[cfg(not(windows))]
impl Transport for Native {
    fn client_id(&self) -> i32 {
        0
    }
    fn send(&mut self, _: &str) -> Result<(), Error> {
        Err(Error::Native)
    }
    fn receive(&mut self, _: Duration) -> Result<Option<Vec<u8>>, Error> {
        Err(Error::Native)
    }
    fn confirmed_closed(&mut self) {}
}

#[cfg(windows)]
pub(crate) use windows::Native;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::marker::PhantomData;
    use std::os::windows::ffi::OsStrExt;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};

    static ACTIVE: AtomicBool = AtomicBool::new(false);
    type Create = unsafe extern "C" fn() -> i32;
    type Send = unsafe extern "C" fn(i32, *const c_char);
    type Receive = unsafe extern "C" fn(f64) -> *const c_char;
    type Execute = unsafe extern "C" fn(*const c_char) -> *const c_char;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    struct Library {
        handle: *mut c_void,
        unload: bool,
    }

    impl Drop for Library {
        fn drop(&mut self) {
            if self.unload {
                // No client exists, or authorizationStateClosed was received.
                unsafe {
                    FreeLibrary(self.handle);
                }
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
            let mut path: Vec<_> = path.as_os_str().encode_wide().collect();
            if path.contains(&0) {
                return Err(Error::Native);
            }
            path.push(0);
            if ACTIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err(Error::Native);
            }
            // Absolute DLL path; safe DLL directory + OS defaults, never cwd/PATH.
            let handle =
                unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), 0x100 | 0x1000) };
            if handle.is_null() {
                ACTIVE.store(false, Ordering::Release);
                return Err(Error::Native);
            }
            let mut library = Library {
                handle,
                unload: true,
            };
            let symbol = |name: &CStr| -> Result<*mut c_void, Error> {
                let pointer = unsafe { GetProcAddress(handle, name.as_ptr().cast()) };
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
            let value: serde_json::Value =
                serde_json::from_slice(&owned).map_err(|_| Error::Native)?;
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
}
