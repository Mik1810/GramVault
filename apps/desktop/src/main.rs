#![cfg_attr(
    all(windows, feature = "desktop-ui", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(any(test, all(windows, feature = "desktop-ui")))]
#[allow(dead_code)]
mod bridge;

#[cfg(any(test, all(windows, feature = "desktop-ui")))]
mod catalog;

#[cfg(all(windows, feature = "desktop-ui"))]
mod ipc;

#[cfg(all(windows, feature = "desktop-ui"))]
fn main() -> tauri::Result<()> {
    tauri::Builder::default()
        .manage(ipc::CatalogState::new())
        .invoke_handler(tauri::generate_handler![
            ipc::catalog_sources,
            ipc::catalog_view
        ])
        .run(tauri::generate_context!())
}

#[cfg(not(all(windows, feature = "desktop-ui")))]
fn main() {
    eprintln!("Avvia il prototipo desktop su Windows con npm run desktop:dev da apps/desktop.");
    std::process::exit(1);
}
