//! GramVault in the background (#52, phase 3), Windows only. While the
//! archives are folders in File Explorer, files not downloaded yet open only
//! while GramVault runs: the window's X then hides the window, and an icon in
//! the notification area opens it again (left click) or quits GramVault
//! (right click, Quit). With the folders off the X quits as before. GramVault
//! does not start with Windows.
//!
//! Launching GramVault again while it runs brings the running window forward
//! instead of a second window that would find the profile in use.
use std::path::Path;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;

const OPEN: &str = "open";
const QUIT: &str = "quit";

/// The menu of the icon, kept to translate it when the window's language
/// changes.
pub struct Tray {
    open: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}

impl Tray {
    pub fn set_labels(&self, open: &str, quit: &str) {
        let _ = self.open.set_text(open);
        let _ = self.quit.set_text(quit);
    }
}

/// Shows the main window again, in front.
pub fn show_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// The icon in the notification area, with English labels until the window
/// sends its own.
pub fn create_tray(app: &AppHandle) -> tauri::Result<Tray> {
    let open = MenuItem::with_id(app, OPEN, "Open GramVault", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit GramVault", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut builder = TrayIconBuilder::with_id("gramvault")
        .tooltip("GramVault")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            OPEN => show_window(app),
            // The same clean exit as the X with the folders off.
            QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(Tray { open, quit })
}

/// The name of the signal the running GramVault listens to: one per data
/// folder, as each data folder is one profile.
fn signal_name(data_root: Option<&Path>) -> HSTRING {
    // FNV-1a: the same value in every build, unlike std's hasher.
    let text = data_root
        .map(|path| path.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    HSTRING::from(format!("Local\\GramVault-show-{hash:016x}"))
}

/// True when another GramVault runs on the same data folder: it was asked to
/// show its window, and this launch should end.
pub fn hand_over(data_root: Option<&Path>) -> bool {
    let name = signal_name(data_root);
    let Ok(event) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &name) }) else {
        return false;
    };
    unsafe {
        // This launch is in front: it lets the running GramVault come forward.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let signalled = SetEvent(event).is_ok();
        let _ = CloseHandle(event);
        signalled
    }
}

/// Waits for later launches and shows the window for each.
pub fn listen(app: AppHandle, data_root: Option<&Path>) {
    let name = signal_name(data_root);
    let Ok(event) = (unsafe { CreateEventW(None, false, false, &name) }) else {
        return;
    };
    let event = SendHandle(event);
    let _ = std::thread::Builder::new()
        .name("gramvault-show".into())
        .spawn(move || {
            let event = event;
            while unsafe { WaitForSingleObject(event.0, INFINITE) } == WAIT_OBJECT_0 {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || show_window(&handle));
            }
        });
}

/// The event lives as long as the process: the thread owns it.
struct SendHandle(HANDLE);
unsafe impl Send for SendHandle {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_data_folder_has_its_own_signal_whatever_the_case() {
        let installed = signal_name(Some(Path::new(r"C:\Users\me\AppData\Local\GramVault")));
        let same = signal_name(Some(Path::new(r"c:\users\ME\appdata\local\gramvault")));
        let dev = signal_name(Some(Path::new(r"C:\repo\.local\live-vault\data")));
        assert_eq!(installed, same);
        assert_ne!(installed, dev);
        assert!(installed.to_string().starts_with("Local\\GramVault-show-"));
    }
}
