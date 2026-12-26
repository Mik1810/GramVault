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
/// kept when its top edge can still be grabbed on one of them, unless it is
/// larger than the one holding most of that edge: then it shrinks to it;
/// otherwise the same size, no larger than the first screen, centred on it.
/// None without screens.
pub fn placed(saved: Rect, screens: &[Rect]) -> Option<Rect> {
    // The title bar: the top strip of the window.
    let title = Rect {
        height: GRAB_HEIGHT as u32,
        ..saved
    };
    let holding = screens
        .iter()
        .filter(|screen| {
            let (width, height) = title.overlap(screen);
            width >= GRAB_WIDTH.min(i64::from(saved.width))
                && height >= GRAB_HEIGHT.min(i64::from(saved.height))
        })
        .max_by_key(|screen| title.overlap(screen).0);
    if let Some(screen) = holding {
        // Only a side that is too long moves, to the edge of the screen.
        let mut rect = saved;
        if rect.width > screen.width {
            (rect.x, rect.width) = (screen.x, screen.width);
        }
        if rect.height > screen.height {
            (rect.y, rect.height) = (screen.y, screen.height);
        }
        return Some(rect);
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

/// Changes closer together than this are one move: maximizing reports the
/// window's new place and size a moment before it reports being maximized.
const SETTLE_MS: u64 = 500;

/// Follows the window: its normal rectangle, the last one that stayed put,
/// and whether it is maximized.
#[derive(Debug, Default, Clone, Copy)]
pub struct Tracker {
    normal: Option<Rect>,
    /// The rectangle before the latest burst of changes.
    settled: Option<Rect>,
    changed_ms: Option<u64>,
    maximized: bool,
}

impl Tracker {
    pub fn from_saved(saved: Saved) -> Self {
        Self {
            normal: Some(saved.normal),
            settled: Some(saved.normal),
            changed_ms: None,
            maximized: saved.maximized,
        }
    }

    /// What the window reports at `now_ms`: its rectangle when not
    /// maximized, and whether it is.
    pub fn observe(&mut self, rect: Option<Rect>, maximized: bool, now_ms: u64) {
        let recent = self
            .changed_ms
            .is_some_and(|changed| now_ms.saturating_sub(changed) < SETTLE_MS);
        if maximized {
            // The rectangles reported on the way belong to the maximized
            // window, not to the normal one.
            if !self.maximized && recent {
                self.normal = self.settled;
            }
            self.maximized = true;
            return;
        }
        self.maximized = false;
        if let Some(rect) = rect
            && self.normal != Some(rect)
        {
            if !recent {
                self.settled = self.normal;
            }
            self.normal = Some(rect);
            self.changed_ms = Some(now_ms);
        }
    }

    pub fn saved(&self) -> Option<Saved> {
        self.normal.map(|normal| Saved {
            normal,
            maximized: self.maximized,
        })
    }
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
        current: Mutex<Tracker>,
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
        *state.current.lock().unwrap() = Tracker::from_saved(saved);
        *state.maximize_on_show.lock().unwrap() = saved.maximized;
    }

    /// The size `set_size` takes. Where GTK draws the title bar and the
    /// shadow itself (Wayland), `inner_size` counts them in, and the window
    /// would grow by them each time it opens: GTK's own size leaves them
    /// out. Called on the main thread, as GTK asks.
    #[cfg(target_os = "linux")]
    fn content_size(window: &WebviewWindow) -> tauri::Result<PhysicalSize<u32>> {
        use gtk::prelude::GtkWindowExt;
        let (width, height) = window.gtk_window()?.size();
        Ok(
            tauri::LogicalSize::new(width.max(0) as u32, height.max(0) as u32)
                .to_physical(window.scale_factor()?),
        )
    }

    #[cfg(not(target_os = "linux"))]
    fn content_size(window: &WebviewWindow) -> tauri::Result<PhysicalSize<u32>> {
        window.inner_size()
    }

    /// Records the window's rectangle as it is now.
    pub fn follow(window: &WebviewWindow) {
        let state = window.state::<WindowState>();
        // A hidden or minimized window reports no rectangle of its own.
        if window.is_minimized().unwrap_or(false) || !window.is_visible().unwrap_or(true) {
            return;
        }
        let maximized = window.is_maximized().unwrap_or(false);
        let rect = match (window.outer_position(), content_size(window)) {
            (Ok(position), Ok(size)) if size.width > 0 && size.height > 0 => Some(Rect {
                x: position.x,
                y: position.y,
                width: size.width,
                height: size.height,
            }),
            _ => None,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        state.current.lock().unwrap().observe(rect, maximized, now);
    }

    /// Maximizes the window the first time it is shown, if it was closed
    /// maximized: doing it while hidden would show it too early.
    pub fn shown(window: &WebviewWindow) {
        let state = window.state::<WindowState>();
        if std::mem::take(&mut *state.maximize_on_show.lock().unwrap()) {
            let _ = window.maximize();
        }
        // The first rectangle, so a later maximize has one to go back to.
        follow(window);
    }

    /// Writes the last state followed, when the window closes.
    pub fn save(app: &tauri::AppHandle, data_root: Option<&Path>) {
        let Some(root) = data_root else { return };
        let Some(state) = app.try_state::<WindowState>() else {
            return;
        };
        let saved = state.current.lock().unwrap().saved();
        if let Some(saved) = saved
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
    fn a_window_larger_than_its_screen_shrinks_to_it() {
        let huge = Rect {
            x: 0,
            y: 0,
            width: 2284,
            height: 2261,
        };
        assert_eq!(placed(huge, &[SCREEN]), Some(SCREEN));
        // Only the side that is too long changes.
        let tall = Rect {
            x: 2100,
            y: 200,
            width: 1200,
            height: 1500,
        };
        assert_eq!(
            placed(tall, &[SCREEN, RIGHT]),
            Some(Rect {
                y: 0,
                height: 1400,
                ..tall
            })
        );
        // The screen that holds most of the title bar counts.
        let wide = Rect {
            x: 1700,
            y: 100,
            width: 2500,
            height: 800,
        };
        assert_eq!(placed(wide, &[SCREEN, RIGHT]), Some(wide));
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

    const SMALL: Rect = Rect {
        x: 200,
        y: 150,
        width: 900,
        height: 600,
    };
    const FULL: Rect = Rect {
        x: -9,
        y: -9,
        width: 1920,
        height: 991,
    };

    #[test]
    fn maximizing_keeps_the_normal_rectangle_of_before() {
        let mut tracker = Tracker::default();
        tracker.observe(Some(SMALL), false, 1_000);
        // Maximizing: first the new place and size, then the flag.
        tracker.observe(
            Some(Rect {
                x: -9,
                y: -9,
                ..SMALL
            }),
            false,
            5_000,
        );
        tracker.observe(Some(FULL), false, 5_010);
        tracker.observe(None, true, 5_020);
        assert_eq!(
            tracker.saved(),
            Some(Saved {
                normal: SMALL,
                maximized: true
            })
        );
        // Back to normal: the window system puts it where it was.
        tracker.observe(Some(SMALL), false, 9_000);
        assert_eq!(
            tracker.saved(),
            Some(Saved {
                normal: SMALL,
                maximized: false
            })
        );
    }

    #[test]
    fn a_resize_that_stayed_is_kept_when_maximizing_later() {
        let mut tracker = Tracker::from_saved(Saved {
            normal: SMALL,
            maximized: false,
        });
        let wider = Rect {
            width: 1200,
            ..SMALL
        };
        tracker.observe(Some(wider), false, 1_000);
        tracker.observe(Some(FULL), false, 4_000);
        tracker.observe(None, true, 4_005);
        assert_eq!(tracker.saved().unwrap().normal, wider);
        // A window restored maximized keeps its saved normal rectangle.
        let restored = Tracker::from_saved(Saved {
            normal: SMALL,
            maximized: true,
        });
        assert_eq!(restored.saved().unwrap().normal, SMALL);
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
