use crate::bridge::{CommandId, Submit};
use crate::catalog::{
    Browser, FolderPage, FolderRequest, FolderSizes, SizesRequest, Source, View, ViewRequest,
};
use crate::live::{ApiInfo, Inbox, InboxView, LiveCore, LiveStatus, ProxyInfo};
use gramvault_app::driver::Command;
use gramvault_app::proxy::{Proxy, SavedProxy};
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

#[tauri::command]
pub async fn catalog_folder_sizes(
    state: tauri::State<'_, CatalogState>,
    request: SizesRequest,
) -> Result<FolderSizes, UserError> {
    read(&state, move |browser| browser.folder_sizes(request)).await
}

/// The Telegram session of this window. The UI polls it: no event
/// permission is needed and a missed poll loses nothing.
pub struct LiveState {
    pub core: LiveCore,
    inbox: Inbox,
    /// The archives as folders in File Explorer (#52).
    #[cfg(windows)]
    pub explorer: crate::explorer::Explorer,
    /// The synced folder being checked or uploaded (#96).
    sync: crate::sync::Jobs,
}

impl LiveState {
    pub fn new(catalog: &CatalogState) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(PathBuf::from));
        let sync = crate::sync::Jobs::default();
        Self {
            core: match catalog.rebuilding_hook() {
                Some(hook) => {
                    let jobs = sync.clone();
                    let hook: crate::live::RebuildingHook = Arc::new(move |vault| {
                        jobs.invalidate();
                        hook(vault);
                    });
                    LiveCore::new(data_root(), exe_dir).on_rebuilding(hook)
                }
                None => LiveCore::new(data_root(), exe_dir),
            }
            .make_pictures(Arc::new(crate::pictures::make)),
            inbox: Inbox::default(),
            sync,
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

/// The saved proxy, without its secrets. Async, as every read of what the
/// system protects: it may wait for the keyring.
#[tauri::command]
pub async fn proxy_info(
    state: tauri::State<'_, LiveState>,
) -> Result<Option<ProxyInfo>, UserError> {
    Ok(state.core.saved_proxy()?.as_ref().map(ProxyInfo::from))
}

/// The saved proxy as it was entered, for the form that changes it.
#[tauri::command]
pub async fn proxy_edit(state: tauri::State<'_, LiveState>) -> Result<Option<Proxy>, UserError> {
    Ok(state.core.saved_proxy()?.map(|saved| saved.proxy))
}

/// Whether a proxy reaches Telegram; nothing is saved.
#[tauri::command]
pub async fn proxy_test(state: tauri::State<'_, LiveState>, proxy: Proxy) -> Result<(), UserError> {
    state.core.test_proxy(&proxy).await
}

/// Saves a proxy and uses it from now on.
#[tauri::command]
pub async fn proxy_save(state: tauri::State<'_, LiveState>, proxy: Proxy) -> Result<(), UserError> {
    let saved = SavedProxy {
        enabled: true,
        proxy,
    };
    state.core.set_proxy(Some(saved)).await
}

/// Turns the saved proxy on or off; it stays saved.
#[tauri::command]
pub async fn proxy_enable(
    state: tauri::State<'_, LiveState>,
    enabled: bool,
) -> Result<(), UserError> {
    state.core.enable_proxy(enabled).await
}

#[tauri::command]
pub async fn proxy_remove(state: tauri::State<'_, LiveState>) -> Result<(), UserError> {
    state.core.set_proxy(None).await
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

// The player in the Details pane (#117).

/// Opens a file for the player and gives the token that names it, with the
/// address of its bytes where the window's own protocol cannot carry them.
#[tauri::command]
pub async fn stream_open(
    state: tauri::State<'_, LiveState>,
    vault_id: gramvault_domain::VaultId,
    node: gramvault_domain::NodeId,
) -> Result<serde_json::Value, UserError> {
    // WebKitGTK plays media only over HTTP: a server on 127.0.0.1 lives as
    // long as the file is open.
    #[cfg(not(windows))]
    let listener = gramvault_app::stream::loopback::listen()
        .await
        .map_err(|_| UserError::new(Code::Unexpected))?;
    let opened = state
        .core
        .request(Command::OpenStream { vault_id, node })
        .await?;
    #[cfg(not(windows))]
    let opened = {
        let mut opened = opened;
        let token = opened["token"].as_str().unwrap_or_default().to_owned();
        let player = state.core.player.clone();
        opened["url"] = gramvault_app::stream::loopback::serve(listener, player, token)
            .map_err(|_| UserError::new(Code::Unexpected))?
            .into();
        opened
    };
    Ok(opened)
}

/// Where the media components come from: those of the system cannot be used
/// by an AppImage, which carries its own older libraries, nor by Flatpak.
#[tauri::command]
pub fn packaged_as() -> &'static str {
    if std::env::var_os("FLATPAK_ID").is_some() {
        "flatpak"
    } else if std::env::var_os("APPIMAGE").is_some() {
        "appimage"
    } else {
        "system"
    }
}

#[tauri::command]
pub async fn stream_close(
    state: tauri::State<'_, LiveState>,
    token: String,
) -> Result<(), UserError> {
    state
        .core
        .request(Command::CloseStream { token })
        .await
        .map(|_| ())
}

/// Why the player stopped; None when the bytes arrived and the format is to
/// blame.
#[tauri::command]
pub fn stream_problem(state: tauri::State<'_, LiveState>, token: String) -> Option<&'static str> {
    state
        .core
        .player
        .problem(&token)
        .map(gramvault_app::stream::StreamError::code)
}

/// The small picture of a version (#121) listed by the last `open_pictures`,
/// once it has come from Telegram: a JPEG, or nothing.
#[tauri::command]
pub async fn take_picture(
    state: tauri::State<'_, LiveState>,
    version: gramvault_domain::VersionId,
) -> Result<tauri::ipc::Response, UserError> {
    let picture = state.core.pictures.clone().take(version).await;
    Ok(tauri::ipc::Response::new(picture.unwrap_or_default()))
}

/// Looks for the small pictures of the files in the grid (#121).
#[tauri::command]
pub async fn open_pictures(
    state: tauri::State<'_, LiveState>,
    vault_id: gramvault_domain::VaultId,
    files: Vec<gramvault_app::driver::PictureOf>,
) -> Result<serde_json::Value, UserError> {
    state
        .core
        .request(Command::OpenPictures { vault_id, files })
        .await?;
    let listed = state.core.pictures.clone().listed().await;
    listed.ok_or_else(|| UserError::new(Code::TelegramSlow))
}

/// The small picture of a file in the Saved Messages listed by the last
/// `open_saved_pictures`: a JPEG, or nothing.
#[tauri::command]
pub async fn take_saved_picture(
    state: tauri::State<'_, LiveState>,
    message: i64,
) -> Result<tauri::ipc::Response, UserError> {
    let picture = state.core.saved_pictures.clone().take(message).await;
    Ok(tauri::ipc::Response::new(picture.unwrap_or_default()))
}

/// Looks for the small pictures of the files in some messages of `chat`, or
/// of the Saved Messages.
#[tauri::command]
pub async fn open_saved_pictures(
    state: tauri::State<'_, LiveState>,
    chat: Option<i64>,
    messages: Vec<i64>,
) -> Result<serde_json::Value, UserError> {
    state
        .core
        .request(Command::OpenSavedPictures { chat, messages })
        .await?;
    let listed = state.core.saved_pictures.clone().listed().await;
    listed.ok_or_else(|| UserError::new(Code::TelegramSlow))
}

/// Has the small photos of these chats fetched.
#[tauri::command]
pub async fn open_chat_photos(
    state: tauri::State<'_, LiveState>,
    chats: Vec<i64>,
) -> Result<serde_json::Value, UserError> {
    state.core.request(Command::OpenChatPhotos { chats }).await
}

/// The photo of a chat asked for with the last `open_chat_photos`: a JPEG,
/// or nothing.
#[tauri::command]
pub async fn take_chat_photo(
    state: tauri::State<'_, LiveState>,
    chat: i64,
) -> Result<tauri::ipc::Response, UserError> {
    let photo = state.core.chat_photos.clone().take(chat).await;
    Ok(tauri::ipc::Response::new(photo.unwrap_or_default()))
}

/// Whether uploaded photos and films carry a small picture (#121): the
/// setting is the window's, which tells it when it opens.
#[tauri::command]
pub fn set_previews(state: tauri::State<'_, LiveState>, on: bool) {
    state
        .core
        .previews
        .store(on, std::sync::atomic::Ordering::Release);
}

/// The bytes of the file in the player, for the window's own media element:
/// `gvstream://localhost/<token>`, on Windows `http://gvstream.localhost/`.
#[cfg(windows)]
pub fn serve_stream(
    context: tauri::UriSchemeContext<'_, tauri::Wry>,
    request: tauri::http::Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    use tauri::Manager;
    if context.webview_label() != "main" {
        return responder.respond(tauri::http::Response::new(Vec::new()));
    }
    let player = context
        .app_handle()
        .state::<LiveState>()
        .core
        .player
        .clone();
    tauri::async_runtime::spawn(async move {
        let range = request
            .headers()
            .get("range")
            .and_then(|range| range.to_str().ok());
        let answer = player
            .answer(request.method().as_str(), request.uri().path(), range)
            .await;
        let mut response = tauri::http::Response::builder().status(answer.status);
        for (name, value) in answer.headers {
            response = response.header(name, value);
        }
        // Only known names and numbers: it cannot be malformed.
        if let Ok(response) = response.body(answer.body) {
            responder.respond(response);
        }
    });
}

// Synced folders (#96).

fn sync_archive(state: &LiveState) -> Result<crate::sync::Archive, UserError> {
    state
        .core
        .sync_archive()
        .ok_or_else(|| UserError::new(Code::InvalidRequest).detail("no archive open to write"))
}

async fn sync_view(
    catalog: &CatalogState,
    archive: &crate::sync::Archive,
) -> Result<gramvault_catalog::queries::sync::SyncView, UserError> {
    let (account, vault) = (archive.account, archive.vault);
    read(catalog, move |browser| browser.sync_view(account, vault)).await
}

/// Runs what reads or writes files off the UI thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, UserError> + Send + 'static,
) -> Result<T, UserError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| UserError::new(Code::Unexpected).detail(error))?
}

#[tauri::command]
pub async fn sync_list(
    state: tauri::State<'_, LiveState>,
    catalog: tauri::State<'_, CatalogState>,
) -> Result<Vec<crate::sync::FolderView>, UserError> {
    let archive = sync_archive(&state)?;
    let view = sync_view(&catalog, &archive).await?;
    blocking(move || crate::sync::folders(&archive, &view)).await
}

/// Adds a folder of this PC. Without `target`, it goes into the folder of the
/// same name at the top of the archive, made if it is not there (it is used
/// while still on its way).
#[tauri::command]
pub async fn sync_add(
    state: tauri::State<'_, LiveState>,
    catalog: tauri::State<'_, CatalogState>,
    source: PathBuf,
    target: Option<gramvault_domain::NodeId>,
) -> Result<uuid::Uuid, UserError> {
    let archive = sync_archive(&state)?;
    let source = {
        let archive = archive.clone();
        blocking(move || crate::sync::check(&archive, &source)).await?
    };
    let target = match target {
        Some(target) => target,
        None => {
            let name = crate::sync::default_name(&source)?;
            let view = sync_view(&catalog, &archive).await?;
            match crate::sync::namesake(&view, &name) {
                Some(node) => node,
                None => {
                    let (command, node) =
                        crate::sync::new_folder(archive.vault.as_uuid(), view.root, &name);
                    let answer = state.core.request(command).await?;
                    let result: gramvault_app::sync::BlockResult =
                        serde_json::from_value(answer)
                            .map_err(|error| UserError::new(Code::Unexpected).detail(error))?;
                    // A file of that name is in the way.
                    if result.handled.iter().any(|(_, reason)| reason.is_some()) {
                        return Err(UserError::new(Code::EditNameTaken));
                    }
                    node
                }
            }
        }
    };
    blocking(move || crate::sync::add(&archive, source, target)).await
}

#[tauri::command]
pub async fn sync_remove(
    state: tauri::State<'_, LiveState>,
    id: uuid::Uuid,
) -> Result<(), UserError> {
    let archive = sync_archive(&state)?;
    let jobs = state.sync.clone();
    blocking(move || crate::sync::remove(&archive, id)).await?;
    jobs.cancel(id, false);
    jobs.changed();
    Ok(())
}

/// Starts the check of a folder; `sync_status` follows it.
#[tauri::command]
pub async fn sync_scan(
    state: tauri::State<'_, LiveState>,
    catalog: tauri::State<'_, CatalogState>,
    id: uuid::Uuid,
) -> Result<(), UserError> {
    let archive = sync_archive(&state)?;
    let jobs = state.sync.clone();
    let (preview, stop, seen) = jobs.begin(archive.vault, id)?;
    match sync_view(&catalog, &archive).await {
        Ok(view) => {
            tauri::async_runtime::spawn_blocking(move || {
                jobs.scanned(
                    preview,
                    crate::sync::scan(&archive, &view, id, &stop, &seen),
                );
            });
        }
        Err(error) => jobs.scanned(preview, Err(error)),
    }
    Ok(())
}

/// Uploads the preview the user confirmed.
#[tauri::command]
pub async fn sync_apply(
    app: tauri::AppHandle,
    state: tauri::State<'_, LiveState>,
    preview: u64,
) -> Result<(), UserError> {
    let archive = sync_archive(&state)?;
    let jobs = state.sync.clone();
    let (folder, run, stop) = jobs.confirm(archive.vault, preview)?;
    tauri::async_runtime::spawn(upload(
        app.clone(),
        archive,
        jobs,
        preview,
        folder,
        run,
        stop,
        true,
    ));
    Ok(())
}

/// The versions of a file (#115). A local read, also of an archive open
/// read-only.
#[tauri::command]
pub async fn catalog_versions(
    state: tauri::State<'_, CatalogState>,
    // Text, as in `Source`: the whole number does not fit in JavaScript.
    account: String,
    vault: gramvault_domain::VaultId,
    node: gramvault_domain::NodeId,
) -> Result<gramvault_catalog::content::FileVersions, UserError> {
    let account = account
        .parse()
        .map_err(|_| UserError::new(Code::InvalidRequest))?;
    read(&state, move |browser| {
        browser.file_versions(account, vault, node)
    })
    .await
}

/// Makes an earlier version of a file current again (#115), if the file is
/// still at the revision the user saw. The synced folders are told first: if
/// that cannot be written down, nothing is restored.
#[tauri::command]
pub async fn restore_version(
    state: tauri::State<'_, LiveState>,
    catalog: tauri::State<'_, CatalogState>,
    node: gramvault_domain::NodeId,
    version: gramvault_domain::VersionId,
    seen: gramvault_domain::Revision,
) -> Result<serde_json::Value, UserError> {
    let archive = sync_archive(&state)?;
    let view = sync_view(&catalog, &archive).await?;
    let added = gramvault_domain::VersionId::new_random();
    let vault_id = archive.vault.as_uuid();
    blocking(move || crate::sync::hold_restored(&archive, &view, node, seen, added)).await?;
    state
        .core
        .request(gramvault_app::driver::Command::RestoreVersion {
            vault_id,
            node,
            version,
            seen,
            added,
        })
        .await
}

/// Sends a confirmed run to the driver and records how it ended. `reviewed`:
/// the user confirmed its preview.
#[allow(clippy::too_many_arguments)]
async fn upload(
    app: tauri::AppHandle,
    archive: crate::sync::Archive,
    jobs: crate::sync::Jobs,
    preview: u64,
    folder: uuid::Uuid,
    run: gramvault_app::sync::Run,
    stop: Arc<std::sync::atomic::AtomicBool>,
    reviewed: bool,
) {
    use tauri::Manager;
    // Kept aside as it goes: a session that ends loses the run.
    let mut settled: (Vec<gramvault_app::sync::Left>, Vec<String>) = Default::default();
    let result = crate::sync::drive(
        run,
        archive.vault.as_uuid(),
        &stop,
        |command| {
            let app = app.clone();
            async move { app.state::<LiveState>().core.request(command).await }
        },
        |run| {
            jobs.progress(preview, run);
            if run.confirmed.len() + run.left.len() != settled.0.len() + settled.1.len() {
                settled = (run.left.clone(), run.confirmed.clone());
            }
        },
        crate::sync::POLL,
    )
    .await;
    if let Err(error) = &result {
        let (archive, code) = (archive.clone(), error.code);
        let stopped = stop.load(std::sync::atomic::Ordering::Relaxed);
        // Losing this only means a failed file is tried again.
        let _ = blocking(move || {
            crate::sync::note(&archive, folder, &settled.0, &settled.1)?;
            if !stopped {
                crate::sync::set_error(&archive, folder, Some(code))?;
            }
            Ok(())
        })
        .await;
    }
    // Whether what failed could be written down.
    let mut kept = true;
    if let Ok(run) = &result {
        let ended = {
            let (archive, run) = (archive.clone(), run.settled());
            blocking(move || crate::sync::remember(&archive, folder, &run, reviewed)).await
        };
        if let Err(error) = ended {
            // The folder says so, and no later step clears it.
            kept = false;
            let (archive, code) = (archive.clone(), error.code);
            let _ = blocking(move || crate::sync::set_error(&archive, folder, Some(code))).await;
        }
        // A check of what was just sent is what lets a rename be seen later.
        if run.uploaded > 0 && !run.stopped() {
            remember_contents(&app, &archive, folder, Arc::clone(&stop)).await;
        }
    }
    let uploaded = result
        .as_ref()
        .ok()
        .filter(|run| !run.stopped())
        .map(|run| run.uploaded);
    let left = jobs.ended(preview, result);
    // A stopped sync is not a sync done: the date stays.
    if let Some(uploaded) = uploaded
        && kept
    {
        let archive = archive.clone();
        // Losing this only loses the date shown in the list.
        let _ = blocking(move || crate::sync::finished(&archive, folder, uploaded, left)).await;
        jobs.changed();
    }
}

async fn remember_contents(
    app: &tauri::AppHandle,
    archive: &crate::sync::Archive,
    id: uuid::Uuid,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    use tauri::Manager;
    let Ok(view) = sync_view(&app.state::<CatalogState>(), archive).await else {
        return;
    };
    let archive = archive.clone();
    let _ =
        blocking(move || crate::sync::scan(&archive, &view, id, &stop, &Default::default())).await;
}

/// Whether `archive` is still the one open to write.
fn still_open(app: &tauri::AppHandle, archive: &crate::sync::Archive) -> bool {
    use tauri::Manager;
    app.state::<LiveState>()
        .core
        .sync_archive()
        .is_some_and(|open| open.vault == archive.vault && open.account == archive.account)
}

/// One automatic sync of one folder.
async fn sync_by_itself(app: &tauri::AppHandle, archive: &crate::sync::Archive, id: uuid::Uuid) {
    use tauri::Manager;
    let jobs = app.state::<LiveState>().sync.clone();
    let Some((preview, stop, seen)) = jobs.begin_automatic(archive.vault, id) else {
        return;
    };
    // Tried again at the next round; until then the folder says why not.
    if let Err(error) = check_and_upload(app, archive, &jobs, id, preview, stop, seen).await
        && !jobs.stopped(preview)
        && error.code != Code::BusyRetry
    {
        let _ = crate::sync::set_error(archive, id, Some(error.code));
    }
    // Whatever happened, the job does not stay; a later one is left alone.
    jobs.dismiss(preview);
    jobs.changed();
}

/// Check, then upload without a preview. The job of `preview` is there before
/// the folder is looked at again, so that turning it off reaches this sync.
async fn check_and_upload(
    app: &tauri::AppHandle,
    archive: &crate::sync::Archive,
    jobs: &crate::sync::Jobs,
    id: uuid::Uuid,
    preview: u64,
    stop: Arc<std::sync::atomic::AtomicBool>,
    seen: Arc<std::sync::atomic::AtomicU64>,
) -> Result<(), UserError> {
    use tauri::Manager;
    let wanted = || still_open(app, archive) && crate::sync::eligible(archive, id);
    if !wanted() {
        return Ok(());
    }
    let view = sync_view(&app.state::<CatalogState>(), archive).await?;
    let (plan, upload_it, skipped) = {
        let archive = archive.clone();
        blocking(move || {
            let mut plan = crate::sync::scan(&archive, &view, id, &stop, &seen)?;
            let skipped = plan.skipped.len() as u64;
            let upload_it = crate::sync::unattended(&archive, &view, id, &mut plan)?;
            Ok((plan, upload_it, skipped))
        })
        .await?
    };
    if !wanted() || jobs.stopped(preview) {
        return Ok(());
    }
    if !upload_it {
        // A folder just paused has not been synced.
        if crate::sync::folder(archive, id)?.paused.is_none() {
            let archive = archive.clone();
            blocking(move || crate::sync::finished(&archive, id, 0, skipped)).await?;
        }
        return Ok(());
    }
    jobs.scanned(preview, Ok(plan));
    let (folder, run, stop) = jobs.confirm(archive.vault, preview)?;
    upload(
        app.clone(),
        archive.clone(),
        jobs.clone(),
        preview,
        folder,
        run,
        stop,
        false,
    )
    .await;
    Ok(())
}

/// Syncs the folders set to automatic while GramVault runs.
pub async fn sync_automatically(app: tauri::AppHandle) {
    use tauri::Manager;
    let mut schedule = crate::sync::Schedule::default();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let state = app.state::<LiveState>();
        let archive = state.core.sync_archive();
        let woken = state.sync.woken();
        if !schedule.due(
            archive.as_ref().map(|archive| archive.vault),
            std::time::Instant::now(),
            woken,
        ) {
            continue;
        }
        let Some(archive) = archive else {
            continue;
        };
        for id in crate::sync::automatic(&archive).unwrap_or_default() {
            if !still_open(&app, &archive) {
                break;
            }
            sync_by_itself(&app, &archive, id).await;
        }
    }
}

#[tauri::command]
pub async fn sync_set_automatic(
    state: tauri::State<'_, LiveState>,
    catalog: tauri::State<'_, CatalogState>,
    id: uuid::Uuid,
    on: bool,
) -> Result<(), UserError> {
    let archive = sync_archive(&state)?;
    let jobs = state.sync.clone();
    let view = sync_view(&catalog, &archive).await?;
    blocking(move || crate::sync::set_automatic(&archive, &view, id, on)).await?;
    if on {
        jobs.wake();
    } else {
        // After saving: a sync starting now reads that it is off.
        jobs.cancel(id, true);
    }
    jobs.changed();
    Ok(())
}

/// Leaves folders and extensions out of a synced folder. What is running or
/// shown was made without them, so it stops.
#[tauri::command]
pub async fn sync_set_excluded(
    state: tauri::State<'_, LiveState>,
    id: uuid::Uuid,
    folders: Vec<String>,
    extensions: Vec<String>,
) -> Result<gramvault_app::sync::Exclusions, UserError> {
    let archive = sync_archive(&state)?;
    let jobs = state.sync.clone();
    let (exclude, changed) = {
        let archive = archive.clone();
        blocking(move || crate::sync::set_excluded(&archive, id, &folders, &extensions)).await?
    };
    if !changed {
        return Ok(exclude);
    }
    // First of all: a running sync queues more while it is not stopped.
    jobs.cancel(id, false);
    let forgotten = exclude.clone();
    blocking(move || {
        crate::sync::forget_excluded(&archive, id, &forgotten);
        Ok(())
    })
    .await?;
    jobs.changed();
    Ok(exclude)
}

/// The system's picker, opened in the synced folder, for one of its folders to
/// leave out; None when cancelled.
#[tauri::command]
pub async fn sync_pick_excluded(
    window: tauri::Window,
    state: tauri::State<'_, LiveState>,
    id: uuid::Uuid,
    title: String,
) -> Result<Option<String>, UserError> {
    let archive = sync_archive(&state)?;
    let source = blocking(move || crate::sync::folder(&archive, id))
        .await?
        .source;
    let start = source.clone();
    let picked = picker(window, title, move |dialog| {
        dialog.set_directory(start).pick_folder()
    })
    .await?;
    match picked {
        Some(picked) => blocking(move || crate::sync::excluded_folder(&source, &picked))
            .await
            .map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
pub fn sync_stop(state: tauri::State<'_, LiveState>, preview: u64) {
    state.sync.stop(preview);
}

#[tauri::command]
pub async fn sync_status(
    state: tauri::State<'_, LiveState>,
) -> Result<crate::sync::Status, UserError> {
    let archive = sync_archive(&state)?;
    let mut status = state.sync.status(archive.vault);
    // Reads the settings, off the UI thread.
    status.waiting = blocking(move || Ok(crate::sync::waiting(&archive))).await?;
    Ok(status)
}

#[tauri::command]
pub fn sync_page(
    state: tauri::State<'_, LiveState>,
    skipped: bool,
    offset: usize,
    limit: usize,
) -> Result<Vec<crate::sync::Row>, UserError> {
    Ok(state
        .sync
        .page(sync_archive(&state)?.vault, skipped, offset, limit))
}

/// The small picture of a file in the preview, made from the file itself: a
/// JPEG, or nothing.
#[tauri::command]
pub async fn sync_picture(
    state: tauri::State<'_, LiveState>,
    preview: u64,
    path: String,
) -> Result<tauri::ipc::Response, UserError> {
    let vault = sync_archive(&state)?.vault;
    let source = state.sync.source(vault, preview, &path);
    let pictures = state.core.local_pictures.clone();
    let picture = match (source, pictures) {
        (Some(source), Some(pictures)) => pictures.picture(source).await,
        _ => None,
    };
    Ok(tauri::ipc::Response::new(picture.unwrap_or_default()))
}

/// The small picture of the file of a change left out, as listed last: made
/// from the file on this PC, a JPEG, or nothing.
#[tauri::command]
pub async fn left_out_picture(
    state: tauri::State<'_, LiveState>,
    operation: gramvault_domain::OperationId,
) -> Result<tauri::ipc::Response, UserError> {
    let source = state.core.left_out_files.get(operation);
    let pictures = state.core.local_pictures.clone();
    let picture = match (source, pictures) {
        (Some(source), Some(pictures)) => pictures.picture(source).await,
        _ => None,
    };
    Ok(tauri::ipc::Response::new(picture.unwrap_or_default()))
}

#[tauri::command]
pub fn sync_dismiss(state: tauri::State<'_, LiveState>, preview: u64) {
    state.sync.dismiss(preview);
}

/// "Open the folder on this PC".
#[tauri::command]
pub async fn sync_open(
    state: tauri::State<'_, LiveState>,
    id: uuid::Uuid,
) -> Result<(), UserError> {
    let archive = sync_archive(&state)?;
    blocking(move || {
        let folder = crate::sync::folder(&archive, id)?;
        if !folder.source.is_dir() {
            return Err(UserError::new(Code::SyncFolderAway));
        }
        gramvault_platform::open::open_folder(&folder.source).map_err(|error| {
            UserError::new(Code::OpenFailed)
                .with("file", folder.source.display().to_string())
                .detail(error)
        })
    })
    .await
}
