//! GramVault in the background (#52, phase 3), Windows only. While the
//! archives are folders in File Explorer, files not downloaded yet open only
//! while GramVault runs: the window's X then hides the window, and an icon in
//! the notification area opens it again (left click) or quits GramVault
//! (right click, Quit). With the folders off the X quits as before. GramVault
//! does not start with Windows.
//!
//! Launching GramVault again while it runs brings the running window forward
//! instead of a second window that would find the profile in use. Launching
//! it with `--quit` asks the running GramVault to quit, the same clean exit
//! as Quit in the icon's menu, and waits for it to end: scripts and rebuilds
//! close it without the menu.
use std::cell::RefCell;
use std::path::Path;
use tauri::{AppHandle, Manager, Runtime};
use tray_icon::menu::{Menu, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;

const OPEN: &str = "open";
const QUIT: &str = "quit";

thread_local! {
    /// The icon and its two menu entries. They belong to the main thread,
    /// whose message loop runs them, and live as long as the process.
    static TRAY: RefCell<Option<(TrayIcon, MenuItem, MenuItem)>> = const { RefCell::new(None) };
}

/// Shows the main window again, in front.
pub fn show_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Puts the menu in the window's language.
pub fn set_labels(app: &AppHandle, open: String, quit: String) {
    let _ = app.run_on_main_thread(move || {
        TRAY.with(|tray| {
            if let Some((_, open_item, quit_item)) = tray.borrow().as_ref() {
                open_item.set_text(&open);
                quit_item.set_text(&quit);
            }
        });
    });
}

/// The icon in the notification area, with English labels until the window
/// sends its own. Called on the main thread (Tauri's setup).
///
/// The tray-icon crate is used directly, the one Tauri itself wraps: Tauri's
/// own tray-icon feature would make its bundler require the appindicator
/// library for the Linux packages.
pub fn create_tray(app: &AppHandle) -> Result<(), String> {
    let open = MenuItem::with_id(OPEN, "Open GramVault", true, None);
    let quit = MenuItem::with_id(QUIT, "Quit GramVault", true, None);
    let menu = Menu::new();
    menu.append_items(&[&open, &quit])
        .map_err(|error| error.to_string())?;
    let mut builder = TrayIconBuilder::new()
        .with_id("gramvault")
        .with_tooltip("GramVault")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false);
    if let Some(image) = app.default_window_icon()
        && let Ok(icon) = Icon::from_rgba(image.rgba().to_vec(), image.width(), image.height())
    {
        builder = builder.with_icon(icon);
    }
    let tray = builder.build().map_err(|error| error.to_string())?;
    // Tauri takes every menu event of the process for itself, and passes
    // them on here: a handler set on the menu crate directly is replaced.
    app.on_menu_event(|app, event| match event.id().as_ref() {
        OPEN => show_window(app),
        // The same clean exit as the X with the folders off.
        QUIT => app.exit(0),
        _ => {}
    });
    let handle = app.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let shown = handle.clone();
            let _ = handle.run_on_main_thread(move || show_window(&shown));
        }
    }));
    TRAY.with(|slot| *slot.borrow_mut() = Some((tray, open, quit)));
    Ok(())
}

/// What a signal asks the running GramVault.
#[derive(Clone, Copy)]
enum Signal {
    Show,
    Quit,
}

/// The name of a signal the running GramVault listens to: one per data
/// folder, as each data folder is one profile.
fn signal_name(signal: Signal, data_root: Option<&Path>) -> HSTRING {
    // FNV-1a: the same value in every build, unlike std's hasher.
    let text = data_root
        .map(|path| path.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    let kind = match signal {
        Signal::Show => "show",
        Signal::Quit => "quit",
    };
    HSTRING::from(format!("Local\\GramVault-{kind}-{hash:016x}"))
}

/// Sets the signal of the GramVault running on `data_root`; false when none
/// runs there.
fn send(signal: Signal, data_root: Option<&Path>) -> bool {
    let name = signal_name(signal, data_root);
    let Ok(event) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &name) }) else {
        return false;
    };
    unsafe {
        let signalled = SetEvent(event).is_ok();
        let _ = CloseHandle(event);
        signalled
    }
}

/// True when another GramVault runs on the same data folder: it was asked to
/// show its window, and this launch should end.
pub fn hand_over(data_root: Option<&Path>) -> bool {
    // This launch is in front: it lets the running GramVault come forward.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    send(Signal::Show, data_root)
}

/// How `--quit` ended, as the process exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quit {
    /// The running GramVault quit.
    Closed = 0,
    /// No GramVault runs on this data folder.
    NotRunning = 2,
    /// It was asked but still runs after the wait.
    StillRunning = 3,
}

/// Asks the GramVault running on `data_root` to quit cleanly, as Quit in the
/// icon's menu does, and waits up to `wait` for it to end. Its signals live
/// as long as its process: when they can no longer be opened, it has ended.
pub fn quit_running(data_root: Option<&Path>, wait: std::time::Duration) -> Quit {
    if !send(Signal::Quit, data_root) {
        return Quit::NotRunning;
    }
    let deadline = std::time::Instant::now() + wait;
    let name = signal_name(Signal::Quit, data_root);
    while std::time::Instant::now() < deadline {
        match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &name) } {
            Ok(event) => unsafe {
                let _ = CloseHandle(event);
            },
            Err(_) => return Quit::Closed,
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Quit::StillRunning
}

/// Waits for later launches: shows the window for each, or quits when a
/// launch with `--quit` asks.
pub fn listen(app: AppHandle, data_root: Option<&Path>) {
    for signal in [Signal::Show, Signal::Quit] {
        let name = signal_name(signal, data_root);
        let Ok(event) = (unsafe { CreateEventW(None, false, false, &name) }) else {
            continue;
        };
        let event = SendHandle(event);
        let app = app.clone();
        let _ = std::thread::Builder::new()
            .name(
                match signal {
                    Signal::Show => "gramvault-show",
                    Signal::Quit => "gramvault-quit",
                }
                .into(),
            )
            .spawn(move || {
                let event = event;
                while unsafe { WaitForSingleObject(event.0, INFINITE) } == WAIT_OBJECT_0 {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || match signal {
                        Signal::Show => show_window(&handle),
                        // The same clean exit as Quit in the icon's menu.
                        Signal::Quit => handle.exit(0),
                    });
                }
            });
    }
}

/// The event lives as long as the process: the thread owns it.
struct SendHandle(HANDLE);
unsafe impl Send for SendHandle {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_data_folder_has_its_own_signal_whatever_the_case() {
        let installed = signal_name(
            Signal::Show,
            Some(Path::new(r"C:\Users\me\AppData\Local\GramVault")),
        );
        let same = signal_name(
            Signal::Show,
            Some(Path::new(r"c:\users\ME\appdata\local\gramvault")),
        );
        let dev = signal_name(
            Signal::Show,
            Some(Path::new(r"C:\repo\.local\live-vault\data")),
        );
        assert_eq!(installed, same);
        assert_ne!(installed, dev);
        assert!(installed.to_string().starts_with("Local\\GramVault-show-"));
    }

    #[test]
    fn quit_has_its_own_signal_for_the_same_data_folder() {
        let folder = Some(Path::new(r"C:\repo\.local\live-vault\data"));
        let show = signal_name(Signal::Show, folder).to_string();
        let quit = signal_name(Signal::Quit, folder).to_string();
        assert!(quit.starts_with("Local\\GramVault-quit-"));
        // Same folder, same hash: only the kind differs.
        assert_eq!(
            show["Local\\GramVault-show-".len()..],
            quit["Local\\GramVault-quit-".len()..]
        );
    }

    #[test]
    fn quitting_with_nothing_running_says_so_at_once() {
        let folder =
            std::env::temp_dir().join(format!("gramvault-quit-test-{}", std::process::id()));
        let started = std::time::Instant::now();
        assert_eq!(
            quit_running(Some(&folder), std::time::Duration::from_secs(5)),
            Quit::NotRunning
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}
