use tauri::{Theme, WebviewWindow, window::Color};

#[cfg(target_os = "linux")]
mod portal;

#[cfg(target_os = "linux")]
pub use portal::track_system;

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Light,
    Dark,
    System,
}

impl Appearance {
    fn forced_theme(self) -> Option<Theme> {
        match self {
            Self::Light => Some(Theme::Light),
            Self::Dark => Some(Theme::Dark),
            Self::System => None,
        }
    }
}

fn set_background(window: &WebviewWindow, theme: Theme) -> tauri::Result<()> {
    let background = if theme == Theme::Dark {
        Color(25, 25, 25, 255)
    } else {
        Color(245, 247, 250, 255)
    };
    window.set_background_color(Some(background))
}

#[cfg(windows)]
async fn apply(window: &WebviewWindow, appearance: Appearance) -> tauri::Result<Theme> {
    let forced = appearance.forced_theme();
    window.set_theme(forced)?;
    let theme = match forced {
        Some(theme) => theme,
        None => window.theme()?,
    };
    set_background(window, theme)?;
    Ok(theme)
}

#[tauri::command]
pub async fn set_appearance(window: WebviewWindow, appearance: Appearance) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    use portal::apply;
    apply(&window, appearance)
        .await
        .map(|theme| theme == Theme::Dark)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn show_main_window(window: WebviewWindow) -> Result<(), String> {
    window.show().map_err(|error| error.to_string())?;
    crate::window_state::shown(&window);
    Ok(())
}
