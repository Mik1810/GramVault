//! Files copied in the system's file manager, for Ctrl+V in the window: the
//! window uploads them into the open folder, as if they had been dropped.
//! Only paths are read; text on the clipboard is left to text fields.
use std::path::PathBuf;

/// The files on the system clipboard, in order; empty when it holds none.
#[cfg(feature = "desktop-ui")]
#[tauri::command]
pub async fn clipboard_paths(
    app: tauri::AppHandle,
) -> Result<Vec<String>, gramvault_app::user_error::UserError> {
    let paths = read(app).await;
    Ok(paths
        .into_iter()
        .filter(|path| path.is_absolute())
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

/// Windows: the CF_HDROP list File Explorer puts there on Copy or Cut.
#[cfg(all(windows, feature = "desktop-ui"))]
async fn read(_app: tauri::AppHandle) -> Vec<PathBuf> {
    tauri::async_runtime::spawn_blocking(windows_files)
        .await
        .unwrap_or_default()
}

#[cfg(all(windows, feature = "desktop-ui"))]
fn windows_files() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    /// The standard clipboard format of a file list.
    const CF_HDROP: u32 = 15;
    let mut paths = Vec::new();
    // SAFETY: the clipboard is opened and closed on this thread; the HDROP
    // handle stays owned by the clipboard and is only read while it is open.
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP).is_err() || OpenClipboard(None).is_err() {
            return paths;
        }
        if let Ok(HANDLE(handle)) = GetClipboardData(CF_HDROP) {
            let drop = HDROP(handle);
            let count = DragQueryFileW(drop, u32::MAX, None);
            for index in 0..count {
                let length = DragQueryFileW(drop, index, None) as usize;
                let mut buffer = vec![0u16; length + 1];
                let written = DragQueryFileW(drop, index, Some(&mut buffer)) as usize;
                buffer.truncate(written);
                paths.push(PathBuf::from(std::ffi::OsString::from_wide(&buffer)));
            }
        }
        let _ = CloseClipboard();
    }
    paths
}

/// Linux: the URI list GTK offers for files copied in Files, Dolphin and
/// the others, read on the main thread where GTK lives; GNOME's own
/// format when there is no URI list.
#[cfg(all(target_os = "linux", feature = "desktop-ui"))]
async fn read(app: tauri::AppHandle) -> Vec<PathBuf> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let asked = app.run_on_main_thread(move || {
        let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
        let uris = clipboard.wait_for_uris();
        let text = if uris.is_empty() {
            clipboard
                .wait_for_contents(&gtk::gdk::Atom::intern("x-special/gnome-copied-files"))
                .map(|data| String::from_utf8_lossy(&data.data()).into_owned())
                .unwrap_or_default()
        } else {
            uris.iter()
                .map(|uri| uri.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let _ = sender.send(text);
    });
    if asked.is_err() {
        return Vec::new();
    }
    receiver
        .await
        .map(|text| uri_list_paths(&text))
        .unwrap_or_default()
}

/// The local paths of a `text/uri-list` (or GNOME's list, whose first line
/// says copy or cut): `file:` URIs on this machine, percent-decoded. Other
/// schemes, other hosts and comments are skipped.
#[cfg(any(test, target_os = "linux"))]
pub fn uri_list_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let rest = line.strip_prefix("file://")?;
            let path = if rest.starts_with('/') {
                rest
            } else {
                rest.strip_prefix("localhost")?
            };
            if !path.starts_with('/') {
                return None;
            }
            let bytes = decode(path)?;
            if bytes.contains(&0) {
                return None;
            }
            Some(bytes_path(bytes))
        })
        .collect()
}

#[cfg(any(test, target_os = "linux"))]
fn decode(text: &str) -> Option<Vec<u8>> {
    let raw = text.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'%' {
            let hex = std::str::from_utf8(raw.get(index + 1..index + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            bytes.push(raw[index]);
            index += 1;
        }
    }
    Some(bytes)
}

#[cfg(unix)]
fn bytes_path(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(all(test, not(unix)))]
fn bytes_path(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_become_local_paths() {
        let text = "# copied\r\nfile:///home/me/Documenti/tesi%20finale.pdf\r\nfile://localhost/tmp/%C3%A0.txt\n";
        assert_eq!(
            uri_list_paths(text),
            [
                PathBuf::from("/home/me/Documenti/tesi finale.pdf"),
                PathBuf::from("/tmp/à.txt"),
            ]
        );
    }

    #[test]
    fn gnome_lists_start_with_the_action() {
        let text = "copy\nfile:///home/me/a.txt\nfile:///home/me/b.txt";
        assert_eq!(uri_list_paths(text).len(), 2);
        assert_eq!(uri_list_paths("cut\nfile:///x")[0], PathBuf::from("/x"));
    }

    #[test]
    fn other_schemes_hosts_and_broken_escapes_are_skipped() {
        let text = "https://example.org/a.pdf\nfile://server/share/a.pdf\nfile:///bad%2\nfile:///nul%00x\nfile:relative\nsmb://host/x";
        assert!(uri_list_paths(text).is_empty());
        assert!(uri_list_paths("").is_empty());
    }
}
