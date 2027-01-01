//! Telegram session inside the desktop process (#23). The TDLib driver runs
//! on its own thread with a single-threaded runtime: the session and the open
//! vault are owned by one ordered loop, and the UI only talks to it through
//! the bounded command bus. No Tauri types here; `ipc` adapts the output.
use crate::bridge::{CommandBus, CommandId, Submit};
use gramvault_app::driver::{self, Command, DriverSink, Exit, QuietSink, Snapshot};
use gramvault_app::live_session::LiveSession;
use gramvault_app::proxy::{self, Proxy, ProxyKind, ProxyLine, SavedProxy};
use gramvault_app::user_error::{Code, UserError};
use gramvault_platform::credentials::{self, Credentials, PROTECTED_FILE};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Commands waiting behind the one being executed; more answers `Busy`.
const QUEUE: usize = 8;
/// Plain development file looked up in the data folder when no credential
/// path is set. Releases save the credentials entered at first launch in
/// `credentials::PROTECTED_FILE` instead.
pub const API_FILE: &str = "telegram-api.env";

/// Where the API credentials come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiSource {
    /// A plain dotenv file for development (`GRAMVAULT_ENV_FILE` or `API_FILE`).
    Development(PathBuf),
    /// Entered by the user and protected with DPAPI.
    Saved(PathBuf),
}

impl ApiSource {
    fn read(&self) -> Result<Credentials, UserError> {
        match self {
            Self::Development(path) => credentials::read_file(path)
                .map_err(|error| UserError::new(Code::DevCredentials).detail(error)),
            Self::Saved(path) => credentials::read_protected(path).map_err(|error| match error {
                credentials::CredentialError::Keyring => {
                    UserError::new(Code::KeyringUnavailable).detail(error)
                }
                _ => UserError::new(Code::CredentialsUnreadable)
                    .detail("saved credentials cannot be decrypted by this user"),
            }),
        }
    }
}

/// What the setup and Settings show about the credentials. The hash never
/// leaves the core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiInfo {
    /// `development`, `saved` or `none`.
    pub source: &'static str,
    pub api_id: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveConfig {
    pub dll: PathBuf,
    /// None: the user has not entered credentials yet.
    pub api: Option<ApiSource>,
    pub data_root: PathBuf,
    pub profile_id: Uuid,
    /// No session folder existed: the first start asks for the phone number.
    pub new_profile: bool,
}

fn absolute_file(path: PathBuf, missing: UserError) -> Result<PathBuf, UserError> {
    if path.is_absolute() && path.is_file() {
        Ok(path)
    } else {
        Err(missing)
    }
}

/// TDLib's file name on this system.
#[cfg(windows)]
pub const TDJSON: &str = "tdjson.dll";
#[cfg(not(windows))]
pub const TDJSON: &str = "libtdjson.so";

/// Where TDLib is when no variable names it: beside the executable (the MSI
/// and development builds), or on Linux in the package's own library folder,
/// `/usr/lib/gramvault` for `/usr/bin/gramvault`.
fn default_tdjson(exe_dir: &Path) -> PathBuf {
    let beside = exe_dir.join(TDJSON);
    if cfg!(windows) || beside.is_file() {
        return beside;
    }
    exe_dir
        .parent()
        .map(|prefix| prefix.join("lib").join("gramvault").join(TDJSON))
        .filter(|packaged| packaged.is_file())
        .unwrap_or(beside)
}

/// Finds TDLib, the API credentials and the session profile. Explicit
/// variables win; otherwise the DLL sits next to the executable, the
/// credentials in the data folder and the profile is the only one there.
pub fn resolve(
    var: impl Fn(&str) -> Option<OsString>,
    exe_dir: &Path,
    data_root: &Path,
) -> Result<LiveConfig, UserError> {
    if !data_root.is_absolute() {
        return Err(UserError::new(Code::DataFolderUnavailable)
            .detail("the data folder is not an absolute path"));
    }
    let dll = absolute_file(
        var("GRAMVAULT_TDJSON")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_tdjson(exe_dir)),
        UserError::new(Code::InstallBroken).detail(format!(
            "{TDJSON} not found beside the executable, in the package library folder or at GRAMVAULT_TDJSON"
        )),
    )?;
    let api = match var("GRAMVAULT_ENV_FILE") {
        Some(path) => Some(ApiSource::Development(absolute_file(
            PathBuf::from(path),
            UserError::new(Code::DevCredentials).detail("GRAMVAULT_ENV_FILE is not a file"),
        )?)),
        None if data_root.join(API_FILE).is_file() => {
            Some(ApiSource::Development(data_root.join(API_FILE)))
        }
        None if data_root.join(PROTECTED_FILE).is_file() => {
            Some(ApiSource::Saved(data_root.join(PROTECTED_FILE)))
        }
        None => None,
    };
    let (profile_id, new_profile) = match var("GRAMVAULT_PROFILE_ID") {
        Some(value) => {
            let id = value
                .to_str()
                .and_then(|text| Uuid::parse_str(text.trim()).ok())
                .filter(|id| !id.is_nil())
                .ok_or_else(|| {
                    UserError::new(Code::SessionsAmbiguous)
                        .detail("GRAMVAULT_PROFILE_ID is not a valid identifier")
                })?;
            (
                id,
                !data_root.join("sessions").join(id.to_string()).is_dir(),
            )
        }
        None => {
            let mut found = existing_profiles(&data_root.join("sessions"))?;
            match found.len() {
                0 => (Uuid::new_v4(), true),
                1 => (found.remove(0), false),
                _ => {
                    return Err(UserError::new(Code::SessionsAmbiguous)
                        .detail("several saved sessions: choose one with GRAMVAULT_PROFILE_ID"));
                }
            }
        }
    };
    Ok(LiveConfig {
        dll,
        api,
        data_root: data_root.to_owned(),
        profile_id,
        new_profile,
    })
}

fn existing_profiles(sessions: &Path) -> Result<Vec<Uuid>, UserError> {
    let entries = match std::fs::read_dir(sessions) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(UserError::new(Code::LocalFiles).detail(error)),
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let id = entry
            .file_name()
            .to_str()
            .and_then(|name| Uuid::parse_str(name).ok())
            .filter(|id| !id.is_nil());
        if let Some(id) = id
            && entry.path().is_dir()
        {
            found.push(id);
        }
    }
    found.sort();
    Ok(found)
}

/// One finished command, as shown by the UI. Results never hold secrets.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    pub id: CommandId,
    pub command: &'static str,
    pub ok: bool,
    pub result: Value,
    pub error: Option<UserError>,
}

/// Output of the session thread, adapted to Tauri events by `ipc`.
pub trait Emit: Send + Sync + 'static {
    fn state(&self, status: &LiveStatus);
    fn finished(&self, finished: &Finished);
    /// The open catalog changed: explorer views must reload.
    fn invalidated(&self);
}

/// Unacknowledged results retained for the UI, oldest evicted on overflow.
const INBOX: usize = 64;

/// The UI acknowledges finished commands by completion order on its next poll.
#[derive(Clone, Default)]
pub struct Inbox(Arc<Mutex<InboxState>>);

#[derive(Default)]
struct InboxState {
    finished: std::collections::VecDeque<SequencedFinished>,
    finished_through: u64,
    acknowledged: u64,
    catalog_generation: u64,
    drops: std::collections::VecDeque<Dropped>,
    hover: Option<(f64, f64)>,
}

/// Files dropped on the window by the system shell, with the drop point in
/// physical pixels; the UI maps the point to the folder under it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dropped {
    pub paths: Vec<String>,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SequencedFinished {
    pub sequence: u64,
    #[serde(flatten)]
    pub finished: Finished,
}

/// What one poll hands to the UI.
#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxView {
    pub finished: Vec<SequencedFinished>,
    pub finished_through: u64,
    pub finished_gap: bool,
    pub catalog_generation: u64,
    pub drops: Vec<Dropped>,
    /// Files are being dragged over the window at this point.
    pub hover: Option<(f64, f64)>,
}

impl Inbox {
    /// Acknowledge only what the receiver already applied, and return newer
    /// completions without removing them. Shell drops keep their own queue.
    pub fn poll(&self, after: Option<u64>) -> InboxView {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let after = after
            .filter(|value| *value <= state.finished_through)
            .unwrap_or(state.acknowledged);
        state.acknowledged = state.acknowledged.max(after);
        while state
            .finished
            .front()
            .is_some_and(|entry| entry.sequence <= after)
        {
            state.finished.pop_front();
        }
        let available_after = state
            .finished
            .front()
            .map_or(state.finished_through, |first| first.sequence - 1);
        InboxView {
            finished: state.finished.iter().cloned().collect(),
            finished_through: state.finished_through,
            finished_gap: after < available_after,
            catalog_generation: state.catalog_generation,
            drops: state.drops.drain(..).collect(),
            hover: state.hover,
        }
    }

    /// Records a drop from the shell; only the latest few are kept.
    pub fn dropped(&self, paths: Vec<String>, x: f64, y: f64) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.hover = None;
        if paths.is_empty() {
            return;
        }
        if state.drops.len() == 8 {
            state.drops.pop_front();
        }
        state.drops.push_back(Dropped { paths, x, y });
    }

    pub fn hovering(&self, point: Option<(f64, f64)>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).hover = point;
    }
}

impl Emit for Inbox {
    fn state(&self, _status: &LiveStatus) {}

    fn finished(&self, finished: &Finished) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.finished.len() == INBOX {
            state.finished.pop_front();
        }
        state.finished_through += 1;
        let sequence = state.finished_through;
        state.finished.push_back(SequencedFinished {
            sequence,
            finished: finished.clone(),
        });
    }

    fn invalidated(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.catalog_generation += 1;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStatus {
    pub running: bool,
    pub snapshot: Option<Snapshot>,
    /// Why the session cannot start or why it stopped.
    pub problem: Option<UserError>,
    /// The session was signed in and ended by itself, as when it is ended
    /// from the phone: the window begins another.
    pub ended: bool,
    /// No usable API credentials: the setup asks for them before starting.
    pub needs_credentials: bool,
    pub new_profile: bool,
    /// Bytes moving to or from Telegram right now, updated by the session
    /// itself so it advances while a long command runs.
    pub transfer: Option<gramvault_app::transfer_progress::TransferProgress>,
    /// Phase and progress of a catalog rebuild from the channel (UI-03),
    /// updated by the session while the command runs.
    pub rebuild: Option<gramvault_app::rebuild_progress::RebuildProgress>,
}

struct Running {
    bus: CommandBus<Command>,
    thread: JoinHandle<()>,
    replies: Arc<CommandReplies>,
}

pub(crate) type CommandResult = Result<Value, UserError>;
type CommandReply = oneshot::Receiver<CommandResult>;

#[derive(Default)]
struct CommandReplies(Mutex<HashMap<CommandId, oneshot::Sender<CommandResult>>>);

impl CommandReplies {
    fn submit(
        &self,
        bus: &CommandBus<Command>,
        command: Command,
    ) -> Result<CommandReply, UserError> {
        // Hold the lock through submission so even an immediate completion
        // cannot arrive before the reply has a receiver.
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match bus.submit(command) {
            Submit::Accepted(id) => {
                let (send, receive) = oneshot::channel();
                pending.insert(id, send);
                Ok(receive)
            }
            Submit::Busy => Err(UserError::new(Code::BusyRetry)),
            Submit::Closed => Err(UserError::new(Code::SessionClosed)),
        }
    }

    fn take(&self, id: CommandId) -> Option<oneshot::Sender<CommandResult>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&id)
    }

    fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// The saved proxy as Settings shows it, without its secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
pub struct ProxyInfo {
    pub enabled: bool,
    pub kind: &'static str,
    pub server: String,
    pub port: u16,
}

impl From<&SavedProxy> for ProxyInfo {
    fn from(saved: &SavedProxy) -> Self {
        Self {
            enabled: saved.enabled,
            kind: match saved.proxy.kind {
                ProxyKind::Mtproto { .. } => "mtproto",
                ProxyKind::Socks5 { .. } => "socks5",
                ProxyKind::Http { .. } => "http",
            },
            server: saved.proxy.server.clone(),
            port: saved.proxy.port,
        }
    }
}

pub struct LiveCore {
    data_root: Option<PathBuf>,
    exe_dir: Option<PathBuf>,
    running: Mutex<Option<Running>>,
    /// One start at a time, held while the keyring may wait for the user.
    /// Never `running` for that long: `stop` and every command need it.
    starting: Mutex<()>,
    /// Counts the calls to `stop`, so a start that was waiting gives up.
    stops: AtomicU64,
    status: Arc<Mutex<LiveStatus>>,
    /// File content asked from File Explorer (#52), served by the session.
    pub mirror: gramvault_app::mirror::Hydrations,
    /// The file open in the player of the window (#117).
    pub player: gramvault_app::stream::Player,
    /// Small pictures of the files in the grid (#121).
    pub pictures: gramvault_app::previews::Pictures,
    /// Those of the files in the Saved Messages, by message.
    pub saved_pictures: gramvault_app::previews::Pictures<i64>,
    /// The photos of the chats, by chat.
    pub chat_photos: gramvault_app::previews::Pictures<i64>,
    /// The files on this PC of the changes left out (STORAGE-03).
    pub left_out_files: gramvault_app::previews::LeftOutFiles,
    /// How this system makes them.
    make_picture: Option<gramvault_app::previews::Make>,
    /// Those of the files a sync is about to upload.
    pub local_pictures: Option<gramvault_app::previews::LocalPictures>,
    /// Whether uploads carry one: the setting of the window.
    pub previews: Arc<std::sync::atomic::AtomicBool>,
    /// Told when a realignment starts and ends (STORAGE-03).
    rebuilding: Option<RebuildingHook>,
    proxy: ProxyLine,
}

/// Told the vault whose catalog a realignment rebuilds, then None.
pub type RebuildingHook = Arc<dyn Fn(Option<Uuid>) + Send + Sync>;

/// Holds no command sender: dropping the bus in `stop` must end the queue.
struct ThreadSink<E> {
    emit: Arc<E>,
    status: Arc<Mutex<LiveStatus>>,
    mirror: gramvault_app::mirror::Hydrations,
    player: gramvault_app::stream::Player,
    pictures: gramvault_app::previews::Pictures,
    saved_pictures: gramvault_app::previews::Pictures<i64>,
    chat_photos: gramvault_app::previews::Pictures<i64>,
    left_out_files: gramvault_app::previews::LeftOutFiles,
    replies: Arc<CommandReplies>,
    rebuilding: Option<RebuildingHook>,
}

impl<E> Drop for ThreadSink<E> {
    fn drop(&mut self) {
        self.replies.clear();
    }
}

impl<E: Emit> ThreadSink<E> {
    fn update(&self, change: impl FnOnce(&mut LiveStatus)) {
        let snapshot = {
            let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
            change(&mut status);
            status.clone()
        };
        self.emit.state(&snapshot);
    }
}

impl<E: Emit> DriverSink<CommandId> for ThreadSink<E> {
    fn state(&mut self, snapshot: &Snapshot) {
        let snapshot = snapshot.clone();
        self.update(|status| status.snapshot = Some(snapshot));
    }

    fn finished(&mut self, id: CommandId, label: &'static str, outcome: Result<Value, UserError>) {
        if let Some(reply) = self.replies.take(id) {
            let _ = reply.send(outcome);
            return;
        }
        let finished = match outcome {
            Ok(result) => Finished {
                id,
                command: label,
                ok: true,
                result,
                error: None,
            },
            Err(reason) => Finished {
                id,
                command: label,
                ok: false,
                result: Value::Null,
                error: Some(reason),
            },
        };
        self.emit.finished(&finished);
    }

    fn catalog_changed(&mut self) {
        self.emit.invalidated();
    }

    /// Driver-initiated work has no command: it is reported with ID 0.
    fn background(&mut self, label: &'static str, outcome: Result<Value, UserError>) {
        self.finished(CommandId(0), label, outcome);
    }

    fn mirror(&self) -> Option<gramvault_app::mirror::Hydrations> {
        Some(self.mirror.clone())
    }

    fn player(&self) -> Option<gramvault_app::stream::Player> {
        Some(self.player.clone())
    }

    fn pictures(&self) -> Option<gramvault_app::previews::Pictures> {
        Some(self.pictures.clone())
    }

    fn saved_pictures(&self) -> Option<gramvault_app::previews::Pictures<i64>> {
        Some(self.saved_pictures.clone())
    }

    fn chat_photos(&self) -> Option<gramvault_app::previews::Pictures<i64>> {
        Some(self.chat_photos.clone())
    }

    fn left_out_files(&self) -> Option<gramvault_app::previews::LeftOutFiles> {
        Some(self.left_out_files.clone())
    }

    fn rebuilding(&mut self, vault: Option<Uuid>) {
        if let Some(hook) = &self.rebuilding {
            hook(vault);
        }
    }
}

/// Runs until the session is over. True when it was signed in and ended by
/// itself, and not because this app closed it.
async fn session(
    config: LiveConfig,
    mut credentials: Credentials,
    mut commands: tokio::sync::mpsc::Receiver<(CommandId, Command)>,
    sink: &mut dyn DriverSink<CommandId>,
    status: Arc<Mutex<LiveStatus>>,
    pictures: gramvault_app::previews::PictureMaker,
    line: ProxyLine,
) -> Result<bool, UserError> {
    // Once, but for a QR code given up for a phone number (#144) and for what
    // is left of a session ended elsewhere, which TDLib deletes at the start.
    let mut ended = 0;
    loop {
        let mut live = LiveSession::open(
            config.dll.clone(),
            &config.data_root,
            config.profile_id,
            credentials,
            QuietSink,
        )
        .await
        .map_err(|error| UserError::from(error).or(Code::TelegramStartFailed))?;
        if let Err(problem) = line.open(&live, &config.data_root).await {
            let _ = live.close().await;
            return Err(problem);
        }
        live.set_picture_maker(pictures.clone());
        let moving = status.clone();
        live.set_progress_hook(Some(Box::new(move |progress| {
            moving.lock().unwrap_or_else(|e| e.into_inner()).transfer = progress;
        })));
        let rebuilding = status.clone();
        live.set_rebuild_hook(Some(std::sync::Arc::new(move |progress| {
            rebuilding.lock().unwrap_or_else(|e| e.into_inner()).rebuild = progress;
        })));
        let exit = driver::run(&mut live, &config.data_root, &mut commands, sink).await;
        let closed = match exit {
            Ok(Exit::Logout) => live.logout().await,
            Ok(Exit::Close) => live.close().await,
            Ok(Exit::SignInAgain) => match live.forget_sign_in().await {
                Ok(same) => {
                    credentials = same;
                    continue;
                }
                Err(error) => Err(error),
            },
            Ok(Exit::Closed) => {
                let signed_in = live.was_signed_in();
                let over = live.ended(Duration::from_secs(10)).await;
                // The window begins another one: how this ended changes nothing.
                if signed_in {
                    return Ok(true);
                }
                ended += 1;
                match over {
                    Ok(same) if ended < 3 => {
                        credentials = same;
                        continue;
                    }
                    Ok(_) => return Err(UserError::new(Code::SessionClosed)),
                    Err(error) => Err(error),
                }
            }
            Err(error) => {
                let _ = live.close().await;
                return Err(UserError::from(error).or(Code::SessionStopped));
            }
        };
        return closed
            .map(|()| false)
            .map_err(|error| UserError::from(error).or(Code::CloseUnconfirmed));
    }
}

impl LiveCore {
    pub fn new(data_root: Option<PathBuf>, exe_dir: Option<PathBuf>) -> Self {
        Self {
            data_root,
            exe_dir,
            running: Mutex::new(None),
            starting: Mutex::new(()),
            stops: AtomicU64::new(0),
            status: Arc::new(Mutex::new(LiveStatus::default())),
            mirror: gramvault_app::mirror::Hydrations::default(),
            player: gramvault_app::stream::Player::default(),
            pictures: gramvault_app::previews::Pictures::default(),
            saved_pictures: gramvault_app::previews::Pictures::default(),
            chat_photos: gramvault_app::previews::Pictures::default(),
            left_out_files: gramvault_app::previews::LeftOutFiles::default(),
            make_picture: None,
            local_pictures: None,
            previews: Arc::default(),
            rebuilding: None,
            proxy: ProxyLine::default(),
        }
    }

    /// Whom to tell when a realignment starts and ends (STORAGE-03).
    #[cfg_attr(
        not(all(any(windows, target_os = "linux"), feature = "desktop-ui")),
        allow(dead_code)
    )]
    pub fn on_rebuilding(mut self, hook: RebuildingHook) -> Self {
        self.rebuilding = Some(hook);
        self
    }

    /// How to make the small pictures of uploaded photos and films (#121).
    #[cfg_attr(
        not(all(any(windows, target_os = "linux"), feature = "desktop-ui")),
        allow(dead_code)
    )]
    pub fn make_pictures(mut self, make: gramvault_app::previews::Make) -> Self {
        self.local_pictures = Some(gramvault_app::previews::LocalPictures::new(make.clone()));
        self.make_picture = Some(make);
        self
    }

    pub fn status(&self) -> LiveStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn config(&self) -> Result<LiveConfig, UserError> {
        let data_root = self.data_root()?;
        let exe_dir = self.exe_dir.as_deref().ok_or_else(|| {
            UserError::new(Code::InstallBroken).detail("the executable folder is unknown")
        })?;
        resolve(|name| std::env::var_os(name), exe_dir, data_root)
    }

    /// Starts the session thread unless it already runs. A configuration
    /// problem is reported in the status and nothing is started.
    pub fn start<E: Emit>(&self, emit: E) -> LiveStatus {
        self.start_with(emit, ApiSource::read)
    }

    /// `read` may wait for the user to unlock the keyring, for as long as
    /// they like: a `stop` meanwhile returns at once and nothing starts.
    fn start_with<E: Emit>(
        &self,
        emit: E,
        read: impl FnOnce(&ApiSource) -> Result<Credentials, UserError>,
    ) -> LiveStatus {
        let _starting = self.starting.lock().unwrap_or_else(|e| e.into_inner());
        let stops = self.stops.load(Ordering::SeqCst);
        if self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|current| !current.thread.is_finished())
        {
            return self.status();
        }
        let emit = Arc::new(emit);
        let refuse = |status: LiveStatus| {
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status.clone();
            emit.state(&status);
            status
        };
        let config = match self.config() {
            Ok(config) => config,
            Err(problem) => {
                return refuse(LiveStatus {
                    problem: Some(problem),
                    ..LiveStatus::default()
                });
            }
        };
        let credentials = config.api.as_ref().map(read);
        // Held from here on, so a `stop` comes either before this look or
        // after the session is there to be stopped.
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if self.stops.load(Ordering::SeqCst) != stops {
            return self.status();
        }
        let credentials = match credentials {
            Some(Ok(credentials)) => credentials,
            Some(Err(problem)) => {
                // Saved credentials nobody can read are entered again; a
                // development file is fixed where it is.
                let saved = matches!(config.api, Some(ApiSource::Saved(_)));
                return refuse(LiveStatus {
                    problem: Some(problem),
                    needs_credentials: saved,
                    ..LiveStatus::default()
                });
            }
            None => {
                return refuse(LiveStatus {
                    needs_credentials: true,
                    ..LiveStatus::default()
                });
            }
        };
        let (bus, queue) = CommandBus::new(QUEUE);
        let receiver = queue.into_receiver();
        let starting = LiveStatus {
            running: true,
            snapshot: None,
            problem: None,
            ended: false,
            needs_credentials: false,
            new_profile: config.new_profile,
            transfer: None,
            rebuild: None,
        };
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = starting.clone();
        emit.state(&starting);
        let progress = self.status.clone();
        let line = self.proxy.clone();
        let maker = self
            .make_picture
            .clone()
            .map_or_else(Default::default, |make| {
                gramvault_app::previews::PictureMaker::new(make, self.previews.clone())
            });
        let replies = Arc::new(CommandReplies::default());
        let mut sink = ThreadSink {
            emit,
            status: self.status.clone(),
            mirror: self.mirror.clone(),
            player: self.player.clone(),
            pictures: self.pictures.clone(),
            saved_pictures: self.saved_pictures.clone(),
            chat_photos: self.chat_photos.clone(),
            left_out_files: self.left_out_files.clone(),
            replies: replies.clone(),
            rebuilding: self.rebuilding.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("gramvault-telegram".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| UserError::new(Code::Unexpected).detail(error))
                    .and_then(|runtime| {
                        let ended = runtime.block_on(session(
                            config,
                            credentials,
                            receiver,
                            &mut sink,
                            progress,
                            maker,
                            line.clone(),
                        ));
                        line.close();
                        // A look at a network folder that does not answer
                        // must not keep the app from closing.
                        runtime.shutdown_timeout(Duration::from_secs(5));
                        ended
                    });
                sink.update(|status| {
                    status.transfer = None;
                    status.rebuild = None;
                    status.running = false;
                    status.snapshot = Some(Snapshot::closed());
                    status.ended = matches!(result, Ok(true));
                    status.problem = result.err();
                });
            });
        match thread {
            Ok(thread) => {
                *running = Some(Running {
                    bus,
                    thread,
                    replies,
                })
            }
            Err(_) => {
                let status = LiveStatus {
                    problem: Some(
                        UserError::new(Code::Unexpected).detail("the session thread did not start"),
                    ),
                    ..LiveStatus::default()
                };
                *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status.clone();
                return status;
            }
        }
        self.status()
    }

    /// Never waits: a full queue answers `Busy` at once.
    pub fn submit(&self, command: Command) -> Result<Submit, UserError> {
        command.validate()?;
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let Some(current) = running.as_ref() else {
            return Ok(Submit::Closed);
        };
        Ok(current.bus.submit(command))
    }

    /// Returns only after the driver has committed or rejected the batch.
    pub async fn queue_download_batch(&self, command: Command) -> CommandResult {
        if !matches!(
            command,
            Command::QueueDownloads { .. } | Command::DownloadVersion { .. }
        ) {
            return Err(UserError::new(Code::Unexpected));
        }
        self.request(command).await
    }

    /// Sends a command of the desktop process and waits for its own answer,
    /// which never reaches the window's status.
    pub async fn request(&self, command: Command) -> CommandResult {
        command.validate()?;
        let reply = {
            let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            let current = running
                .as_ref()
                .ok_or_else(|| UserError::new(Code::SessionClosed))?;
            current.replies.submit(&current.bus, command)?
        };
        reply
            .await
            .map_err(|_| UserError::new(Code::SessionStopped))?
    }

    /// Where the credentials come from and the api_id, for setup and Settings.
    pub fn api_info(&self) -> ApiInfo {
        let api = self.config().ok().and_then(|config| config.api);
        let source = match api {
            Some(ApiSource::Development(_)) => "development",
            Some(ApiSource::Saved(_)) => "saved",
            None => "none",
        };
        ApiInfo {
            source,
            api_id: api
                .and_then(|api| api.read().ok())
                .map(|credentials| credentials.api_id()),
        }
    }

    /// Saves the credentials typed in the setup, protected with DPAPI. A
    /// session not yet signed in is stopped so the next start uses them; a
    /// signed-in one must log out first.
    pub fn save_credentials(&self, api_id: &str, api_hash: &str) -> Result<(), UserError> {
        let credentials = Credentials::new(api_id, api_hash).map_err(|error| {
            UserError::new(match error {
                credentials::CredentialError::MissingOrInvalidId => Code::ApiIdInvalid,
                _ => Code::ApiHashInvalid,
            })
        })?;
        let data_root = self.data_root()?;
        if let Ok(LiveConfig {
            api: Some(ApiSource::Development(_)),
            ..
        }) = self.config()
        {
            return Err(UserError::new(Code::DevCredentialsInUse));
        }
        let status = self.status();
        if status.running
            && status
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.state == "Ready")
        {
            return Err(UserError::new(Code::LogoutFirst));
        }
        if !self.stop(Duration::from_secs(15)) {
            return Err(UserError::new(Code::TelegramNotClosed));
        }
        credentials::store_protected(&data_root.join(PROTECTED_FILE), &credentials).map_err(
            |error| {
                let code = match error {
                    credentials::CredentialError::Keyring => Code::KeyringUnavailable,
                    _ => Code::CredentialsNotSaved,
                };
                UserError::new(code).detail(error)
            },
        )?;
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = LiveStatus::default();
        Ok(())
    }

    /// The saved proxy, with what it needs to connect: only for the form
    /// that changes it.
    #[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
    pub fn saved_proxy(&self) -> Result<Option<SavedProxy>, UserError> {
        proxy::read(self.data_root()?)
    }

    /// Whether `proxy` reaches Telegram.
    #[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
    pub async fn test_proxy(&self, proxy: &Proxy) -> Result<(), UserError> {
        self.proxy.test(proxy).await
    }

    #[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
    pub async fn enable_proxy(&self, enabled: bool) -> Result<(), UserError> {
        self.proxy.enable(self.data_root()?, enabled).await
    }

    /// Saves the proxy, or takes it away, and has the session use it at once.
    #[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
    pub async fn set_proxy(&self, saved: Option<SavedProxy>) -> Result<(), UserError> {
        self.proxy.set(self.data_root()?, saved.as_ref()).await
    }

    /// The data folder and the signed-in account, for the File Explorer
    /// folders (#52); None until signed in.
    #[cfg_attr(not(all(windows, feature = "desktop-ui")), allow(dead_code))]
    pub fn mirror_target(&self) -> Option<(PathBuf, i64)> {
        let account = self
            .status()
            .snapshot
            .and_then(|snapshot| snapshot.account_id)?;
        Some((self.data_root.clone()?, account))
    }

    /// The archive open in the window, when it can be written: the only one
    /// File Explorer may change (#52).
    #[cfg_attr(not(all(windows, feature = "desktop-ui")), allow(dead_code))]
    pub fn writable_vault(&self) -> Option<gramvault_domain::VaultId> {
        let snapshot = self.status().snapshot?;
        if !(snapshot.vault_open && snapshot.write_authorized) {
            return None;
        }
        gramvault_domain::VaultId::from_uuid(snapshot.selection?.vault_id).ok()
    }

    /// The data folder, account and archive a sync belongs to (#96): the
    /// open one, when it can be written.
    #[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
    pub fn sync_archive(&self) -> Option<crate::sync::Archive> {
        let (data_root, account) = self.mirror_target()?;
        Some(crate::sync::Archive {
            data_root,
            account,
            vault: self.writable_vault()?,
        })
    }

    /// True when the session runs no command.
    #[cfg_attr(not(all(windows, feature = "desktop-ui")), allow(dead_code))]
    pub fn idle(&self) -> bool {
        self.status()
            .snapshot
            .is_none_or(|snapshot| snapshot.busy.is_none())
    }

    fn data_root(&self) -> Result<&Path, UserError> {
        self.data_root.as_deref().ok_or_else(|| {
            UserError::new(Code::DataFolderUnavailable).detail("the data folder is unknown")
        })
    }

    /// Closes the queue so the driver closes the vault and TDLib (keeping the
    /// session), then waits up to `deadline`. A command still running at the
    /// deadline is left to the durable state: the next start reconciles it.
    pub fn stop(&self, deadline: Duration) -> bool {
        let stopped = {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            self.stops.fetch_add(1, Ordering::SeqCst);
            running.take()
        };
        let Some(Running { bus, thread, .. }) = stopped else {
            return true;
        };
        drop(bus);
        let start = Instant::now();
        while !thread.is_finished() {
            if start.elapsed() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        thread.join().is_ok()
    }
}

#[cfg(test)]
mod tests;
