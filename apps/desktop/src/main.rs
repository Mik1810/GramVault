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

#[cfg(any(test, all(any(windows, target_os = "linux"), feature = "desktop-ui")))]
#[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
mod sync;

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
mod ipc;

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
mod pictures;

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
mod pdf;

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
mod appearance;

#[cfg(any(test, all(any(windows, target_os = "linux"), feature = "desktop-ui")))]
mod clipboard;

#[cfg(any(test, all(any(windows, target_os = "linux"), feature = "desktop-ui")))]
mod window_state;

#[cfg(all(windows, feature = "desktop-ui"))]
mod explorer;

#[cfg(all(windows, feature = "desktop-ui"))]
mod background;

#[cfg(any(all(target_os = "linux", feature = "desktop-ui"), all(test, unix)))]
mod instance;

#[cfg(any(all(target_os = "linux", feature = "desktop-ui"), all(test, unix)))]
#[cfg_attr(
    not(all(target_os = "linux", feature = "desktop-ui")),
    allow(dead_code)
)]
mod command_line;

#[cfg(any(all(target_os = "linux", feature = "desktop-ui"), all(test, unix)))]
mod graphics;

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
mod updater;

/// Closes the vault and TDLib (keeping the session) before the process ends;
/// a command still running at the deadline is reconciled on the next start.
/// On exit, and before an update replaces GramVault (#82).
#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
fn shutdown(handle: &tauri::AppHandle) {
    use tauri::Manager;
    #[cfg(target_os = "linux")]
    instance::closing();
    window_state::save(handle, ipc::data_root().as_deref());
    let live = handle.state::<ipc::LiveState>();
    // The folders stay registered: files already downloaded keep opening
    // while the app is closed.
    #[cfg(windows)]
    live.explorer.stop(false);
    live.core.stop(ipc::LIVE_SHUTDOWN);
    #[cfg(target_os = "linux")]
    instance::finished(ipc::data_root().as_deref());
}

#[cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]
fn main() -> tauri::Result<()> {
    use tauri::Manager;
    // The first page of a PDF, drawn apart (#121). No window opens.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|first| first == pdf::DRAW)
    {
        pdf::draw_and_exit();
    }
    // The command line program instead of the window (#128).
    #[cfg(target_os = "linux")]
    command_line::take_over();
    // WSLg has no GPU path for WebKitGTK's DMA-BUF renderer: without this the
    // window stays empty. Only under WSL, and never over the user's own choice.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WSL_DISTRO_NAME").is_some()
        && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
    {
        // SAFETY: before any other thread exists.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
    // In VirtualBox and VMware the processor paints the window, never over the
    // user's own choice.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_SKIA_ENABLE_CPU_RENDERING").is_none()
        && graphics::paints_with_processor(std::path::Path::new("/sys/class/drm"))
    {
        // SAFETY: still before any other thread exists.
        unsafe { std::env::set_var("WEBKIT_SKIA_ENABLE_CPU_RENDERING", "1") };
    }
    // Drop linuxdeploy's light-only fallback so GTK can switch variants.
    // Keep an explicit AppImage theme selected by the user.
    #[cfg(target_os = "linux")]
    if std::env::var_os("APPIMAGE").is_some()
        && std::env::var_os("APPIMAGE_GTK_THEME").is_none()
        && std::env::var("GTK_THEME").is_ok_and(|theme| theme == "Adwaita:light")
    {
        // SAFETY: still before any other thread exists.
        unsafe { std::env::remove_var("GTK_THEME") };
    }
    // The AppImage has GStreamer plugins of its own (#117): their index must
    // not replace the one the other programs of the user keep.
    #[cfg(target_os = "linux")]
    if std::env::var_os("APPIMAGE").is_some()
        && std::env::var_os("GST_REGISTRY_1_0").is_none()
        && let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
    {
        // SAFETY: still before any other thread exists.
        unsafe {
            std::env::set_var(
                "GST_REGISTRY_1_0",
                cache.join("gramvault/gstreamer-registry.bin"),
            )
        };
    }
    // Uninstalling (#52): the MSI runs this as the user before removing the
    // files: the File Explorer folders and package go away. No window opens.
    // The certificate is removed by the MSI itself (installer/
    // uninstall-cleanup.wxs).
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("--uninstall-cleanup") {
        explorer::uninstall_cleanup_user();
        return Ok(());
    }
    // `--quit`: the GramVault running on this data folder quits cleanly, as
    // with Quit in the icon's menu; the exit code says how it went (0 closed,
    // 2 not running, 3 still running after the wait). No window opens.
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("--quit") {
        let wait = ipc::LIVE_SHUTDOWN + std::time::Duration::from_secs(5);
        std::process::exit(background::quit_running(ipc::data_root().as_deref(), wait) as i32);
    }
    #[cfg(target_os = "linux")]
    if std::env::args().nth(1).as_deref() == Some("--quit") {
        let wait = ipc::LIVE_SHUTDOWN + std::time::Duration::from_secs(5);
        std::process::exit(instance::quit_running(ipc::data_root().as_deref(), wait) as i32);
    }
    // GramVault already runs on this data folder: it shows its window, and
    // this launch ends.
    #[cfg(windows)]
    if background::hand_over(ipc::data_root().as_deref()) {
        return Ok(());
    }
    // On Linux one that is closing is waited for first (up to its TDLib
    // shutdown), then this launch runs.
    #[cfg(target_os = "linux")]
    if instance::hand_over(
        ipc::data_root().as_deref(),
        ipc::LIVE_SHUTDOWN + std::time::Duration::from_secs(5),
    ) {
        return Ok(());
    }
    // The session tells the window when a realignment replaces a catalog
    // it may keep open (STORAGE-03).
    let catalog = ipc::CatalogState::new();
    let live = ipc::LiveState::new(&catalog);
    let builder = tauri::Builder::default();
    // WebKitGTK does not play media from such a protocol (#117).
    #[cfg(windows)]
    let builder = builder.register_asynchronous_uri_scheme_protocol("gvstream", ipc::serve_stream);
    let app = builder
        .setup(|app| {
            // Size, place and maximized state of the last session, before
            // the window is shown.
            if let Some(window) = app.get_webview_window("main") {
                window_state::restore(&window, ipc::data_root().as_deref());
            }
            // The icon in the notification area, and later launches bringing
            // this window forward (#52).
            #[cfg(windows)]
            {
                // What an update left in %TEMP% (#82), away from the start.
                std::thread::spawn(updater::remove_leftovers);
                if let Err(error) = background::create_tray(app.handle()) {
                    eprintln!("gramvault: notification area icon: {error}");
                }
                background::listen(app.handle().clone(), ipc::data_root().as_deref());
            }
            #[cfg(target_os = "linux")]
            appearance::track_system(app.handle().clone());
            #[cfg(target_os = "linux")]
            instance::listen(app.handle().clone(), ipc::data_root().as_deref());
            tauri::async_runtime::spawn(ipc::sync_automatically(app.handle().clone()));
            Ok(())
        })
        // The hidden window is shown once the frontend has applied the
        // saved appearance and mounted the first screen.
        // Updates (#82): the key Tauri checks while downloading is the
        // SLH-DSA one of packaging/update/public-keys.json; the address is
        // in tauri.conf.json.
        .plugin(
            tauri_plugin_updater::Builder::new()
                .pubkey(gramvault_update_signature::PublicKeys::release().slh_dsa)
                .build(),
        )
        .manage(updater::UpdateState::default())
        .manage(live)
        .manage(catalog)
        .manage(window_state::WindowState::default())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Moved(_)
            | tauri::WindowEvent::Resized(_)
            | tauri::WindowEvent::CloseRequested { .. } = event
                && let Some(main) = window.app_handle().get_webview_window(window.label())
            {
                window_state::follow(&main);
                if let tauri::WindowEvent::CloseRequested { .. } = event {
                    window_state::save(window.app_handle(), ipc::data_root().as_deref());
                }
            }
            match event {
                tauri::WindowEvent::DragDrop(drag) => {
                    window.state::<ipc::LiveState>().drag(drag);
                }
                // With the archives as folders in File Explorer, files open only
                // while GramVault runs: the X hides the window, the icon in the
                // notification area brings it back or quits.
                #[cfg(windows)]
                tauri::WindowEvent::CloseRequested { api, .. }
                    if window.state::<ipc::LiveState>().explorer.is_on() =>
                {
                    api.prevent_close();
                    let _ = window.hide();
                    // A film must not go on unseen.
                    if let Some(main) = window.app_handle().get_webview_window(window.label()) {
                        let _ = main.eval("window.dispatchEvent(new Event('gramvault-hidden'))");
                    }
                }
                // Linux: the X closes GramVault; a launch from now on waits.
                #[cfg(target_os = "linux")]
                tauri::WindowEvent::CloseRequested { .. } => instance::closing(),
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            appearance::set_appearance,
            appearance::show_main_window,
            ipc::catalog_sources,
            ipc::catalog_view,
            ipc::catalog_folders,
            ipc::catalog_folder_sizes,
            ipc::live_start,
            ipc::live_poll,
            ipc::api_credentials,
            ipc::save_api_credentials,
            ipc::proxy_info,
            ipc::proxy_edit,
            ipc::proxy_test,
            ipc::proxy_save,
            ipc::proxy_enable,
            ipc::proxy_remove,
            ipc::open_my_telegram,
            ipc::app_version,
            ipc::store_install,
            updater::update_supported,
            updater::update_download,
            updater::update_install,
            ipc::open_about,
            ipc::live_submit,
            ipc::live_queue_download_batch,
            ipc::packaged_as,
            ipc::stream_open,
            ipc::stream_close,
            ipc::stream_problem,
            ipc::open_pictures,
            ipc::take_picture,
            ipc::open_saved_pictures,
            ipc::take_saved_picture,
            ipc::open_chat_photos,
            ipc::take_chat_photo,
            ipc::set_previews,
            ipc::new_archive_recovery_key,
            ipc::default_download_dir,
            ipc::pick_upload,
            ipc::pick_folder,
            clipboard::clipboard_paths,
            ipc::explorer_status,
            ipc::explorer_set,
            ipc::explorer_pane_status,
            ipc::explorer_pane_set,
            ipc::tray_labels,
            ipc::catalog_versions,
            ipc::restore_version,
            ipc::sync_list,
            ipc::sync_add,
            ipc::sync_remove,
            ipc::sync_scan,
            ipc::sync_apply,
            ipc::sync_stop,
            ipc::sync_status,
            ipc::sync_page,
            ipc::sync_picture,
            ipc::left_out_picture,
            ipc::sync_dismiss,
            ipc::sync_open,
            ipc::sync_set_automatic,
            ipc::sync_set_excluded,
            ipc::sync_pick_excluded
        ])
        .build(tauri::generate_context!())?;
    app.run(|handle, event| {
        #[cfg(target_os = "linux")]
        if let tauri::RunEvent::ExitRequested { .. } = event {
            instance::closing();
        }
        if let tauri::RunEvent::Exit = event {
            shutdown(handle);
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
