use crate::bridge::{CommandId, Submit};
use crate::catalog::{Browser, Source, View, ViewRequest};
use crate::live::{Inbox, InboxView, LiveCore, LiveStatus};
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
