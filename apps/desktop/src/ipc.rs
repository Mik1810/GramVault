use crate::bridge::{CommandId, Submit};
use crate::catalog::{Browser, FolderPage, FolderRequest, Source, View, ViewRequest};
use crate::live::{ApiInfo, Inbox, InboxView, LiveCore, LiveStatus};
use gramvault_app::driver::Command;
use gramvault_app::user_error::{Code, UserError};
use gramvault_catalog::CatalogError;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Time given to the session to close the vault and TDLib when the app exits.
pub const LIVE_SHUTDOWN: Duration = Duration::from_secs(15);

pub fn data_root() -> Option<PathBuf> {
    std::env::var_os("GRAMVAULT_DATA_ROOT")
        .map(PathBuf::from)
        .or_else(|| gramvault_platform::paths::default_data_root().ok())
}

pub struct CatalogState(Option<Arc<Mutex<Browser>>>);

impl CatalogState {
    pub fn new() -> Self {
        Self(data_root().map(|root| Arc::new(Mutex::new(Browser::new(root)))))
    }

    /// STORAGE-03: the window lets the catalog of a vault go while a
    /// realignment rebuilds and replaces it, and keeps it closed until then.
    pub fn rebuilding_hook(&self) -> Option<crate::live::RebuildingHook> {
        let browser = self.0.clone()?;
        Some(Arc::new(move |vault: Option<uuid::Uuid>| {
            let vault = vault.and_then(|id| gramvault_domain::VaultId::from_uuid(id).ok());
            browser
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .hold(vault);
        }))
    }
}

async fn read<T: Send + 'static>(
    state: &CatalogState,
    operation: impl FnOnce(&mut Browser) -> Result<T, CatalogError> + Send + 'static,
) -> Result<T, UserError> {
    let browser = state.0.clone().ok_or_else(|| {
        UserError::new(Code::DataFolderUnavailable).detail("the data folder is unknown")
    })?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut browser = browser.lock().map_err(|_| CatalogError::Worker)?;
        operation(&mut browser)
    })
    .await
    .map_err(|error| UserError::new(Code::Unexpected).detail(error))?
    .map_err(UserError::from)
}

#[tauri::command]
pub async fn catalog_sources(
    state: tauri::State<'_, CatalogState>,
) -> Result<Vec<Source>, UserError> {
    read(&state, Browser::sources).await
}

#[tauri::command]
pub async fn catalog_view(
    state: tauri::State<'_, CatalogState>,
    request: ViewRequest,
) -> Result<View, UserError> {
    read(&state, move |browser| browser.view(request)).await
}

#[tauri::command]
pub async fn catalog_folders(
    state: tauri::State<'_, CatalogState>,
    request: FolderRequest,
) -> Result<FolderPage, UserError> {
    read(&state, move |browser| browser.folders(request)).await
}

/// The Telegram session of this window. The UI polls it: no event
/// permission is needed and a missed poll loses nothing.
pub struct LiveState {
    pub core: LiveCore,
    inbox: Inbox,
    /// The archives as folders in File Explorer (#52).
    #[cfg(windows)]
    pub explorer: crate::explorer::Explorer,
}

impl LiveState {
    pub fn new(catalog: &CatalogState) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(PathBuf::from));
        Self {
            core: match catalog.rebuilding_hook() {
                Some(hook) => LiveCore::new(data_root(), exe_dir).on_rebuilding(hook),
                None => LiveCore::new(data_root(), exe_dir),
            },
            inbox: Inbox::default(),
            #[cfg(windows)]
            explorer: crate::explorer::Explorer::default(),
        }
    }
}

/// Whether the archives are shown as folders in File Explorer (#52).
#[tauri::command]
pub fn explorer_status(state: tauri::State<'_, LiveState>) -> bool {
    #[cfg(windows)]
    return state.explorer.is_on();
    #[cfg(not(windows))]
    {
        let _ = state;
        false
    }
}

/// The menu of the icon in the notification area, in the window's language
/// (Windows; nothing elsewhere).
#[tauri::command]
pub fn tray_labels(app: tauri::AppHandle, open: String, quit: String) {
    #[cfg(windows)]
    crate::background::set_labels(&app, open, quit);
    #[cfg(not(windows))]
    let _ = (app, open, quit);
}

/// GramVault runs from its Microsoft Store package (#70): the Store updates
/// it, and its package gives the entry in File Explorer's navigation pane.
/// Always false outside Windows.
#[tauri::command]
pub fn store_install() -> bool {
    #[cfg(windows)]
    return crate::explorer::pane::from_store();
    #[cfg(not(windows))]
    false
}

/// The GramVault entry in File Explorer's navigation pane (#52): whether it
/// can be turned on, is installed, and shows in this run.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneView {
    pub available: bool,
    pub installed: bool,
    pub active: bool,
    /// The last change was declined at the administrator prompt.
    pub cancelled: bool,
}

#[tauri::command]
pub fn explorer_pane_status() -> PaneView {
    #[cfg(windows)]
    {
        let status = crate::explorer::pane::status();
        PaneView {
            available: status.available,
            installed: status.installed,
            active: status.active,
            cancelled: false,
        }
    }
    #[cfg(not(windows))]
    PaneView::default()
}

/// Adds or removes the entry: trusts or forgets GramVault's certificate (one
/// administrator prompt) and installs or removes the package. Takes effect at
/// the next launch.
#[tauri::command]
pub async fn explorer_pane_set(enabled: bool) -> Result<PaneView, UserError> {
    #[cfg(windows)]
    {
        use crate::explorer::pane;
        let outcome = if enabled {
            pane::enable()
        } else {
            pane::disable()
        }
        .map_err(|error| UserError::new(Code::Unexpected).detail(error))?;
        Ok(PaneView {
            cancelled: matches!(outcome, pane::Outcome::Cancelled),
            ..explorer_pane_status()
        })
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err(UserError::new(Code::InvalidRequest)
            .detail("the navigation pane entry exists only on Windows"))
    }
}

/// Turns the File Explorer folders on (signed in) or off (they leave File
/// Explorer). Windows only.
#[tauri::command]
pub async fn explorer_set(
    app: tauri::AppHandle,
    state: tauri::State<'_, LiveState>,
    enabled: bool,
) -> Result<bool, UserError> {
    #[cfg(windows)]
    {
        use tauri::Manager;
        if enabled {
            let (data_root, account) = state.core.mirror_target().ok_or_else(|| {
                UserError::new(Code::InvalidRequest).detail("sign in to Telegram first")
            })?;
            // Changes made in File Explorer go to the driver like the window's.
            let (submit, open, idle) = (app.clone(), app.clone(), app);
            let edits = crate::explorer::Edits {
                submit: Box::new(move |command| {
                    matches!(
                        submit.state::<LiveState>().core.submit(command),
                        Ok(Submit::Accepted(_))
                    )
                }),
                open_vault: Box::new(move || open.state::<LiveState>().core.writable_vault()),
                idle: Box::new(move || idle.state::<LiveState>().core.idle()),
            };
            state
                .explorer
                .start(data_root, account, state.core.mirror.clone(), edits)
                .map_err(|error| UserError::new(Code::Unexpected).detail(error))?;
        } else {
            state.explorer.stop(true);
        }
        Ok(state.explorer.is_on())
    }
    #[cfg(not(windows))]
    {
        let _ = (app, state, enabled);
        Err(UserError::new(Code::InvalidRequest)
            .detail("File Explorer folders exist only on Windows"))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveView {
    status: LiveStatus,
    #[serde(flatten)]
    inbox: InboxView,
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
                paths.iter().map(|path| chosen(path)).collect(),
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

/// A path the user picked or dropped, with the folders on its way resolved
/// once, now: the core never reads through a symbolic link, and some systems
/// hand out paths under one (Flatpak's document portal, /run/user/<uid>/doc
/// to /run/flatpak/doc; /home to /var/home on Fedora Silverblue). The item
/// itself is kept as named, so a link picked as such is still refused. Linux
/// only: on Windows canonical paths take the \\?\ form.
fn chosen(path: &std::path::Path) -> String {
    #[cfg(target_os = "linux")]
    let resolved = path
        .parent()
        .zip(path.file_name())
        .and_then(|(parent, name)| {
            std::fs::canonicalize(parent)
                .ok()
                .map(|parent| parent.join(name))
        });
    #[cfg(not(target_os = "linux"))]
    let resolved: Option<PathBuf> = None;
    resolved
        .as_deref()
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn paths(picked: Option<Vec<PathBuf>>) -> Vec<String> {
    picked
        .unwrap_or_default()
        .iter()
        .map(|path| chosen(path))
        .collect()
}

fn picker_failed(error: impl std::fmt::Display) -> UserError {
    UserError::new(Code::PickerFailed).detail(error)
}

/// Shows the system's own file or folder picker over the window, on a
/// worker thread: Windows' dialog, or on Linux the XDG desktop portal's.
async fn picker<T: Send + 'static>(
    window: tauri::Window,
    title: String,
    pick: impl FnOnce(rfd::FileDialog) -> T + Send + 'static,
) -> Result<T, UserError> {
    tauri::async_runtime::spawn_blocking(move || {
        pick(rfd::FileDialog::new().set_parent(&window).set_title(title))
    })
    .await
    .map_err(picker_failed)
}

/// The system's picker for files or folders to upload; empty when cancelled.
/// The title comes from the window, already in the user's language.
#[tauri::command]
pub async fn pick_upload(
    window: tauri::Window,
    folders: bool,
    title: String,
) -> Result<Vec<String>, UserError> {
    picker(window, title, move |dialog| {
        paths(if folders {
            dialog.pick_folders()
        } else {
            dialog.pick_files()
        })
    })
    .await
}

/// The system's picker for one folder (download or export destination).
#[tauri::command]
pub async fn pick_folder(
    window: tauri::Window,
    title: String,
) -> Result<Option<String>, UserError> {
    picker(window, title, |dialog| {
        dialog.pick_folder().map(|path| chosen(&path))
    })
    .await
}

/// The system Downloads folder, shown as the default in Settings.
#[tauri::command]
pub fn default_download_dir() -> Option<String> {
    gramvault_app::driver::downloads_dir().map(|path| path.to_string_lossy().into_owned())
}

/// Reads the saved credentials, which on Linux may wait for the user to unlock
/// the system keyring: async, so the UI thread keeps drawing meanwhile.
#[tauri::command]
pub async fn live_start(state: tauri::State<'_, LiveState>) -> Result<LiveStatus, UserError> {
    Ok(state.core.start(state.inbox.clone()))
}

/// Async for the same reason as `live_start`: it may wait for the keyring.
#[tauri::command]
pub async fn api_credentials(state: tauri::State<'_, LiveState>) -> Result<ApiInfo, UserError> {
    Ok(state.core.api_info())
}

/// my.telegram.org in the default browser, for the credentials page.
#[tauri::command]
pub fn open_my_telegram() -> Result<(), UserError> {
    gramvault_platform::open::open_my_telegram().map_err(|error| {
        UserError::new(Code::OpenBrowserFailed)
            .with("url", gramvault_platform::open::MY_TELEGRAM)
            .detail(error)
    })
}

/// The app version, for the About card in Settings and the new-version
/// check: the one in tauri.conf.json, as for the updater (#82). The release
/// workflow checks that it matches Cargo.toml's.
#[tauri::command]
pub fn app_version(app: tauri::AppHandle) -> String {
    app.package_info().version.to_string()
}

/// What the About card and the new-version notice open: one of the fixed
/// web pages, or one of the two license files the installer puts beside the
/// executable.
#[tauri::command]
pub fn open_about(item: String) -> Result<(), UserError> {
    use gramvault_platform::open::{WebPage, open_web_page, open_with_default_app};
    let page = match item.as_str() {
        "guide" => Some(WebPage::Guide),
        "privacy" => Some(WebPage::Privacy),
        "source" => Some(WebPage::Source),
        "download" => Some(WebPage::Download),
        _ => None,
    };
    if let Some(page) = page {
        return open_web_page(page).map_err(|error| {
            UserError::new(Code::OpenBrowserFailed)
                .with("url", page.url())
                .detail(error)
        });
    }
    let file = match item.as_str() {
        "license" => "LICENSE.txt",
        "notices" => "THIRD_PARTY_NOTICES.txt",
        _ => return Err(UserError::new(Code::InvalidRequest).detail("unknown About item")),
    };
    // Beside the executable (MSI); the .deb puts them in <prefix>/share/doc.
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from));
    let path = exe_dir
        .iter()
        .flat_map(|dir| {
            let packaged = dir
                .parent()
                .map(|prefix| prefix.join("share").join("doc").join("gramvault"));
            [Some(dir.join(file)), packaged.map(|doc| doc.join(file))]
        })
        .flatten()
        .find(|path| path.is_file())
        .ok_or_else(|| UserError::new(Code::InstalledOnly).with("file", file))?;
    open_with_default_app(&path).map_err(|error| {
        UserError::new(Code::OpenFailed)
            .with("file", file)
            .detail(error)
    })
}

/// Blocks while a session not yet signed in closes, so it runs off the UI thread.
#[tauri::command]
pub async fn save_api_credentials(
    state: tauri::State<'_, LiveState>,
    api_id: String,
    api_hash: String,
) -> Result<(), UserError> {
    state.core.save_credentials(&api_id, &api_hash)
}

#[tauri::command]
pub fn live_poll(state: tauri::State<'_, LiveState>, after: Option<u64>) -> LiveView {
    LiveView {
        status: state.core.status(),
        inbox: state.inbox.poll(after),
    }
}

/// Direct reply to the creation dialog. It never enters the driver status or command history.
#[tauri::command]
pub fn new_archive_recovery_key() -> String {
    use gramvault_protocol::crypto::{ArchiveKey, ExposeSecret};
    ArchiveKey::generate()
        .recovery_key()
        .expose_secret()
        .to_owned()
}

#[tauri::command]
pub fn live_submit(
    state: tauri::State<'_, LiveState>,
    command: Command,
) -> Result<SubmitReply, UserError> {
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

#[tauri::command]
pub async fn live_queue_download_batch(
    state: tauri::State<'_, LiveState>,
    command: Command,
) -> Result<serde_json::Value, UserError> {
    state.core.queue_download_batch(command).await
}
