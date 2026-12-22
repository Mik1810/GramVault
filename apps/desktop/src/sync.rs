//! "Sync now" in the desktop process (#96): the check of a folder runs on its
//! own thread, and applying it sends the driver one block at a time, so it
//! goes on while the window shows something else. No Tauri types here.
use crate::live::CommandResult;
use gramvault_app::{
    driver::Command,
    sync::{
        Block, BlockResult, Change, Content, Entry, FolderError, LastRun, Left, Plan, Run,
        ScanError, SyncConfig, SyncFolder, build,
    },
    user_error::{Code, UserError},
};
use gramvault_catalog::queries::sync::SyncView;
use gramvault_domain::{LogicalName, NodeId, NodeKind, OperationId, VaultId};
use gramvault_platform::paths::AppPaths;
use gramvault_protocol::scalars::Timestamp;
use serde::Serialize;
use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};
use uuid::Uuid;

/// Held while the settings are read, changed and written back.
static SETTINGS: Mutex<()> = Mutex::new(());

fn settings() -> MutexGuard<'static, ()> {
    SETTINGS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The wait before asking again how a sync is doing.
pub const POLL: Duration = Duration::from_millis(1500);

/// The open archive a sync belongs to.
#[derive(Debug, Clone)]
pub struct Archive {
    pub data_root: PathBuf,
    pub account: i64,
    pub vault: VaultId,
}

impl Archive {
    /// Its folder on this PC, where the synced folders are saved.
    pub fn folder(&self) -> Result<PathBuf, UserError> {
        AppPaths::for_vault(&self.data_root, self.account, self.vault.as_uuid())
            .map(|paths| paths.vault_root)
            .map_err(|error| UserError::new(Code::DataFolderUnavailable).detail(error))
    }

    fn config(&self) -> Result<SyncConfig, UserError> {
        SyncConfig::load(&self.folder()?)
            .map_err(|error| UserError::new(Code::LocalFiles).detail(error))
    }

    fn save(&self, config: &SyncConfig) -> Result<(), UserError> {
        config
            .save(&self.folder()?)
            .map_err(|error| UserError::new(Code::LocalFiles).detail(error))
    }
}

fn folder_error(error: FolderError) -> UserError {
    let code = match error {
        FolderError::Unreadable => Code::SourceUnreadable,
        FolderError::Link => Code::SyncFolderLink,
        FolderError::Reserved => Code::SyncFolderReserved,
        FolderError::Overlaps => Code::SyncFolderOverlaps,
    };
    UserError::new(code).detail(error)
}

fn scan_error(error: ScanError) -> UserError {
    let code = match error {
        ScanError::Cancelled => Code::InvalidRequest,
        ScanError::SourceUnreadable => Code::SourceUnreadable,
        ScanError::TargetMissing => Code::EditMissing,
        ScanError::TargetBusy => Code::BusyRetry,
    };
    UserError::new(code).detail(error)
}

/// The folders of GramVault on this PC, never synced.
pub fn reserved(data_root: &Path) -> Vec<PathBuf> {
    let mut reserved = vec![data_root.to_owned()];
    // The archives as folders in File Explorer (#52).
    if cfg!(windows)
        && let Some(home) = std::env::var_os("USERPROFILE")
    {
        reserved.push(PathBuf::from(home).join("GramVault"));
    }
    reserved
}

/// The names from the root down to `node`; None when it is not there.
fn archive_path(view: &SyncView, node: NodeId) -> Option<Vec<String>> {
    let entries: HashMap<NodeId, _> = view.tree.iter().map(|e| (e.node.id, &e.node)).collect();
    let mut names = Vec::new();
    let mut current = node;
    while current != view.root {
        let (parent, name) = match entries.get(&current) {
            Some(node) => (node.parent_id?, node.name.clone()?),
            None => {
                let claim = view
                    .pending
                    .iter()
                    .find(|claim| claim.created == Some((current, true)))?;
                claim.place.clone()?
            }
        };
        if names.len() > view.tree.len() + view.pending.len() {
            return None;
        }
        names.push(name.as_str().to_owned());
        current = parent;
    }
    names.reverse();
    Some(names)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderView {
    pub id: Uuid,
    pub source: String,
    /// The names of the archive folder; None when it is no longer there.
    pub target: Option<Vec<String>>,
    pub finished_at: Option<String>,
    pub uploaded: u64,
    pub skipped: u64,
}

pub fn folders(archive: &Archive, view: &SyncView) -> Result<Vec<FolderView>, UserError> {
    Ok(archive
        .config()?
        .folders
        .into_iter()
        .map(|folder| FolderView {
            id: folder.id,
            source: folder.source.to_string_lossy().into_owned(),
            target: archive_path(view, folder.target),
            finished_at: folder.last_run.as_ref().map(|run| run.finished_at.clone()),
            uploaded: folder.last_run.as_ref().map_or(0, |run| run.uploaded),
            skipped: folder.last_run.as_ref().map_or(0, |run| run.skipped),
        })
        .collect())
}

/// The folder of the archive at the top with the name of `source`, if there.
pub fn namesake(view: &SyncView, name: &LogicalName) -> Option<NodeId> {
    let there = view.tree.iter().find(|entry| {
        entry.node.kind == NodeKind::Directory
            && entry.node.parent_id == Some(view.root)
            && entry.node.name.as_ref().map(LogicalName::key) == Some(name.key())
    });
    if let Some(entry) = there {
        return Some(entry.node.id);
    }
    view.pending.iter().find_map(|claim| {
        let (parent, taken) = claim.place.as_ref()?;
        match claim.created {
            Some((node, true)) if *parent == view.root && taken.key() == name.key() => Some(node),
            _ => None,
        }
    })
}

/// The block that makes the folder `name` at the top of the archive `vault`,
/// and the node it will have. Refused if another archive is open by then.
pub fn new_folder(vault: Uuid, root: NodeId, name: &LogicalName) -> (Command, NodeId) {
    let node = NodeId::new_random();
    let block = Block {
        entries: vec![Entry {
            operation: OperationId::new_random(),
            depends_on: None,
            parent: root,
            node,
            name: name.as_str().to_owned(),
            chain: Vec::new(),
            content: Content::Folder,
        }],
        watch: Vec::new(),
    };
    (
        Command::SyncStep {
            vault_id: vault,
            block,
        },
        node,
    )
}

/// The folder to store for `source`, checked against the others.
pub fn check(archive: &Archive, source: &Path) -> Result<PathBuf, UserError> {
    let config = archive.config()?;
    gramvault_app::sync::check_source(source, &reserved(&archive.data_root), &config.folders)
        .map_err(folder_error)
}

/// The name the archive folder of `source` gets by default.
pub fn default_name(source: &Path) -> Result<LogicalName, UserError> {
    source
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| LogicalName::new(name).ok())
        .ok_or_else(|| UserError::new(Code::NameInvalid))
}

pub fn add(archive: &Archive, source: PathBuf, target: NodeId) -> Result<Uuid, UserError> {
    let _settings = settings();
    let mut config = archive.config()?;
    // Checked again: another folder may have been added meanwhile.
    gramvault_app::sync::check_source(&source, &reserved(&archive.data_root), &config.folders)
        .map_err(folder_error)?;
    let id = Uuid::new_v4();
    config.folders.push(SyncFolder {
        id,
        source,
        target,
        last_run: None,
    });
    archive.save(&config)?;
    Ok(id)
}

pub fn remove(archive: &Archive, id: Uuid) -> Result<(), UserError> {
    let _settings = settings();
    let mut config = archive.config()?;
    config.folders.retain(|folder| folder.id != id);
    archive.save(&config)
}

pub fn folder(archive: &Archive, id: Uuid) -> Result<SyncFolder, UserError> {
    archive
        .config()?
        .folders
        .into_iter()
        .find(|folder| folder.id == id)
        .ok_or_else(|| UserError::new(Code::EditMissing))
}

/// Compares a synced folder with the archive. Blocks while it reads files.
pub fn scan(
    archive: &Archive,
    view: &SyncView,
    id: Uuid,
    cancel: &AtomicBool,
    seen: &AtomicU64,
) -> Result<Plan, UserError> {
    let folder = folder(archive, id)?;
    // It may have become a link, or moved, since it was added.
    let metadata = std::fs::symlink_metadata(&folder.source)
        .map_err(|error| UserError::new(Code::SourceMissing).detail(error))?;
    if !metadata.is_dir() {
        return Err(UserError::new(Code::SyncFolderLink));
    }
    let beside = archive.folder()?;
    let cache = SyncConfig::load_cache(&beside, id);
    let (plan, cache) = build(
        &folder.source,
        folder.target,
        view,
        &cache,
        cancel,
        &mut |count| seen.store(count, Ordering::Relaxed),
    )
    .map_err(scan_error)?;
    // Losing the cache only means reading the files again.
    let _ = SyncConfig::save_cache(&beside, id, cache);
    Ok(plan)
}

/// Records how a finished sync went.
pub fn finished(archive: &Archive, id: Uuid, uploaded: u64, skipped: u64) -> Result<(), UserError> {
    let _settings = settings();
    let mut config = archive.config()?;
    if let Some(folder) = config.folders.iter_mut().find(|folder| folder.id == id) {
        folder.last_run = Timestamp::from_system_time(SystemTime::now()).map(|at| LastRun {
            finished_at: at.as_str().to_owned(),
            uploaded,
            skipped,
        });
        archive.save(&config)?;
    }
    Ok(())
}

/// Applies a confirmed plan through `send`, one block at a time, until
/// everything queued has ended. `report` sees the run after each answer.
pub async fn drive<Send, Reply>(
    mut run: Run,
    vault: Uuid,
    stop: &AtomicBool,
    send: Send,
    mut report: impl FnMut(&Run),
    pause: Duration,
) -> Result<Run, UserError>
where
    Send: Fn(Command) -> Reply,
    Reply: Future<Output = CommandResult>,
{
    let busy = |error: &UserError| error.code == Code::BusyRetry;
    let mut stopped = false;
    loop {
        if !stopped && stop.load(Ordering::Relaxed) {
            let operations = run.stop();
            if !operations.is_empty() {
                let command = Command::SyncStop {
                    vault_id: vault,
                    operations,
                };
                match send(command).await {
                    Err(error) if busy(&error) => {
                        tokio::time::sleep(pause).await;
                        continue;
                    }
                    other => other?,
                };
            }
            stopped = true;
        }
        let Some(block) = run.next_block() else {
            return Ok(run);
        };
        let queuing = !block.entries.is_empty();
        // A block sent again queues nothing twice. "Stop" ends the retries:
        // what the block may have queued is cancelled above.
        let answer = loop {
            let command = Command::SyncStep {
                vault_id: vault,
                block: block.clone(),
            };
            match send(command).await {
                Err(error) if busy(&error) => tokio::time::sleep(pause).await,
                other => break Some(other?),
            }
            if !stopped && stop.load(Ordering::Relaxed) {
                break None;
            }
        };
        let Some(answer) = answer else {
            continue;
        };
        let result: BlockResult = serde_json::from_value(answer)
            .map_err(|error| UserError::new(Code::Unexpected).detail(error))?;
        let progressed = !result.handled.is_empty() || !result.finished.is_empty();
        run.record(&result);
        report(&run);
        if !queuing || !progressed {
            tokio::time::sleep(pause).await;
        }
    }
}

enum Phase {
    Scanning,
    Ready(Box<Plan>),
    Applying {
        uploaded: u64,
        files: u64,
    },
    Done {
        uploaded: u64,
        left: Vec<Left>,
        /// "Stop" left part of the preview undone.
        stopped: bool,
    },
    Failed(UserError),
}

struct Job {
    /// Which check this is: a late answer of another one is ignored, and only
    /// the preview shown can be confirmed.
    preview: u64,
    folder: Uuid,
    vault: VaultId,
    phase: Phase,
    /// Set to interrupt the check or the upload.
    stop: Arc<AtomicBool>,
    seen: Arc<AtomicU64>,
    /// Left out by the check, shown with what the upload leaves out.
    skipped: Vec<Left>,
}

#[derive(Debug, Default, Serialize)]
pub struct Status {
    pub folder: Option<Uuid>,
    /// To send back when confirming.
    pub preview: u64,
    /// `idle`, `scanning`, `ready`, `applying`, `done` or `failed`.
    pub phase: &'static str,
    pub seen: u64,
    pub new: u64,
    pub modified: u64,
    pub unchanged: u64,
    pub queued: u64,
    pub ignored: u64,
    pub bytes: u64,
    pub skipped: u64,
    pub uploaded: u64,
    pub files: u64,
    /// Folders the preview creates.
    pub folders: u64,
    /// The upload was stopped before the end.
    pub stopped: bool,
    pub error: Option<UserError>,
}

#[derive(Debug, Serialize)]
pub struct Row {
    pub path: String,
    /// `new`, `trashed` or `modified` for a change; why, for a file left out.
    pub kind: String,
    pub size: Option<u64>,
}

/// The one sync of this window.
#[derive(Clone, Default)]
pub struct Jobs(Arc<Mutex<Option<Job>>>, Arc<AtomicU64>);

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, Option<Job>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the check of a folder; refused while another sync works.
    pub fn begin(
        &self,
        vault: VaultId,
        folder: Uuid,
    ) -> Result<(u64, Arc<AtomicBool>, Arc<AtomicU64>), UserError> {
        let mut job = self.lock();
        if job
            .as_ref()
            .is_some_and(|job| matches!(job.phase, Phase::Scanning | Phase::Applying { .. }))
        {
            return Err(UserError::new(Code::BusyRetry).detail("a sync is running"));
        }
        let (stop, seen) = (Arc::default(), Arc::default());
        let preview = self.1.fetch_add(1, Ordering::Relaxed) + 1;
        *job = Some(Job {
            preview,
            folder,
            vault,
            phase: Phase::Scanning,
            stop: Arc::clone(&stop),
            seen: Arc::clone(&seen),
            skipped: Vec::new(),
        });
        Ok((preview, stop, seen))
    }

    pub fn scanned(&self, preview: u64, result: Result<Plan, UserError>) {
        let mut current = self.lock();
        let Some(job) = current
            .as_mut()
            .filter(|job| job.preview == preview && matches!(job.phase, Phase::Scanning))
        else {
            return;
        };
        // An interrupted check leaves nothing to show.
        if job.stop.load(Ordering::Relaxed) {
            *current = None;
            return;
        }
        job.phase = match result {
            Ok(plan) => Phase::Ready(Box::new(plan)),
            Err(error) => Phase::Failed(error),
        };
    }

    /// The catalog is being rebuilt: previews of the old one are dropped, an
    /// upload stops.
    pub fn invalidate(&self) {
        let mut job = self.lock();
        if let Some(current) = job.as_ref() {
            current.stop.store(true, Ordering::Relaxed);
            if !matches!(current.phase, Phase::Applying { .. }) {
                *job = None;
            }
        }
    }

    /// Takes the confirmed plan of `vault` to upload it.
    pub fn confirm(
        &self,
        vault: VaultId,
        preview: u64,
    ) -> Result<(Uuid, Run, Arc<AtomicBool>), UserError> {
        let mut job = self.lock();
        let refused = || UserError::new(Code::InvalidRequest).detail("no preview to confirm");
        let job = job
            .as_mut()
            .filter(|job| job.vault == vault && job.preview == preview)
            .ok_or_else(refused)?;
        let Phase::Ready(plan) = &job.phase else {
            return Err(refused());
        };
        let run = Run::new(plan);
        job.skipped = plan
            .skipped
            .iter()
            .map(|item| Left {
                relative: item.relative.clone(),
                reason: item.reason.code().to_owned(),
            })
            .collect();
        job.phase = Phase::Applying {
            uploaded: 0,
            files: run.files,
        };
        Ok((job.folder, run, Arc::clone(&job.stop)))
    }

    pub fn progress(&self, run: &Run) {
        if let Some(job) = self.lock().as_mut() {
            job.phase = Phase::Applying {
                uploaded: run.uploaded,
                files: run.files,
            };
        }
    }

    /// Returns how many files were left out in all.
    pub fn ended(&self, result: Result<Run, UserError>) -> u64 {
        let mut current = self.lock();
        let Some(job) = current.as_mut() else {
            return 0;
        };
        match result {
            Ok(run) => {
                let mut left = std::mem::take(&mut job.skipped);
                left.extend(run.left);
                let count = left.len() as u64;
                job.phase = Phase::Done {
                    uploaded: run.uploaded,
                    left,
                    stopped: job.stop.load(Ordering::Relaxed),
                };
                count
            }
            Err(error) => {
                job.phase = Phase::Failed(error);
                0
            }
        }
    }

    pub fn stopped(&self) -> bool {
        self.lock()
            .as_ref()
            .is_some_and(|job| job.stop.load(Ordering::Relaxed))
    }

    /// "Stop": interrupts the check, or queues nothing more.
    pub fn stop(&self) {
        if let Some(job) = self.lock().as_ref() {
            job.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Forgets a preview or a result.
    pub fn dismiss(&self) {
        let mut job = self.lock();
        if job
            .as_ref()
            .is_some_and(|job| !matches!(job.phase, Phase::Applying { .. }))
            && let Some(job) = job.take()
        {
            job.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn status(&self, vault: VaultId) -> Status {
        let mut job = self.lock();
        // A preview does not outlive a change of archive.
        if job
            .as_ref()
            .is_some_and(|job| job.vault != vault && !matches!(job.phase, Phase::Applying { .. }))
            && let Some(other) = job.take()
        {
            other.stop.store(true, Ordering::Relaxed);
        }
        let mut status = Status {
            phase: "idle",
            ..Status::default()
        };
        let Some(job) = job.as_ref().filter(|job| job.vault == vault) else {
            return status;
        };
        status.folder = Some(job.folder);
        status.preview = job.preview;
        status.seen = job.seen.load(Ordering::Relaxed);
        match &job.phase {
            Phase::Scanning => status.phase = "scanning",
            Phase::Ready(plan) => {
                status.phase = "ready";
                status.modified = plan
                    .items
                    .iter()
                    .filter(|item| matches!(item.change, Change::Modified { .. }))
                    .count() as u64;
                status.new = plan.items.len() as u64 - status.modified;
                status.unchanged = plan.unchanged;
                status.queued = plan.queued;
                status.ignored = plan.ignored;
                status.bytes = plan.bytes;
                status.skipped = plan.skipped.len() as u64;
                status.files = plan.items.len() as u64;
                status.folders = plan.folders.len() as u64;
            }
            Phase::Applying { uploaded, files } => {
                status.phase = "applying";
                status.uploaded = *uploaded;
                status.files = *files;
            }
            Phase::Done {
                uploaded,
                left,
                stopped,
            } => {
                status.phase = "done";
                status.stopped = *stopped;
                status.uploaded = *uploaded;
                status.skipped = left.len() as u64;
            }
            Phase::Failed(error) => {
                status.phase = "failed";
                status.error = Some(error.clone());
            }
        }
        status
    }

    /// Part of the changes of a preview, or of what was left out (`skipped`).
    pub fn page(&self, vault: VaultId, skipped: bool, offset: usize, limit: usize) -> Vec<Row> {
        let job = self.lock();
        let limit = limit.min(500);
        let Some(job) = job.as_ref().filter(|job| job.vault == vault) else {
            return Vec::new();
        };
        match &job.phase {
            Phase::Ready(plan) if skipped => plan
                .skipped
                .iter()
                .skip(offset)
                .take(limit)
                .map(|item| Row {
                    path: item.relative.clone(),
                    kind: item.reason.code().to_owned(),
                    size: None,
                })
                .collect(),
            Phase::Ready(plan) => plan
                .items
                .iter()
                .skip(offset)
                .take(limit)
                .map(|item| Row {
                    path: item.relative.clone(),
                    kind: match item.change {
                        Change::New { was_trashed: false } => "new",
                        Change::New { was_trashed: true } => "trashed",
                        Change::Modified { .. } => "modified",
                    }
                    .to_owned(),
                    size: Some(item.size),
                })
                .collect(),
            Phase::Done { left, .. } if skipped => left
                .iter()
                .skip(offset)
                .take(limit)
                .map(|item| Row {
                    path: item.relative.clone(),
                    kind: item.reason.clone(),
                    size: None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests;
