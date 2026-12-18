//! The window opens where it was closed: same size and place, maximized if
//! it was. The last normal (not maximized) rectangle and the maximized flag
//! are followed while the window moves, and written to `window-state.json`
//! in the data folder when it closes. A rectangle no longer on any screen
//! (a monitor unplugged) opens centred on the first one instead. Wayland
//! does not let an application place its window: there only size and
//! maximized come back.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn overlap(&self, other: &Rect) -> (i64, i64) {
        let left = i64::from(self.x).max(i64::from(other.x));
        let top = i64::from(self.y).max(i64::from(other.y));
        let right = (i64::from(self.x) + i64::from(self.width))
            .min(i64::from(other.x) + i64::from(other.width));
        let bottom = (i64::from(self.y) + i64::from(self.height))
            .min(i64::from(other.y) + i64::from(other.height));
        ((right - left).max(0), (bottom - top).max(0))
    }
}

/// What is saved: physical pixels, as the window system reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// The last rectangle while neither maximized nor minimized.
    pub normal: Rect,
    pub maximized: bool,
}

const FILE: &str = "window-state.json";
/// So much of the title bar must stay on a screen to grab the window.
const GRAB_WIDTH: i64 = 120;
const GRAB_HEIGHT: i64 = 32;

pub fn path(data_root: &Path) -> PathBuf {
    data_root.join(FILE)
}

pub fn load(data_root: &Path) -> Option<Saved> {
    let text = std::fs::read(path(data_root)).ok()?;
    let saved: Saved = serde_json::from_slice(&text).ok()?;
    (saved.normal.width > 0 && saved.normal.height > 0).then_some(saved)
}

/// Written through a temporary file, so a crash never leaves half a file.
pub fn store(data_root: &Path, saved: &Saved) -> std::io::Result<()> {
    let target = path(data_root);
    let temporary = data_root.join(format!("{FILE}.tmp"));
    std::fs::write(&temporary, serde_json::to_vec(saved)?)?;
    std::fs::rename(temporary, target)
}

/// Where the saved rectangle goes on the screens of now (their work areas):
/// kept when its top edge can still be grabbed on one of them; otherwise
/// the same size, no larger than the first screen, centred on it. None
/// without screens.
pub fn placed(saved: Rect, screens: &[Rect]) -> Option<Rect> {
    // The title bar: the top strip of the window.
    let title = Rect {
        height: GRAB_HEIGHT as u32,
        ..saved
    };
    let grabbable = screens.iter().any(|screen| {
        let (width, height) = title.overlap(screen);
        width >= GRAB_WIDTH.min(i64::from(saved.width))
            && height >= GRAB_HEIGHT.min(i64::from(saved.height))
    });
    if grabbable {
        return Some(saved);
    }
    let screen = screens.first()?;
    let width = saved.width.min(screen.width);
    let height = saved.height.min(screen.height);
    Some(Rect {
        x: screen.x + ((screen.width - width) / 2) as i32,
        y: screen.y + ((screen.height - height) / 2) as i32,
        width,
        height,
    })
}

#[cfg(feature = "desktop-ui")]
pub use ui::*;

#[cfg(feature = "desktop-ui")]
mod ui {
    use super::*;
    use std::sync::Mutex;
    use tauri::{Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

    /// The window's state while it runs, and whether it still has to be
    /// maximized when it is first shown.
    #[derive(Default)]
    pub struct WindowState {
        current: Mutex<Option<Saved>>,
        maximize_on_show: Mutex<bool>,
    }

    /// Puts the hidden window back where it was. Called before it is shown.
    pub fn restore(window: &WebviewWindow, data_root: Option<&Path>) {
        let state = window.state::<WindowState>();
        let Some(saved) = data_root.and_then(load) else {
            follow(window);
            return;
        };
        let screens: Vec<Rect> = window
            .available_monitors()
            .unwrap_or_default()
            .iter()
            .map(|monitor| {
                let area = monitor.work_area();
                Rect {
                    x: area.position.x,
                    y: area.position.y,
                    width: area.size.width,
                    height: area.size.height,
                }
            })
            .collect();
        if let Some(rect) = placed(saved.normal, &screens) {
            let _ = window.set_size(PhysicalSize::new(rect.width, rect.height));
            let _ = window.set_position(PhysicalPosition::new(rect.x, rect.y));
        }
        *state.current.lock().unwrap() = Some(saved);
        *state.maximize_on_show.lock().unwrap() = saved.maximized;
    }

    /// Records the window's rectangle as it is now.
    pub fn follow(window: &WebviewWindow) {
        let state = window.state::<WindowState>();
        let maximized = window.is_maximized().unwrap_or(false);
        if window.is_minimized().unwrap_or(false) {
            return;
        }
        let mut current = state.current.lock().unwrap();
        let normal = if maximized {
            current.map(|saved| saved.normal)
        } else {
            match (window.outer_position(), window.inner_size()) {
                (Ok(position), Ok(size)) if size.width > 0 && size.height > 0 => Some(Rect {
                    x: position.x,
                    y: position.y,
                    width: size.width,
                    height: size.height,
                }),
                _ => current.map(|saved| saved.normal),
            }
        };
        if let Some(normal) = normal {
            *current = Some(Saved { normal, maximized });
        }
    }

    /// Maximizes the window the first time it is shown, if it was closed
    /// maximized: doing it while hidden would show it too early.
    pub fn shown(window: &WebviewWindow) {
        let state = window.state::<WindowState>();
        if std::mem::take(&mut *state.maximize_on_show.lock().unwrap()) {
            let _ = window.maximize();
        }
    }

    /// Writes the last state followed, when the window closes.
    pub fn save(app: &tauri::AppHandle, data_root: Option<&Path>) {
        let Some(root) = data_root else { return };
        let Some(state) = app.try_state::<WindowState>() else {
            return;
        };
        if let Some(saved) = *state.current.lock().unwrap()
            && let Err(error) = store(root, &saved)
        {
            eprintln!("gramvault: window state: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1040,
    };
    const RIGHT: Rect = Rect {
        x: 1920,
        y: 0,
        width: 2560,
        height: 1400,
    };

    #[test]
    fn a_window_still_on_a_screen_stays_where_it_was() {
        let saved = Rect {
            x: 2100,
            y: 200,
            width: 1200,
            height: 800,
        };
        assert_eq!(placed(saved, &[SCREEN, RIGHT]), Some(saved));
        // Partly off the edge, with the title bar still reachable.
        let edge = Rect { x: -400, ..saved };
        assert_eq!(placed(edge, &[SCREEN]), Some(edge));
    }

    #[test]
    fn a_window_left_on_a_missing_screen_comes_back_centred() {
        let saved = Rect {
            x: 2100,
            y: 200,
            width: 1200,
            height: 800,
        };
        assert_eq!(
            placed(saved, &[SCREEN]),
            Some(Rect {
                x: 360,
                y: 120,
                width: 1200,
                height: 800
            })
        );
        // Larger than the screen left: it shrinks to it.
        let big = Rect {
            width: 2500,
            height: 1300,
            ..saved
        };
        assert_eq!(placed(big, &[SCREEN]), Some(SCREEN));
        // Title bar above the top of every screen.
        let above = Rect { y: -500, ..saved };
        assert_eq!(placed(above, &[SCREEN, RIGHT]).unwrap().y, 120);
        assert_eq!(placed(saved, &[]), None);
    }

    #[test]
    fn the_state_is_saved_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), None);
        let saved = Saved {
            normal: Rect {
                x: -8,
                y: 10,
                width: 1100,
                height: 700,
            },
            maximized: true,
        };
        store(dir.path(), &saved).unwrap();
        assert_eq!(load(dir.path()), Some(saved));
        std::fs::write(path(dir.path()), b"{broken").unwrap();
        assert_eq!(load(dir.path()), None);
    }
}
