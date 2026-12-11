use super::{Appearance, set_background};
use futures_util::StreamExt;
use std::{sync::Mutex, time::Duration};
use tauri::{AppHandle, Manager, Theme, WebviewWindow};
use tokio::sync::watch;
use zbus::{OwnedVariant, Variant};

const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";
const WAIT: Duration = Duration::from_millis(750);

#[derive(Clone, Copy)]
enum PortalTheme {
    Pending,
    Unavailable,
    Known(Theme),
}

struct SystemAppearance {
    current: watch::Sender<PortalTheme>,
    fallback: Theme,
    preference: Mutex<Appearance>,
}

pub fn track_system(app: AppHandle) {
    use gtk::prelude::ObjectExt;
    let fallback = gtk::Settings::default().is_some_and(|settings| {
        settings.property::<bool>("gtk-application-prefer-dark-theme")
            || settings
                .property::<Option<String>>("gtk-theme-name")
                .is_some_and(|name| name.to_ascii_lowercase().contains("dark"))
    });
    app.manage(SystemAppearance {
        current: watch::channel(PortalTheme::Pending).0,
        fallback: if fallback { Theme::Dark } else { Theme::Light },
        preference: Mutex::new(Appearance::Dark),
    });
    tauri::async_runtime::spawn(async move {
        if watch_portal(&app).await.is_err() {
            let current = &app.state::<SystemAppearance>().current;
            current.send_if_modified(|theme| {
                if matches!(theme, PortalTheme::Pending) {
                    *theme = PortalTheme::Unavailable;
                    return true;
                }
                false
            });
        }
    });
}

fn portal_value(value: &Variant<'_>) -> Option<Theme> {
    match value {
        Variant::U32(1) => Some(Theme::Dark),
        Variant::U32(0 | 2) => Some(Theme::Light),
        Variant::Variant(inner) => portal_value(inner),
        _ => None,
    }
}

async fn watch_portal(app: &AppHandle) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )
    .await?;
    let mut changes = proxy.receive_signal("SettingChanged").await?;
    let initial = tokio::time::timeout(
        WAIT,
        proxy.call::<_, _, OwnedVariant>("Read", &(NAMESPACE, KEY)),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .and_then(|value| portal_value(&value));
    if let Some(theme) = initial {
        update_system(app, theme);
    } else {
        app.state::<SystemAppearance>()
            .current
            .send_replace(PortalTheme::Unavailable);
    }
    while let Some(signal) = changes.next().await {
        if let Ok((NAMESPACE, KEY, value)) =
            signal.body().deserialize::<(&str, &str, OwnedVariant)>()
            && let Some(theme) = portal_value(&value)
        {
            update_system(app, theme);
        }
    }
    Ok(())
}

fn update_system(app: &AppHandle, theme: Theme) {
    let state = app.state::<SystemAppearance>();
    let preference = state.preference.lock().unwrap();
    state.current.send_replace(PortalTheme::Known(theme));
    if matches!(*preference, Appearance::System)
        && let Some(window) = app.get_webview_window("main")
    {
        let _ = window.set_theme(Some(theme));
        let _ = set_background(&window, theme);
        let event = if theme == Theme::Dark {
            "window.dispatchEvent(new Event('gramvault-system-dark'))"
        } else {
            "window.dispatchEvent(new Event('gramvault-system-light'))"
        };
        let _ = window.eval(event);
    }
}

pub async fn apply(window: &WebviewWindow, appearance: Appearance) -> tauri::Result<Theme> {
    let state = window.state::<SystemAppearance>();
    let mut updates = state.current.subscribe();
    if matches!(appearance, Appearance::System) {
        let _ = tokio::time::timeout(
            WAIT,
            updates.wait_for(|theme| !matches!(theme, PortalTheme::Pending)),
        )
        .await;
    }
    let mut preference = state.preference.lock().unwrap();
    *preference = appearance;
    let theme = appearance
        .forced_theme()
        .unwrap_or_else(|| match *updates.borrow() {
            PortalTheme::Known(theme) => theme,
            _ => state.fallback,
        });
    window.set_theme(Some(theme))?;
    set_background(window, theme)?;
    Ok(theme)
}
