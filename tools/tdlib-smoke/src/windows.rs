use serde_json::Value;
use std::ffi::{CStr, CString, c_char, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
    may_unload: bool,
}

impl Library {
    fn open(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("DLL path must be absolute".into());
        }
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err("DLL path contains NUL".into());
        }
        wide.push(0);
        // Search only the explicitly selected DLL directory and safe OS defaults, not cwd/PATH.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0x100 | 0x1000) };
        if module.is_null() {
            return Err(format!(
                "cannot load DLL: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self {
            handle: module,
            may_unload: true,
        })
    }

    fn symbol(&self, name: &CStr) -> Result<*mut c_void, String> {
        let address = unsafe { GetProcAddress(self.handle, name.as_ptr().cast()) };
        if address.is_null() {
            Err(format!(
                "required symbol missing: {}",
                name.to_string_lossy()
            ))
        } else {
            Ok(address)
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if self.may_unload {
            unsafe { FreeLibrary(self.handle) };
        }
    }
}

fn copy_response(pointer: *const c_char) -> Result<Option<Value>, String> {
    if pointer.is_null() {
        return Ok(None);
    }
    // TDLib owns this storage. Copy it before the next receive/execute invocation.
    let owned = unsafe { CStr::from_ptr(pointer) }.to_bytes().to_owned();
    serde_json::from_slice(&owned)
        .map(Some)
        .map_err(|error| format!("invalid TDLib JSON: {error}"))
}

pub fn run() -> Result<(), String> {
    let mut arguments = std::env::args_os().skip(1);
    let path = arguments
        .next()
        .ok_or("usage: gramvault-tdlib-smoke ABSOLUTE_DLL_PATH")?;
    if arguments.next().is_some() {
        return Err("expected exactly one DLL path".into());
    }
    let mut library = Library::open(&PathBuf::from(path))?;
    // Signatures are fixed by the pinned td_json_client.h and the x64 C ABI.
    let create: Create = unsafe { std::mem::transmute(library.symbol(c"td_create_client_id")?) };
    let send: Send = unsafe { std::mem::transmute(library.symbol(c"td_send")?) };
    let receive: Receive = unsafe { std::mem::transmute(library.symbol(c"td_receive")?) };
    let execute: Execute = unsafe { std::mem::transmute(library.symbol(c"td_execute")?) };
    let logging =
        CString::new(r#"{"@type":"setLogVerbosityLevel","new_verbosity_level":0}"#).unwrap();
    let result = copy_response(unsafe { execute(logging.as_ptr()) })?;
    if result.as_ref().and_then(|value| value["@type"].as_str()) != Some("ok") {
        return Err("could not configure TDLib logging".into());
    }
    let client = unsafe { create() };
    if client <= 0 {
        return Err("TDLib did not create a client".into());
    }
    // Any error after client creation must keep the library resident until process exit.
    library.may_unload = false;
    let version_request =
        CString::new(r#"{"@type":"getOption","name":"version","@extra":"smoke-version"}"#).unwrap();
    unsafe { send(client, version_request.as_ptr()) };
    let deadline = Instant::now() + Duration::from_secs(30);
    let close_request = CString::new(r#"{"@type":"close","@extra":"smoke-close"}"#).unwrap();
    let mut version = None;
    let mut closing = false;
    let mut closed = false;
    while Instant::now() < deadline {
        let response = copy_response(unsafe { receive(0.25) })?;
        let Some(response) = response else { continue };
        if response["@client_id"].as_i64() != Some(i64::from(client)) {
            continue;
        }
        if response["@extra"] == "smoke-version" {
            if response["@type"] == "optionValueString" {
                version = response["value"].as_str().map(str::to_owned);
            }
            unsafe { send(client, close_request.as_ptr()) };
            closing = true;
        }
        if response["@type"] == "updateAuthorizationState"
            && response["authorization_state"]["@type"] == "authorizationStateClosed"
        {
            closed = true;
            break;
        }
        if !closing && Instant::now() + Duration::from_secs(3) >= deadline {
            unsafe { send(client, close_request.as_ptr()) };
            closing = true;
        }
    }
    // Never unload a DLL while its client may still own running threads.
    if !closed {
        return Err("timeout waiting for authorizationStateClosed".into());
    }
    library.may_unload = true;
    let version = version.ok_or("version response missing before client close")?;
    println!(
        "{}",
        serde_json::json!({"status":"ok", "version":version, "symbols":4, "closed":true})
    );
    Ok(())
}
