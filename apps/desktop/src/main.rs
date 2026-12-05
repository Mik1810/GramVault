#![cfg_attr(
    all(windows, feature = "desktop-ui", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(any(test, all(any(windows, target_os = "linux"), feature = "desktop-ui")))]
#[allow(dead_code)]
mod bridge;

#[cfg(any(test, all(any(windows, target_os = "linux"), feature = "desktop-ui")))]
mod catalog;

#[cfg(any(test, all(any(windows, target_os = "linux"), feature = "desktop-ui")))]
mod live;

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
mod ipc;

#[cfg(all(windows, feature = "desktop-ui"))]
mod explorer;

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
fn main() -> tauri::Result<()> {
    use tauri::Manager;
    // WSLg has no GPU path for WebKitGTK's DMA-BUF renderer: without this the
    // window stays empty. Only under WSL, and never over the user's own choice.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WSL_DISTRO_NAME").is_some()
        && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
    {
        // SAFETY: first statement of main, before any other thread exists.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
    // In the AppImage, linuxdeploy's GTK hook sets GTK_THEME=Adwaita:light
    // unless the desktop asks for dark, which overrides the dark frame asked
    // for below. The window is dark, so its frame is too; a theme the user
    // chose with APPIMAGE_GTK_THEME is kept.
    #[cfg(target_os = "linux")]
    if std::env::var_os("APPIMAGE").is_some()
        && std::env::var_os("APPIMAGE_GTK_THEME").is_none()
        && std::env::var("GTK_THEME").is_ok_and(|theme| theme == "Adwaita:light")
    {
        // SAFETY: still before any other thread exists.
        unsafe { std::env::set_var("GTK_THEME", "Adwaita:dark") };
    }
    let app = tauri::Builder::default()
        .setup(|_| {
            // The window is dark; on Linux GTK draws its frame, so ask GTK for
            // the dark variant of the system theme, as dark GNOME apps do.
            #[cfg(target_os = "linux")]
            if let Some(settings) = gtk::Settings::default() {
                use gtk::prelude::GtkSettingsExt;
                settings.set_gtk_application_prefer_dark_theme(true);
            }
            Ok(())
        })
        // The window starts hidden and appears once the page has loaded:
        // otherwise it shows an empty frame first (black, then the webview's
        // default background) before the first paint.
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                let _ = webview.window().show();
            }
        })
        .manage(ipc::CatalogState::new())
        .manage(ipc::LiveState::new())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::DragDrop(drag) = event {
                window.state::<ipc::LiveState>().drag(drag);
            }
        })
        .invoke_handler(tauri::generate_handler![
            ipc::catalog_sources,
            ipc::catalog_view,
            ipc::live_start,
            ipc::live_poll,
            ipc::api_credentials,
            ipc::save_api_credentials,
            ipc::open_my_telegram,
            ipc::app_version,
            ipc::open_about,
            ipc::live_submit,
            ipc::default_download_dir,
            ipc::pick_upload,
            ipc::pick_folder,
            ipc::explorer_status,
            ipc::explorer_set,
            ipc::explorer_pane_status,
            ipc::explorer_pane_set
        ])
        .build(tauri::generate_context!())?;
    app.run(|handle, event| {
        // Close the vault and TDLib (keeping the session) before the process
        // ends; a command still running at the deadline is reconciled on the
        // next start.
        if let tauri::RunEvent::Exit = event {
            let live = handle.state::<ipc::LiveState>();
            // The folders stay registered: files already downloaded keep
            // opening while the app is closed.
            #[cfg(windows)]
            live.explorer.stop(false);
            live.core.stop(ipc::LIVE_SHUTDOWN);
        }
    });
    Ok(())
}

#[cfg(not(all(any(windows, target_os = "linux"), feature = "desktop-ui")))]
fn main() {
    eprintln!(
        "Build the desktop app with the desktop-ui feature, on Windows or Linux: npm run desktop:dev from apps/desktop."
    );
    std::process::exit(1);
}
