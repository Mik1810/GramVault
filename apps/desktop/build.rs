fn main() {
    #[cfg(feature = "desktop-ui")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Tauri's manifest plus the link to the File Explorer package (#52).
        println!("cargo:rerun-if-changed=windows/app.manifest");
        let windows = tauri_build::WindowsAttributes::new()
            .app_manifest(include_str!("windows/app.manifest"));
        tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
            .expect("tauri-build failed");
    }
}
