//! Hands a local file to the system association (#17). The path is passed as
//! one structured argument; no shell or command line is ever built from a
//! remote file name.
use std::{io, path::Path};

/// Opens an existing regular file with its associated application.
pub fn open_with_default_app(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || !std::fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    imp::open(path)
}

/// Where users create their API credentials.
pub const MY_TELEGRAM: &str = "https://my.telegram.org";

/// The only web pages GramVault opens. They are constants, so no page or
/// message can make the app open another address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebPage {
    MyTelegram,
    Guide,
    Privacy,
    Source,
    /// Where new versions are published; the update notice opens it, never
    /// an address that came from the network.
    Releases,
}

impl WebPage {
    pub fn url(self) -> &'static str {
        match self {
            Self::MyTelegram => MY_TELEGRAM,
            Self::Guide => "https://mik1810.github.io/GramVault/guide/",
            Self::Privacy => "https://mik1810.github.io/GramVault/privacy",
            Self::Source => "https://github.com/Mik1810/GramVault",
            Self::Releases => "https://github.com/Mik1810/GramVault/releases",
        }
    }
}

/// Opens one of the fixed [`WebPage`]s in the default browser.
pub fn open_web_page(page: WebPage) -> io::Result<()> {
    imp::open(Path::new(page.url()))
}

/// Opens [`MY_TELEGRAM`] in the default browser.
pub fn open_my_telegram() -> io::Result<()> {
    open_web_page(WebPage::MyTelegram)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::{ffi::c_void, io, os::windows::ffi::OsStrExt, path::Path};

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut c_void;
    }

    fn wide(text: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
        let mut value: Vec<u16> = text.encode_wide().collect();
        if value.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        value.push(0);
        Ok(value)
    }

    pub(super) fn open(path: &Path) -> io::Result<()> {
        const SW_SHOWNORMAL: i32 = 1;
        let operation = wide("open".as_ref())?;
        let file = wide(path.as_os_str())?;
        // SAFETY: both strings are NUL-terminated and outlive the call; null
        // parameters and directory are documented as optional.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // Values above 32 mean success (HINSTANCE compatibility contract).
        if result as usize > 32 {
            Ok(())
        } else {
            Err(io::Error::other("no application could open the file"))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::{io, path::Path, process::Command};

    pub(super) fn open(path: &Path) -> io::Result<()> {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        // The path is a separate argv element: no shell interpretation.
        Command::new(program).arg(path).spawn().map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_missing_and_directory_targets_are_refused() {
        assert_eq!(
            open_with_default_app(Path::new("relative.txt"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        let dir = tempfile::tempdir().unwrap();
        assert!(open_with_default_app(&dir.path().join("missing")).is_err());
        assert_eq!(
            open_with_default_app(dir.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
