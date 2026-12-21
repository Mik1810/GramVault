//! The GramVault entry in File Explorer's navigation pane (#52): a sparse
//! package, GramVault-Explorer.msix beside the executable, gives gramvault.exe
//! the identity File Explorer needs. GramVault pays for no code signing
//! certificate (#70): the package is signed with the project's own
//! certificate, GramVault-Explorer.cer beside it. Turning the setting on
//! trusts that certificate in the local machine's Trusted People (one
//! administrator prompt; it is no certificate authority and makes nothing
//! else trusted) and installs the package for the user; turning it off
//! removes both. The identity applies from the next launch.
use serde::Serialize;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::Foundation::Uri;
use windows::Management::Deployment::{AddPackageOptions, PackageManager};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, w};

const PACKAGE: &str = "GramVault.FileExplorer";
const PUBLISHER: &str = "CN=GramVault";
const MSIX: &str = "GramVault-Explorer.msix";
const CER: &str = "GramVault-Explorer.cer";

/// Turned off in this run: the package goes away once GramVault closes.
static REMOVAL_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The helper waiting for GramVault to close to remove the package.
static HELPER: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

/// Turned on again before closing: the removal waiting for the exit is
/// called off.
fn cancel_pending_removal() {
    if let Some(mut helper) = HELPER.lock().ok().and_then(|mut helper| helper.take()) {
        let _ = helper.kill();
        let _ = helper.wait();
    }
    REMOVAL_PENDING.store(false, std::sync::atomic::Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneStatus {
    /// The package and its certificate are beside the executable (an
    /// installation from the MSI, or a build that copied them).
    pub available: bool,
    /// The package is installed for this user.
    pub installed: bool,
    /// This process runs with the package's identity: the entry is shown.
    pub active: bool,
}

/// What happened when turning the entry on or off.
pub enum Outcome {
    Done,
    /// The administrator prompt was declined: nothing changed.
    Cancelled,
}

fn folder() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

pub fn status() -> PaneStatus {
    let available =
        folder().is_some_and(|folder| folder.join(MSIX).is_file() && folder.join(CER).is_file());
    PaneStatus {
        available,
        installed: installed().is_some()
            && !REMOVAL_PENDING.load(std::sync::atomic::Ordering::Relaxed),
        active: has_identity(),
    }
}

fn has_identity() -> bool {
    let mut length = 0u32;
    // Without identity: APPMODEL_ERROR_NO_PACKAGE; with it, the buffer is
    // too small for the name.
    let result = unsafe { GetCurrentPackageFullName(&mut length, None) };
    result.0 != 15700
}

/// GramVault runs from its Microsoft Store package (#70): an identity other
/// than this sparse package's. The Store updates it, and its own package
/// already gives the entry in the navigation pane.
pub fn from_store() -> bool {
    current_package().is_some_and(|name| !is_sparse_package(&name))
}

/// The full name of the package this process runs in, if any.
fn current_package() -> Option<String> {
    let mut length = 0u32;
    let _ = unsafe { GetCurrentPackageFullName(&mut length, None) };
    if length == 0 {
        return None;
    }
    let mut buffer = vec![0u16; length as usize];
    let result = unsafe {
        GetCurrentPackageFullName(&mut length, Some(windows::core::PWSTR(buffer.as_mut_ptr())))
    };
    if result.0 != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]))
}

/// A full name is `<name>_<version>_<architecture>_<resource>_<publisher id>`.
fn is_sparse_package(full_name: &str) -> bool {
    full_name.split('_').next() == Some(PACKAGE)
}

/// The full name of the package installed for this user.
fn installed() -> Option<HSTRING> {
    let manager = PackageManager::new().ok()?;
    let packages = manager
        .FindPackagesByUserSecurityIdNamePublisher(
            &HSTRING::new(),
            &HSTRING::from(PACKAGE),
            &HSTRING::from(PUBLISHER),
        )
        .ok()?;
    let package = packages.First().ok()?.next()?;
    package.Id().ok()?.FullName().ok()
}

fn file_uri(path: &Path) -> Result<Uri, String> {
    let text = format!("file:///{}", path.to_string_lossy().replace('\\', "/"));
    Uri::CreateUri(&HSTRING::from(text)).map_err(|error| error.to_string())
}

pub fn enable() -> Result<Outcome, String> {
    cancel_pending_removal();
    let folder = folder().ok_or("the executable folder is unknown")?;
    let (msix, cer) = (folder.join(MSIX), folder.join(CER));
    if !msix.is_file() || !cer.is_file() {
        return Err("the File Explorer package is not beside the executable".into());
    }
    let thumbprint = thumbprint(&cer)?;
    if !trusted(&thumbprint) {
        let arguments = format!("-addstore TrustedPeople \"{}\"", cer.display());
        if let Outcome::Cancelled = certutil_as_admin(&arguments)? {
            return Ok(Outcome::Cancelled);
        }
        if !trusted(&thumbprint) {
            return Err("the certificate was not trusted".into());
        }
    }
    let error = |error: windows::core::Error| format!("install the package: {error}");
    let manager = PackageManager::new().map_err(error)?;
    let options = AddPackageOptions::new().map_err(error)?;
    options
        .SetExternalLocationUri(&file_uri(&folder)?)
        .map_err(error)?;
    options.SetForceUpdateFromAnyVersion(true).map_err(error)?;
    // Replacing the package this process runs with would close it: the
    // update waits until GramVault is closed.
    options
        .SetDeferRegistrationWhenPackagesAreInUse(true)
        .map_err(error)?;
    let result = manager
        .AddPackageByUriAsync(&file_uri(&msix)?, &options)
        .and_then(|operation| operation.join())
        .map_err(error)?;
    let code = result.ExtendedErrorCode().map_err(error)?;
    if code.is_err() {
        let text = result
            .ErrorText()
            .map(|text| text.to_string())
            .unwrap_or_default();
        return Err(format!("install the package: {code:?} {text}"));
    }
    Ok(Outcome::Done)
}

pub fn disable() -> Result<Outcome, String> {
    // The certificate first: removing the package this process runs with
    // waits until GramVault is closed.
    if let Some(cer) = folder()
        .map(|folder| folder.join(CER))
        .filter(|cer| cer.is_file())
    {
        let thumbprint = thumbprint(&cer)?;
        if trusted(&thumbprint) {
            let hex: String = thumbprint
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect();
            if let Outcome::Cancelled =
                certutil_as_admin(&format!("-delstore TrustedPeople {hex}"))?
            {
                return Ok(Outcome::Cancelled);
            }
        }
    }
    if remove_package()? {
        REMOVAL_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(Outcome::Done)
}

/// Removes the package for this user; false when it was not installed.
fn remove_package() -> Result<bool, String> {
    let Some(full_name) = installed() else {
        return Ok(false);
    };
    if has_identity() {
        // Windows closes every process of a package it removes, this one
        // included, and its own deferred removal did not happen when tried.
        // A hidden helper waits for GramVault to close, then removes it.
        remove_after_exit(&full_name)?;
    } else {
        let error = |error: windows::core::Error| format!("remove the package: {error}");
        let manager = PackageManager::new().map_err(error)?;
        manager
            .RemovePackageAsync(&full_name)
            .and_then(|operation| operation.join())
            .map_err(error)?;
    }
    Ok(true)
}

/// Uninstalling, as the user: the package goes away.
pub fn remove_package_for_uninstall() {
    let _ = remove_package();
}

/// Starts a hidden PowerShell that waits for this process to end and then
/// removes the package. A command, not a script file: execution policies
/// do not apply. The package name is fixed and the full name comes from
/// Windows, so nothing outside GramVault reaches the command.
fn remove_after_exit(full_name: &HSTRING) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let name = full_name.to_string();
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character))
    {
        return Err("unexpected package name".into());
    }
    let command = format!(
        "Wait-Process -Id {} -ErrorAction SilentlyContinue; Remove-AppxPackage -Package '{name}'",
        std::process::id()
    );
    let helper = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &command,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| format!("remove the package after closing: {error}"))?;
    cancel_pending_removal();
    if let Ok(mut slot) = HELPER.lock() {
        *slot = Some(helper);
    }
    Ok(())
}

/// The SHA-1 thumbprint of the certificate file.
fn thumbprint(cer: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(cer).map_err(|error| error.to_string())?;
    unsafe {
        let context = CertCreateCertificateContext(X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, &bytes);
        if context.is_null() {
            return Err("the certificate file is not readable".into());
        }
        let mut hash = vec![0u8; 20];
        let mut length = hash.len() as u32;
        let read = CertGetCertificateContextProperty(
            context,
            CERT_SHA1_HASH_PROP_ID,
            Some(hash.as_mut_ptr() as *mut c_void),
            &mut length,
        );
        let _ = CertFreeCertificateContext(Some(context));
        read.map_err(|error| error.to_string())?;
        hash.truncate(length as usize);
        Ok(hash)
    }
}

/// True when the local machine's Trusted People hold this certificate.
fn trusted(thumbprint: &[u8]) -> bool {
    unsafe {
        let Ok(store) = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            CERT_QUERY_ENCODING_TYPE(0),
            None,
            CERT_OPEN_STORE_FLAGS(
                CERT_SYSTEM_STORE_LOCAL_MACHINE_ID << CERT_SYSTEM_STORE_LOCATION_SHIFT,
            ) | CERT_STORE_READONLY_FLAG
                | CERT_STORE_OPEN_EXISTING_FLAG,
            Some(w!("TrustedPeople").as_ptr() as *const c_void),
        ) else {
            return false;
        };
        let blob = CRYPT_INTEGER_BLOB {
            cbData: thumbprint.len() as u32,
            pbData: thumbprint.as_ptr() as *mut u8,
        };
        let found = CertFindCertificateInStore(
            store,
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            CERT_FIND_SHA1_HASH,
            Some(&blob as *const CRYPT_INTEGER_BLOB as *const c_void),
            None,
        );
        let here = !found.is_null();
        if here {
            let _ = CertFreeCertificateContext(Some(found));
        }
        let _ = CertCloseStore(Some(store), 0);
        here
    }
}

/// Runs certutil.exe as administrator (the Windows prompt) and waits.
fn certutil_as_admin(arguments: &str) -> Result<Outcome, String> {
    let system = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let file = HSTRING::from(system.join("System32").join("certutil.exe").as_os_str());
    let parameters = HSTRING::from(arguments);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        if error.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(Outcome::Cancelled);
        }
        return Err(format!("administrator step: {error}"));
    }
    let process = info.hProcess;
    let mut code = 1u32;
    unsafe {
        let waited = WaitForSingleObject(process, INFINITE);
        let read = GetExitCodeProcess(process, &mut code);
        let _ = CloseHandle(process);
        if waited != WAIT_OBJECT_0 || read.is_err() {
            return Err("administrator step: no exit code".into());
        }
    }
    if code != 0 {
        return Err(format!("administrator step: certutil exit code {code}"));
    }
    Ok(Outcome::Done)
}

#[cfg(test)]
mod tests {
    use super::is_sparse_package;

    #[test]
    fn only_the_sparse_package_is_told_apart_from_the_store_one() {
        assert!(is_sparse_package(
            "GramVault.FileExplorer_1.4.3.0_x64__91ch9jeq4nbmg"
        ));
        assert!(!is_sparse_package(
            "GramVault.GramVaultforDesktop_1.4.3.0_x64__fh35j8kaycsw0"
        ));
        assert!(!is_sparse_package(
            "GramVault.FileExplorerTest_1.0.0.0_x64__abc"
        ));
    }
}
