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

/// Opens an existing folder in the system's file manager. The trailing
/// separator keeps Windows from running a program of the same name beside it.
pub fn open_folder(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || !std::fs::symlink_metadata(path)?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    imp::open(&path.join(""))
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
    /// The site's Download page, opened by the new-version notice (#82).
    Download,
}

impl WebPage {
    pub fn url(self) -> &'static str {
        match self {
            Self::MyTelegram => MY_TELEGRAM,
            Self::Guide => "https://mik1810.github.io/GramVault/guide/",
            Self::Privacy => "https://mik1810.github.io/GramVault/privacy",
            Self::Source => "https://github.com/Mik1810/GramVault",
            Self::Download => "https://mik1810.github.io/GramVault/download",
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

#[cfg(all(unix, not(target_os = "linux")))]
mod imp {
    use std::{io, path::Path, process::Command};

    pub(super) fn open(path: &Path) -> io::Result<()> {
        // The path is a separate argv element: no shell interpretation.
        Command::new("open").arg(path).spawn().map(drop)
    }
}

/// Linux: xdg-open, the desktop's own association, run with the AppImage's
/// variables removed. With them the default application could fail to start
/// and xdg-open then tried a browser too, so one file opened in two programs.
/// The OpenURI portal only stands in when xdg-open is missing: it answers
/// before any application starts, so it cannot report a file nothing opens,
/// and some desktops then show an empty "Open with" chooser (seen in WSLg).
#[cfg(target_os = "linux")]
mod imp {
    use std::{collections::HashMap, io, path::Path, process::Command, sync::mpsc, time::Duration};
    use zbus::{OwnedObjectPath, Variant};

    /// A portal that has not answered by then is treated as a failure.
    const PORTAL_WAIT: Duration = Duration::from_secs(10);

    pub(super) fn open(target: &Path) -> io::Result<()> {
        match xdg_open(target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => portal_open(target),
            other => other,
        }
    }

    fn portal_open(target: &Path) -> io::Result<()> {
        let web = target
            .to_str()
            .is_some_and(|text| text.starts_with("https://"));
        let file = if web {
            None
        } else {
            Some(std::fs::File::open(target)?)
        };
        let uri = target.to_string_lossy().into_owned();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(zbus::block_on(portal(uri, file)));
        });
        match receiver.recv_timeout(PORTAL_WAIT) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(io::Error::other(error)),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the desktop portal did not answer",
            )),
        }
    }

    async fn portal(uri: String, file: Option<std::fs::File>) -> zbus::Result<()> {
        let connection = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(
            &connection,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.OpenURI",
        )
        .await?;
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        match &file {
            Some(file) => {
                let fd = zbus::Fd::from(file);
                proxy
                    .call::<_, _, OwnedObjectPath>("OpenFile", &("", fd, options))
                    .await?;
            }
            None => {
                proxy
                    .call::<_, _, OwnedObjectPath>("OpenURI", &("", uri.as_str(), options))
                    .await?;
            }
        }
        Ok(())
    }

    fn xdg_open(target: &Path) -> io::Result<()> {
        let mut command = Command::new("xdg-open");
        // The path is a separate argv element: no shell interpretation.
        command.arg(target);
        if let Some(appdir) = std::env::var_os("APPDIR") {
            for (key, value) in super::outside_appimage(std::env::vars_os(), &appdir) {
                match value {
                    Some(value) => command.env(key, value),
                    None => command.env_remove(key),
                };
            }
        }
        command.spawn().map(drop)
    }
}

/// The environment changes that give a program started from inside an
/// AppImage the system's own environment: list variables lose the entries
/// under `appdir`, a variable pointing only inside it is removed, and so are
/// the AppImage's own markers and its GStreamer index. `None` removes the
/// variable.
#[cfg(any(test, target_os = "linux"))]
fn outside_appimage(
    vars: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    appdir: &std::ffi::OsStr,
) -> Vec<(std::ffi::OsString, Option<std::ffi::OsString>)> {
    use std::ffi::OsString;
    const MARKERS: [&str; 6] = [
        "APPDIR",
        "APPIMAGE",
        "ARGV0",
        "OWD",
        "GST_REGISTRY_1_0",
        "GST_REGISTRY_REUSE_PLUGIN_SCANNER",
    ];
    let appdir = appdir.to_string_lossy();
    let appdir = appdir.trim_end_matches('/');
    if appdir.is_empty() {
        return Vec::new();
    }
    let inside = |entry: &str| entry == appdir || entry.starts_with(&format!("{appdir}/"));
    let mut changes = Vec::new();
    for (key, value) in vars {
        if key.to_str().is_some_and(|key| MARKERS.contains(&key)) {
            changes.push((key, None));
            continue;
        }
        let text = value.to_string_lossy();
        if !text.contains(appdir) {
            continue;
        }
        let kept: Vec<&str> = text.split(':').filter(|entry| !inside(entry)).collect();
        if kept.iter().all(|entry| entry.is_empty()) {
            changes.push((key, None));
        } else if kept.len() != text.split(':').count() {
            changes.push((key, Some(OsString::from(kept.join(":")))));
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_started_from_an_appimage_get_the_system_environment() {
        use std::ffi::{OsStr, OsString};
        let vars = [
            ("PATH", "/tmp/.mount_GramVa/usr/bin:/usr/local/bin:/usr/bin"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_GramVa/usr/lib"),
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_GramVa/usr/share:/usr/local/share:/usr/share",
            ),
            (
                "GDK_PIXBUF_MODULE_FILE",
                "/tmp/.mount_GramVa/usr/lib/loaders.cache",
            ),
            ("APPIMAGE", "/home/user/GramVault.AppImage"),
            ("APPDIR", "/tmp/.mount_GramVa"),
            (
                "GST_REGISTRY_1_0",
                "/home/user/.cache/gramvault/gstreamer-registry.bin",
            ),
            (
                "GST_PLUGIN_SYSTEM_PATH_1_0",
                "/tmp/.mount_GramVa/usr/lib/gstreamer-1.0:/tmp/.mount_GramVa/usr/lib/gstreamer-1.0",
            ),
            ("HOME", "/home/user"),
            // Only a name that merely starts like the bundle: kept.
            ("OTHER", "/tmp/.mount_GramVault2/bin"),
        ]
        .map(|(key, value)| (OsString::from(key), OsString::from(value)));
        let changes = outside_appimage(vars, OsStr::new("/tmp/.mount_GramVa/"));
        let change = |key: &str| {
            changes
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_ref().map(|value| value.to_str().unwrap()))
        };
        assert_eq!(change("PATH"), Some(Some("/usr/local/bin:/usr/bin")));
        assert_eq!(change("LD_LIBRARY_PATH"), Some(None));
        assert_eq!(
            change("XDG_DATA_DIRS"),
            Some(Some("/usr/local/share:/usr/share"))
        );
        assert_eq!(change("GDK_PIXBUF_MODULE_FILE"), Some(None));
        assert_eq!(change("APPIMAGE"), Some(None));
        assert_eq!(change("APPDIR"), Some(None));
        assert_eq!(change("GST_REGISTRY_1_0"), Some(None));
        assert_eq!(change("GST_PLUGIN_SYSTEM_PATH_1_0"), Some(None));
        assert_eq!(change("HOME"), None);
        assert_eq!(change("OTHER"), None);
        assert!(outside_appimage([], OsStr::new("")).is_empty());
    }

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

    #[test]
    fn only_an_existing_folder_is_opened_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"x").unwrap();
        for target in [
            Path::new("relative"),
            file.as_path(),
            &dir.path().join("missing"),
        ] {
            assert!(open_folder(target).is_err());
        }
    }
}
