#![cfg_attr(
    all(windows, feature = "desktop-ui", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(all(windows, feature = "desktop-ui"))]
fn main() -> tauri::Result<()> {
    tauri::Builder::default().run(tauri::generate_context!())
}

#[cfg(not(all(windows, feature = "desktop-ui")))]
fn main() {
    eprintln!("Avvia il prototipo desktop su Windows con npm run desktop:dev da apps/desktop.");
    std::process::exit(1);
}
