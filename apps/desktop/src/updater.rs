//! Updates from the app (#82): GramVault downloads a newer version from the
//! GitHub release, checks it and installs it when the user says so.
//!
//! Only the MSI and the AppImage update themselves; the Microsoft Store
//! package, Flatpak, the .deb and development builds keep the notice that
//! opens the Download page.
//!
//! Every package carries two signatures (crates/update-signature): Tauri's
//! updater checks the SLH-DSA one while downloading, and the package is kept
//! only when both the SLH-DSA and the Ed25519 signature hold for the version
//! announced. Tauri checks the SLH-DSA one again before installing.
//!
//! Where the updates are read from is fixed in tauri.conf.json at build time.

use gramvault_update_signature::{PublicKeys, manifest_signatures, verify};
use serde::Serialize;
use std::sync::Mutex;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The package checked and waiting to be installed.
#[derive(Default)]
pub struct UpdateState(Mutex<Option<(Update, Vec<u8>)>>);

/// The updater target of this copy of GramVault, when it updates itself.
fn target() -> Option<&'static str> {
    use tauri::utils::config::BundleType;
    let bundle = tauri::utils::platform::bundle_type();
    #[cfg(windows)]
    {
        if crate::explorer::pane::from_store() {
            return None;
        }
        (bundle == Some(BundleType::Msi)).then_some(gramvault_update_signature::WINDOWS_MSI)
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("FLATPAK_ID").is_some() || std::env::var_os("APPIMAGE").is_none() {
            return None;
        }
        (bundle == Some(BundleType::AppImage)).then_some(gramvault_update_signature::LINUX_APPIMAGE)
    }
}

/// Whether this copy updates itself; otherwise the notice opens the Download page.
#[tauri::command]
pub fn update_supported() -> bool {
    target().is_some()
}

/// Download progress, for the notice.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    done: u64,
    total: Option<u64>,
}

/// Why an update stopped, for the notice: `busy` (transfers still running,
/// the install waits), `none` (no update in latest.json), `unverified` (a
/// signature or the signed version did not hold), `failed`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateError {
    code: &'static str,
    detail: String,
}

impl UpdateError {
    fn failed(detail: impl ToString) -> Self {
        Self {
            code: "failed",
            detail: detail.to_string(),
        }
    }

    fn unverified(detail: impl ToString) -> Self {
        Self {
            code: "unverified",
            detail: detail.to_string(),
        }
    }

    /// Tauri's own SLH-DSA check failing is `unverified` too.
    fn from_updater(error: tauri_plugin_updater::Error) -> Self {
        use tauri_plugin_updater::Error;
        match error {
            Error::Minisign(_)
            | Error::SignedVersionMismatch { .. }
            | Error::MissingSignedVersion => Self::unverified(error),
            error => Self::failed(error),
        }
    }
}

/// Downloads the newest version and checks both its signatures. Returns the
/// version, kept until `update_install`.
#[tauri::command]
pub async fn update_download(
    app: AppHandle,
    state: tauri::State<'_, UpdateState>,
    progress: Channel<Progress>,
) -> Result<String, UpdateError> {
    let target = target().ok_or_else(|| UpdateError::failed("this copy does not update itself"))?;
    let handle = app.clone();
    let updater = app
        .updater_builder()
        .target(target)
        // Windows: the installer ends the process at once; close the vault,
        // TDLib and the File Explorer folders first, as on a normal exit.
        .on_before_exit(move || crate::shutdown(&handle))
        .build()
        .map_err(UpdateError::failed)?;
    let update = updater
        .check()
        .await
        .map_err(UpdateError::from_updater)?
        .ok_or(UpdateError {
            code: "none",
            detail: String::new(),
        })?;
    let mut done = 0u64;
    let bytes = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                let _ = progress.send(Progress { done, total });
            },
            || {},
        )
        .await
        .map_err(UpdateError::from_updater)?;
    // The second signature, and the first one again, from the same entry
    // of latest.json Tauri used.
    let signatures = manifest_signatures(&update.raw_json, target)
        .ok_or_else(|| UpdateError::unverified("latest.json has no Ed25519 signature"))?;
    if signatures.slh_dsa != update.signature {
        return Err(UpdateError::unverified(
            "latest.json changed while downloading",
        ));
    }
    verify(&bytes, &update.version, &signatures, &PublicKeys::release())
        .map_err(UpdateError::unverified)?;
    let version = update.version.clone();
    *state.0.lock().unwrap_or_else(|e| e.into_inner()) = Some((update, bytes));
    Ok(version)
}

/// Installs the package downloaded, unless a transfer is still running
/// (`busy`: the notice waits and asks again). Windows: the installer
/// replaces GramVault and starts it again. Linux: the AppImage is replaced
/// and GramVault restarts.
#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    state: tauri::State<'_, UpdateState>,
) -> Result<(), UpdateError> {
    if work_running(&app.state::<crate::ipc::LiveState>().core.status()) {
        return Err(UpdateError {
            code: "busy",
            detail: String::new(),
        });
    }
    let (update, bytes) = state
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or_else(|| UpdateError::failed("nothing downloaded"))?;
    // Windows does not come back from here when the installer starts.
    update.install(&bytes).map_err(UpdateError::from_updater)?;
    #[cfg(target_os = "linux")]
    {
        crate::shutdown(&app);
        if let Err(error) = relaunch_appimage() {
            eprintln!("gramvault: starting the updated AppImage: {error}");
            // Tauri's own restart, which keeps the old image's environment.
            app.restart();
        }
        // Closed already: leaving through Tauri would close again and could
        // remove the single-instance socket the new GramVault just made.
        std::process::exit(0);
    }
    #[cfg(not(target_os = "linux"))]
    Ok(())
}

/// Linux: starts the AppImage just replaced, in its own process group and
/// from the folder the old one was started in, with the environment of the
/// session rather than the one the old image's AppRun built: inherited, its
/// paths into the old mount would keep that mount alive and reach the new
/// GramVault (libraries, GTK schemas).
#[cfg(target_os = "linux")]
fn relaunch_appimage() -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let missing = |name| std::io::Error::other(format!("{name} is not set"));
    let appimage = std::env::var_os("APPIMAGE").ok_or_else(|| missing("APPIMAGE"))?;
    let appdir = std::env::var("APPDIR").map_err(|_| missing("APPDIR"))?;
    let mut command = Command::new(appimage);
    command
        .args(std::env::args_os().skip(1))
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    for (key, value) in std::env::vars_os() {
        match (key.to_str(), value.to_str()) {
            (Some(key), Some(value)) => {
                if let Some(value) = session_value(key, value, &appdir) {
                    command.env(key, value);
                }
            }
            // Not text: nothing of the image's, kept as it is.
            _ => {
                command.env(key, value);
            }
        }
    }
    if let Some(folder) = std::env::var_os("OWD") {
        command.current_dir(folder);
    }
    // Only standard input, output and error go to the new GramVault: the
    // old image's runtime left its mount folder and a pipe open, and
    // inherited they would keep the old image mounted.
    // SAFETY: between fork and exec only close_range and close run, both
    // async-signal-safe, and nothing is allocated.
    unsafe {
        command.pre_exec(|| {
            if libc::close_range(3, libc::c_uint::MAX, 0) != 0 {
                for fd in 3..4096 {
                    libc::close(fd);
                }
            }
            Ok(())
        });
    }
    command.spawn().map(|_| ())
}

/// A variable as the session had it before the AppImage started: the
/// entries of a `:` list that point into the image (`appdir`) are left out,
/// and so is a variable left with none, or one the image's runtime sets.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn session_value(key: &str, value: &str, appdir: &str) -> Option<String> {
    if matches!(key, "APPDIR" | "APPIMAGE" | "ARGV0" | "OWD" | "PWD") {
        return None;
    }
    if !value.contains(appdir) {
        return Some(value.to_string());
    }
    let kept: Vec<&str> = value
        .split(':')
        .filter(|entry| !entry.is_empty() && !entry.starts_with(appdir))
        .collect();
    (!kept.is_empty()).then(|| kept.join(":"))
}

/// Windows: Tauri's updater leaves the installer it ran in
/// %TEMP%\GramVault-<version>-updater-<random>; at launch the update is over,
/// so those folders go. One still in use (an installer running) stays.
#[cfg(windows)]
pub fn remove_leftovers() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if is_leftover(name) && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// `GramVault-<version>-updater-<random>`, nothing else.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_leftover(name: &str) -> bool {
    name.strip_prefix("GramVault-")
        .and_then(|rest| rest.split_once("-updater-"))
        .is_some_and(|(version, random)| {
            !version.is_empty()
                && version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.')
                && !random.is_empty()
                && random.chars().all(|c| c.is_ascii_alphanumeric())
        })
}

/// Something moving to or from Telegram, or a command still running.
pub fn work_running(status: &crate::live::LiveStatus) -> bool {
    status.transfer.is_some()
        || status.rebuild.is_some()
        || status.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.busy.is_some() || snapshot.task.is_some() || snapshot.checkpointing
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_updater_s_own_folders_are_leftovers() {
        assert!(super::is_leftover("GramVault-1.4.2-updater-kwE662"));
        assert!(!super::is_leftover("GramVault-1.4.2-updater-"));
        assert!(!super::is_leftover("GramVault-updater-kwE662"));
        assert!(!super::is_leftover("GramVault"));
        assert!(!super::is_leftover("GramVault-1.4.2-updater-a/../b"));
        assert!(!super::is_leftover("Other-1.4.2-updater-kwE662"));
    }

    #[test]
    fn the_updated_appimage_starts_without_the_old_image_s_paths() {
        let image = "/tmp/.mount_GramVaOld";
        let value = |key, value| super::session_value(key, value, image);
        assert_eq!(
            value(
                "XDG_DATA_DIRS",
                "/tmp/.mount_GramVaOld/usr/share/:/usr/share:/usr/local/share"
            ),
            Some("/usr/share:/usr/local/share".into())
        );
        assert_eq!(
            value(
                "LD_LIBRARY_PATH",
                "/tmp/.mount_GramVaOld/usr/lib/:/tmp/.mount_GramVaOld/usr/lib64"
            ),
            None
        );
        assert_eq!(
            value(
                "GSETTINGS_SCHEMA_DIR",
                "/tmp/.mount_GramVaOld/usr/share/glib-2.0/schemas"
            ),
            None
        );
        assert_eq!(
            value("PERLLIB", "/tmp/.mount_GramVaOld/usr/share/perl5/:"),
            None
        );
        assert_eq!(value("HOME", "/home/me"), Some("/home/me".into()));
        assert_eq!(value("DISPLAY", ":0"), Some(":0".into()));
        // The runtime of the new image sets these again.
        for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "PWD"] {
            assert_eq!(value(key, "/home/me/GramVault.AppImage"), None);
        }
    }
}
