//! How WebKitGTK paints the window on Linux.

use std::path::Path;

/// The graphics card VirtualBox and VMware simulate. WebKitGTK painting
/// through it loses icons and leaves black boxes (seen on Ubuntu 22.04, with
/// WebKitGTK 2.50 and Mesa 23.2).
const SIMULATED: &str = "vmwgfx";

/// Whether a card listed in `drm` (`/sys/class/drm`) is the simulated one:
/// the processor then paints the window, and the card still composes it.
pub fn paints_with_processor(drm: &Path) -> bool {
    std::fs::read_dir(drm)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|card| std::fs::read_link(card.path().join("device/driver")).ok())
        .any(|driver| driver.file_name().is_some_and(|name| name == SIMULATED))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drm(driver: Option<&str>) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let device = root.path().join("card0/device");
        std::fs::create_dir_all(&device).unwrap();
        if let Some(driver) = driver {
            let target = Path::new("../../bus/pci/drivers").join(driver);
            std::os::unix::fs::symlink(target, device.join("driver")).unwrap();
        }
        root
    }

    #[test]
    fn only_the_simulated_card_leaves_the_painting_to_the_processor() {
        assert!(paints_with_processor(drm(Some("vmwgfx")).path()));
        for driver in [Some("i915"), Some("amdgpu"), Some("nouveau"), None] {
            assert!(!paints_with_processor(drm(driver).path()), "{driver:?}");
        }
        assert!(!paints_with_processor(Path::new("/missing")));
    }
}
