use crate::catalog::{Browser, Source, View, ViewRequest};
use gramvault_catalog::CatalogError;
use std::sync::{Arc, Mutex};

pub struct CatalogState(Option<Arc<Mutex<Browser>>>);

impl CatalogState {
    pub fn new() -> Self {
        let root = std::env::var_os("GRAMVAULT_DATA_ROOT")
            .map(std::path::PathBuf::from)
            .or_else(|| gramvault_platform::paths::default_data_root().ok());
        Self(root.map(|root| Arc::new(Mutex::new(Browser::new(root)))))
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
