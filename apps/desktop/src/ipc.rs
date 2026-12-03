use crate::bridge::{CommandId, Submit};
use crate::catalog::{Browser, Source, View, ViewRequest};
use crate::live::{ApiInfo, Inbox, InboxView, LiveCore, LiveStatus};
use gramvault_app::driver::Command;
use gramvault_catalog::CatalogError;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Time given to the session to close the vault and TDLib when the app exits.
pub const LIVE_SHUTDOWN: Duration = Duration::from_secs(15);

fn data_root() -> Option<PathBuf> {
    std::env::var_os("GRAMVAULT_DATA_ROOT")
        .map(PathBuf::from)
        .or_else(|| gramvault_platform::paths::default_data_root().ok())
}

pub struct CatalogState(Option<Arc<Mutex<Browser>>>);

impl CatalogState {
    pub fn new() -> Self {
        Self(data_root().map(|root| Arc::new(Mutex::new(Browser::new(root)))))
    }
}

async fn read<T: Send + 'static>(
    state: &CatalogState,
    operation: impl FnOnce(&mut Browser) -> Result<T, CatalogError> + Send + 'static,
) -> Result<T, String> {
    let browser = state
        .0
        .clone()
        .ok_or_else(|| "Cartella dati di GramVault non disponibile.".to_owned())?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut browser = browser.lock().map_err(|_| CatalogError::Worker)?;
        operation(&mut browser)
    })
    .await
    .map_err(|_| "Lettura del catalogo interrotta.".to_owned())?
    .map_err(|error| {
        match error {
            CatalogError::StaleCursor | CatalogError::InvalidCursor => {
                "Il catalogo è cambiato. Ricarica dalla prima pagina."
            }
            CatalogError::NotFound => "Il catalogo o la cartella non è più disponibile.",
            CatalogError::MigrationHistory
            | CatalogError::NewerSchema { .. }
            | CatalogError::ForeignDatabase => {
                "Il formato del catalogo non è compatibile con questa build."
            }
            _ => "Impossibile leggere il catalogo locale.",
        }
        .to_owned()
    })
}

#[tauri::command]
pub async fn catalog_sources(state: tauri::State<'_, CatalogState>) -> Result<Vec<Source>, String> {
    read(&state, Browser::sources).await
}

#[tauri::command]
pub async fn catalog_view(
    state: tauri::State<'_, CatalogState>,
    request: ViewRequest,
) -> Result<View, String> {
    read(&state, move |browser| browser.view(request)).await
}

/// The Telegram session of this window. The UI polls it: no event
/// permission is needed and a missed poll loses nothing.
pub struct LiveState {
    pub core: LiveCore,
    inbox: Inbox,
}

impl LiveState {
    pub fn new() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(PathBuf::from));
        Self {
            core: LiveCore::new(data_root(), exe_dir),
            inbox: Inbox::default(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveView {
    status: LiveStatus,
    #[serde(flatten)]
    inbox: InboxView,
}

fn view(state: &LiveState) -> LiveView {
    LiveView {
        status: state.core.status(),
        inbox: state.inbox.take(),
    }
}

impl LiveState {
    /// Shell drag-and-drop events from the window (#25).
    pub fn drag(&self, event: &tauri::DragDropEvent) {
        match event {
            tauri::DragDropEvent::Enter { position, .. }
            | tauri::DragDropEvent::Over { position } => {
                self.inbox.hovering(Some((position.x, position.y)));
            }
            tauri::DragDropEvent::Drop { paths, position } => self.inbox.dropped(
                paths
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
                position.x,
                position.y,
            ),
            tauri::DragDropEvent::Leave => self.inbox.hovering(None),
            _ => {}
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitReply {
    accepted: Option<CommandId>,
    busy: bool,
    closed: bool,
}

fn paths(picked: Option<Vec<PathBuf>>) -> Vec<String> {
    picked
        .unwrap_or_default()
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

/// Windows' own picker for files or folders to upload; empty when cancelled.
#[tauri::command]
pub async fn pick_upload(window: tauri::Window, folders: bool) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = rfd::FileDialog::new().set_parent(&window);
        paths(if folders {
            dialog.set_title("Cartelle da caricare").pick_folders()
        } else {
            dialog.set_title("File da caricare").pick_files()
        })
    })
    .await
    .map_err(|_| "Selezione interrotta.".to_owned())
}

/// Windows' own picker for one folder (download or export destination).
#[tauri::command]
pub async fn pick_folder(window: tauri::Window, title: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_parent(&window)
            .set_title(title)
            .pick_folder()
            .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|_| "Selezione interrotta.".to_owned())
}

/// The system Downloads folder, shown as the default in Settings.
#[tauri::command]
pub fn default_download_dir() -> Option<String> {
    gramvault_app::driver::downloads_dir().map(|path| path.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn live_start(state: tauri::State<'_, LiveState>) -> LiveView {
    state.core.start(state.inbox.clone());
    view(&state)
}

#[tauri::command]
pub fn api_credentials(state: tauri::State<'_, LiveState>) -> ApiInfo {
    state.core.api_info()
}

/// my.telegram.org in the default browser, for the credentials page.
#[tauri::command]
pub fn open_my_telegram() -> Result<(), String> {
    gramvault_platform::open::open_my_telegram().map_err(|_| {
        format!(
            "Apri {} nel browser.",
            gramvault_platform::open::MY_TELEGRAM
        )
    })
}

/// The app version, for the About card in Settings.
#[tauri::command]
pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// What the About card opens: one of the fixed web pages, or one of the two
/// license files the installer puts beside the executable.
#[tauri::command]
pub fn open_about(item: String) -> Result<(), String> {
    use gramvault_platform::open::{WebPage, open_web_page, open_with_default_app};
    let page = match item.as_str() {
        "guide" => Some(WebPage::Guide),
        "privacy" => Some(WebPage::Privacy),
        "source" => Some(WebPage::Source),
        _ => None,
    };
    if let Some(page) = page {
        return open_web_page(page).map_err(|_| format!("Apri {} nel browser.", page.url()));
    }
    let file = match item.as_str() {
        "license" => "LICENSE.txt",
        "notices" => "THIRD_PARTY_NOTICES.txt",
        _ => return Err("Elemento non valido.".into()),
    };
    let path = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(file)))
        .filter(|path| path.is_file())
        .ok_or_else(|| format!("{file} è incluso nella versione installata."))?;
    open_with_default_app(&path).map_err(|_| format!("Impossibile aprire {file}."))
}

/// Blocks while a session not yet signed in closes, so it runs off the UI thread.
#[tauri::command]
pub async fn save_api_credentials(
    state: tauri::State<'_, LiveState>,
    api_id: String,
    api_hash: String,
) -> Result<(), String> {
    state.core.save_credentials(&api_id, &api_hash)
}

#[tauri::command]
pub fn live_poll(state: tauri::State<'_, LiveState>) -> LiveView {
    view(&state)
}

#[tauri::command]
pub fn live_submit(
    state: tauri::State<'_, LiveState>,
    command: Command,
) -> Result<SubmitReply, String> {
    let outcome = state.core.submit(command)?;
    Ok(SubmitReply {
        accepted: match outcome {
            Submit::Accepted(id) => Some(id),
            _ => None,
        },
        busy: outcome == Submit::Busy,
        closed: outcome == Submit::Closed,
    })
}
