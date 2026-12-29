//! "Sync now" in the desktop process (#96): the check of a folder runs on its
//! own thread, and applying it sends the driver one block at a time, so it
//! goes on while the window shows something else. No Tauri types here.
use crate::live::CommandResult;
use gramvault_app::{
    driver::Command,
    sync::{
        Block, BlockResult, Change, Content, Entry, Exclusions, Failed, FolderError, LastRun, Left,
        Memory, Paused, Plan, Run, ScanError, SyncConfig, SyncFolder, build, pause_needed,
        without_failed,
    },
    user_error::{Code, UserError},
};
use gramvault_catalog::queries::sync::SyncView;
use gramvault_domain::{LogicalName, NodeId, NodeKind, OperationId, Revision, VaultId, VersionId};
use gramvault_platform::paths::AppPaths;
use gramvault_protocol::scalars::Timestamp;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

/// Held while the settings are read, changed and written back.
static SETTINGS: Mutex<()> = Mutex::new(());

fn settings() -> MutexGuard<'static, ()> {
    SETTINGS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Between two automatic syncs of an open archive, and before the first.
const EVERY: Duration = Duration::from_secs(15 * 60);
const AFTER_OPENING: Duration = Duration::from_secs(20);
/// Failed files named in the list of folders.
const SHOWN_FAILED: usize = 200;

/// When the automatic sync of the open archive is due.
#[derive(Debug, Default)]
pub struct Schedule(Option<(VaultId, Instant)>);

impl Schedule {
    /// True once, when due: shortly after `vault` opens, then every so often.
    /// `now_please` makes it due at once.
    pub fn due(&mut self, vault: Option<VaultId>, now: Instant, now_please: bool) -> bool {
        let Some(vault) = vault else {
            self.0 = None;
            return false;
        };
        let at = match self.0 {
            Some((open, at)) if open == vault => at,
            _ => now + AFTER_OPENING,
        };
        let due = now_please || now >= at;
        self.0 = Some((vault, if due { now + EVERY } else { at }));
        due
    }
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
    pub automatic: bool,
    pub paused: Option<Paused>,
    /// Why the last automatic sync did not happen.
    pub error: Option<String>,
    pub exclude: Exclusions,
    /// Files whose upload failed, tried again once they change: the first
    /// ones, and how many in all.
    pub failed: Vec<String>,
    pub failed_count: u64,
}

/// For display only: a list without them is better than none.
fn failures(beside: &Path, id: Uuid) -> BTreeMap<String, Failed> {
    SyncConfig::load_memory(beside, id).map_or_else(|_| BTreeMap::new(), |memory| memory.failed)
}

/// The folder of each file and folder of the archive.
fn parents(view: &SyncView) -> HashMap<NodeId, NodeId> {
    view.tree
        .iter()
        .filter_map(|entry| Some((entry.node.id, entry.node.parent_id?)))
        .chain(view.pending.iter().filter_map(|claim| {
            let (node, _) = claim.created?;
            Some((node, claim.place.as_ref()?.0))
        }))
        .collect()
}

/// Whether `node` is `above`, or is somewhere below it.
fn below(parents: &HashMap<NodeId, NodeId>, mut node: NodeId, above: NodeId) -> bool {
    for _ in 0..=parents.len() {
        if node == above {
            return true;
        }
        match parents.get(&node) {
            Some(parent) => node = *parent,
            None => return false,
        }
    }
    false
}

/// Whether two synced folders would write below the same archive folder.
/// Synced by themselves, they would replace each other's files for ever.
fn shares_target(view: &SyncView, folders: &[SyncFolder], id: Uuid) -> bool {
    let parents = parents(view);
    let Some(own) = folders.iter().find(|folder| folder.id == id) else {
        return false;
    };
    folders.iter().any(|other| {
        other.id != id
            && (below(&parents, own.target, other.target)
                || below(&parents, other.target, own.target))
    })
}

pub fn folders(archive: &Archive, view: &SyncView) -> Result<Vec<FolderView>, UserError> {
    let beside = archive.folder()?;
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
            automatic: folder.automatic,
            paused: folder.paused,
            error: folder.error.clone(),
            exclude: folder.exclude.clone(),
            failed_count: failures(&beside, folder.id).len() as u64,
            failed: failures(&beside, folder.id)
                .into_keys()
                .take(SHOWN_FAILED)
                .collect(),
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
        ..Block::default()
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
        automatic: false,
        paused: None,
        error: None,
        exclude: Exclusions::default(),
    });
    // First: without it the folder could undo a restore.
    SyncConfig::inherit_holds(&archive.folder()?, id)
        .map_err(|error| UserError::new(Code::LocalFiles).detail(error))?;
    archive.save(&config)?;
    Ok(id)
}

pub fn remove(archive: &Archive, id: Uuid) -> Result<(), UserError> {
    let _settings = settings();
    let mut config = archive.config()?;
    config.folders.retain(|folder| folder.id != id);
    archive.save(&config)
}

fn change(
    archive: &Archive,
    id: Uuid,
    edit: impl FnOnce(&mut SyncFolder),
) -> Result<(), UserError> {
    let _settings = settings();
    let mut config = archive.config()?;
    if let Some(folder) = config.folders.iter_mut().find(|folder| folder.id == id) {
        edit(folder);
        archive.save(&config)?;
    }
    Ok(())
}

/// Turning it off also forgets a pause.
pub fn set_automatic(
    archive: &Archive,
    view: &SyncView,
    id: Uuid,
    on: bool,
) -> Result<(), UserError> {
    if on && shares_target(view, &archive.config()?.folders, id) {
        return Err(UserError::new(Code::SyncTargetShared));
    }
    change(archive, id, |folder| {
        folder.automatic = on;
        folder.paused = None;
        folder.error = None;
    })
}

/// What to leave out of a folder. A pause was about what was in it before:
/// the next check asks again if it has to.
pub fn set_excluded(
    archive: &Archive,
    id: Uuid,
    folders: &[String],
    extensions: &[String],
) -> Result<(Exclusions, bool), UserError> {
    let exclude = Exclusions::new(folders, extensions)
        .map_err(|_| UserError::new(Code::SyncExcludeInvalid))?;
    if folder(archive, id)?.exclude == exclude {
        return Ok((exclude, false));
    }
    change(archive, id, |folder| {
        folder.exclude = exclude.clone();
        folder.paused = None;
    })?;
    Ok((exclude, true))
}

/// Uploads that failed and are now left out are no longer waited for. Apart
/// from the saving, which must be followed at once by stopping what runs; and
/// not an error, the settings being saved already.
pub fn forget_excluded(archive: &Archive, id: Uuid, exclude: &Exclusions) {
    let _ = update_memory(archive, id, |memory| {
        memory
            .failed
            .retain(|relative, _| !exclude.covers(relative));
    });
}

/// Whether the folder still leaves out what a check was made with.
fn still_excludes(archive: &Archive, id: Uuid, used: &Exclusions) -> bool {
    folder(archive, id).is_ok_and(|folder| folder.exclude == *used)
}

/// The exclusion a picked folder stands for: its path below the synced folder.
pub fn excluded_folder(source: &Path, picked: &Path) -> Result<String, UserError> {
    let real = |path: &Path| {
        path.canonicalize()
            .map_err(|error| UserError::new(Code::SourceMissing).detail(error))
    };
    let (source, picked) = (real(source)?, real(picked)?);
    let outside = || UserError::new(Code::SyncExcludeOutside);
    let names = picked
        .strip_prefix(&source)
        .map_err(|_| outside())?
        .iter()
        .map(|name| name.to_str())
        .collect::<Option<Vec<_>>>()
        .filter(|names| !names.is_empty())
        .ok_or_else(outside)?;
    Ok(names.join("/"))
}

pub fn set_error(archive: &Archive, id: Uuid, error: Option<Code>) -> Result<(), UserError> {
    change(archive, id, |folder| {
        folder.error = error.map(|code| code.as_str().to_owned());
    })
}

/// The folders to sync by themselves now.
pub fn automatic(archive: &Archive) -> Result<Vec<Uuid>, UserError> {
    Ok(archive
        .config()?
        .folders
        .iter()
        .filter(|folder| folder.automatic && folder.paused.is_none())
        .map(|folder| folder.id)
        .collect())
}

/// How many automatic folders wait for the user.
pub fn waiting(archive: &Archive) -> u64 {
    archive.config().map_or(0, |config| {
        config
            .folders
            .iter()
            .filter(|folder| folder.automatic && folder.paused.is_some())
            .count() as u64
    })
}

/// Whether an automatic sync of this folder is still wanted.
pub fn eligible(archive: &Archive, id: Uuid) -> bool {
    automatic(archive).is_ok_and(|folders| folders.contains(&id))
}

/// Applies to an automatic check what nobody looks at: a folder with most
/// files modified waits for the user, and what failed before is left out.
/// False when there is nothing to upload now.
pub fn unattended(
    archive: &Archive,
    view: &SyncView,
    id: Uuid,
    plan: &mut Plan,
) -> Result<bool, UserError> {
    // Another folder may have been added with the same place since it was
    // turned on.
    if shares_target(view, &archive.config()?.folders, id) {
        return Err(UserError::new(Code::SyncTargetShared));
    }
    // Checked with other exclusions: nothing of it counts any more.
    if !still_excludes(archive, id, &plan.exclusions) {
        return Ok(false);
    }
    let lost = SyncConfig::load_memory(&archive.folder()?, id)
        .map_err(|error| UserError::new(Code::LocalFiles).detail(error))?
        .lost
        .is_some();
    if let Some(paused) = pause_needed(plan, lost) {
        change(archive, id, |folder| {
            if folder.exclude == plan.exclusions {
                folder.paused = Some(paused);
            }
        })?;
        return Ok(false);
    }
    let source = folder(archive, id)?.source;
    update_memory(archive, id, |memory| {
        without_failed(plan, &mut memory.failed, &source);
    })?;
    Ok(!plan.items.is_empty() || !plan.folders.is_empty())
}

/// Reads, changes and writes what is remembered of a folder.
fn update_memory(
    archive: &Archive,
    id: Uuid,
    edit: impl FnOnce(&mut Memory),
) -> Result<(), UserError> {
    let _settings = settings();
    edit_memory(archive, id, edit)
}

/// The same, with the settings already held.
fn edit_memory(
    archive: &Archive,
    id: Uuid,
    edit: impl FnOnce(&mut Memory),
) -> Result<(), UserError> {
    let beside = archive.folder()?;
    let mut memory = SyncConfig::load_memory(&beside, id)
        .map_err(|error| UserError::new(Code::LocalFiles).detail(error))?;
    edit(&mut memory);
    SyncConfig::save_memory(&beside, id, memory)
        .map_err(|error| UserError::new(Code::LocalFiles).detail(error))
}

/// Before an earlier version of `node` is restored as the version `added`
/// (#115): the synced folders will not upload the content it has now over it.
/// All of them are told, as the file may be moved below another, and so are
/// those added later (the nil folder). An error means the restore must not
/// start.
pub fn hold_restored(
    archive: &Archive,
    view: &SyncView,
    node: NodeId,
    seen: Revision,
    added: VersionId,
) -> Result<(), UserError> {
    let entry = view
        .tree
        .iter()
        .find(|entry| entry.node.id == node)
        .ok_or_else(|| UserError::new(Code::EditMissing))?;
    let (Some(current), Some(size), Some(sha256)) = (entry.version_id, entry.size, entry.sha256)
    else {
        return Err(UserError::new(Code::EditMissing));
    };
    // The content to hold is the one of the revision the user chose from.
    if entry.node.revision != seen {
        return Err(UserError::new(Code::VersionChanged));
    }
    let entries: HashMap<NodeId, _> = view
        .tree
        .iter()
        .map(|entry| (entry.node.id, entry))
        .collect();
    let path = gramvault_app::sync::path_in(view, &entries, node);
    let _settings = settings();
    let folders = archive.config()?.folders;
    for id in folders.iter().map(|folder| folder.id).chain([Uuid::nil()]) {
        edit_memory(archive, id, |memory| {
            memory.hold(node, added, current, (size, sha256), path.clone());
        })?;
    }
    Ok(())
}

/// What a run settled: failed uploads are remembered, with the file as it was
/// when taken, and confirmed ones forgotten.
pub fn note(
    archive: &Archive,
    id: Uuid,
    left: &[Left],
    confirmed: &[String],
) -> Result<(), UserError> {
    update_memory(archive, id, |memory| {
        // A run stopped by new exclusions must not bring a failure back.
        let exclude = folder(archive, id)
            .map(|folder| folder.exclude)
            .unwrap_or_default();
        for relative in confirmed {
            memory.failed.remove(relative);
        }
        for left in left.iter().filter(|left| left.reason == "failed") {
            if exclude.covers(&left.relative) {
                continue;
            }
            if let Some(attempted) = left.attempted {
                memory.failed.insert(left.relative.clone(), attempted);
            }
        }
    })
}

/// After a run that ended. The pause is over only if all the user confirmed
/// was gone through: "Stop" leaves it. `reviewed`: the user saw the changes and
/// confirmed them, which also makes up for lost holds.
pub fn remember(archive: &Archive, id: Uuid, run: &Run, reviewed: bool) -> Result<(), UserError> {
    note(archive, id, &run.left, &run.confirmed)?;
    if run.stopped() {
        return Ok(());
    }
    if reviewed && run.shows_lost.is_some() {
        update_memory(archive, id, |memory| {
            // Not a later loss: its preview was not seen.
            memory.lost = memory.lost.filter(|lost| run.shows_lost != Some(*lost));
        })?;
    }
    change(archive, id, |folder| folder.paused = None)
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
    let look = || {
        std::fs::symlink_metadata(&folder.source)
            .map_err(|error| UserError::new(Code::SyncFolderAway).detail(error))
    };
    if !look()?.is_dir() {
        return Err(UserError::new(Code::SyncFolderLink));
    }
    let beside = archive.folder()?;
    let cache = SyncConfig::load_cache(&beside, id);
    let memory = SyncConfig::load_memory(&beside, id)
        .map_err(|error| UserError::new(Code::LocalFiles).detail(error))?;
    let (mut plan, cache) = build(
        &folder.source,
        folder.target,
        view,
        &cache,
        &memory.seen,
        &memory.holds,
        &folder.exclude,
        cancel,
        &mut |count| seen.store(count, Ordering::Relaxed),
    )
    .map_err(|error| look().err().unwrap_or_else(|| scan_error(error)))?;
    // Gone meanwhile, what was found tells nothing of the files.
    look()?;
    // Losing this only means a rename is uploaded as a new file, and that a
    // file held after a restore is let go at a later check.
    let mut lost = None;
    let _ = update_memory(archive, id, |memory| {
        // The loss as it is written down now.
        lost = memory.lost;
        // Under the settings lock: a check made with other exclusions would
        // forget what it did not look at.
        if still_excludes(archive, id, &plan.exclusions) {
            memory.seen.clone_from(&plan.seen);
            memory
                .holds
                .retain(|hold| !plan.released.contains(&hold.version));
        }
    });
    plan.lost = lost;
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
        folder.error = None;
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
        // What is not queued yet stays for the next sync.
        if result.away {
            return Err(UserError::new(Code::SyncFolderAway));
        }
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
        bytes: u64,
        uploaded_bytes: u64,
        current: Option<String>,
        pending_bytes: u64,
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
    /// Started by itself: the window shows no preview of it.
    automatic: bool,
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
    pub excluded: u64,
    /// Left as they are after an earlier version was restored.
    pub held: u64,
    pub bytes: u64,
    pub skipped: u64,
    pub uploaded: u64,
    pub files: u64,
    /// Folders the preview creates.
    pub folders: u64,
    /// The upload was stopped before the end.
    pub stopped: bool,
    pub renamed: u64,
    pub moved: u64,
    pub automatic: bool,
    /// Bytes of the files confirmed, and the file being sent.
    pub uploaded_bytes: u64,
    pub current: Option<String>,
    /// Bytes of the uploads on their way.
    pub pending_bytes: u64,
    /// Automatic folders waiting for the user.
    pub waiting: u64,
    /// Grows each time a check or an upload ends: the list is to be read again.
    pub results: u64,
    pub error: Option<UserError>,
}

#[derive(Debug, Serialize)]
pub struct Row {
    pub path: String,
    /// `new`, `trashed` or `modified` for a change; why, for a file left out.
    pub kind: String,
    pub size: Option<u64>,
}

/// The one sync of this window: the job, the last preview number, the flag
/// asking the automatic sync to run now and the number of results.
#[derive(Clone, Default)]
pub struct Jobs(
    Arc<Mutex<Option<Job>>>,
    Arc<AtomicU64>,
    Arc<AtomicBool>,
    Arc<AtomicU64>,
);

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, Option<Job>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn wake(&self) {
        self.2.store(true, Ordering::Relaxed);
    }

    pub fn woken(&self) -> bool {
        self.2.swap(false, Ordering::Relaxed)
    }

    /// Something a list of folders shows has changed.
    pub fn changed(&self) {
        self.3.fetch_add(1, Ordering::Relaxed);
    }

    /// Starts an automatic check, unless a sync works or a preview waits, of
    /// any archive.
    pub fn begin_automatic(
        &self,
        vault: VaultId,
        folder: Uuid,
    ) -> Option<(u64, Arc<AtomicBool>, Arc<AtomicU64>)> {
        let mut job = self.lock();
        if job
            .as_ref()
            .is_some_and(|job| !matches!(job.phase, Phase::Done { .. } | Phase::Failed(_)))
        {
            return None;
        }
        Some(self.start(&mut job, vault, folder, true))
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
        Ok(self.start(&mut job, vault, folder, false))
    }

    fn start(
        &self,
        job: &mut Option<Job>,
        vault: VaultId,
        folder: Uuid,
        automatic: bool,
    ) -> (u64, Arc<AtomicBool>, Arc<AtomicU64>) {
        let (stop, seen) = (Arc::default(), Arc::default());
        let preview = self.1.fetch_add(1, Ordering::Relaxed) + 1;
        *job = Some(Job {
            preview,
            folder,
            vault,
            automatic,
            phase: Phase::Scanning,
            stop: Arc::clone(&stop),
            seen: Arc::clone(&seen),
            skipped: Vec::new(),
        });
        (preview, stop, seen)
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
        // Stopped, turned off or removed since it was checked.
        if job.stop.load(Ordering::Relaxed) {
            return Err(refused());
        }
        let run = Run::new(plan);
        job.skipped = plan
            .skipped
            .iter()
            .map(|item| Left {
                relative: item.relative.clone(),
                reason: item.reason.code().to_owned(),
                attempted: None,
            })
            .collect();
        job.phase = Phase::Applying {
            uploaded: 0,
            files: run.files,
            bytes: run.bytes,
            uploaded_bytes: 0,
            current: None,
            pending_bytes: 0,
        };
        Ok((job.folder, run, Arc::clone(&job.stop)))
    }

    /// The job `preview`, if it is still the one of the window.
    fn of(job: &mut Option<Job>, preview: u64) -> Option<&mut Job> {
        job.as_mut().filter(|job| job.preview == preview)
    }

    pub fn progress(&self, preview: u64, run: &Run) {
        if let Some(job) = Self::of(&mut self.lock(), preview) {
            job.phase = Phase::Applying {
                uploaded: run.uploaded,
                files: run.files,
                bytes: run.bytes,
                uploaded_bytes: run.uploaded_bytes,
                current: run.current().map(str::to_owned),
                pending_bytes: run.pending_bytes(),
            };
        }
    }

    /// Returns how many files were left out in all.
    pub fn ended(&self, preview: u64, result: Result<Run, UserError>) -> u64 {
        self.changed();
        let mut current = self.lock();
        let Some(job) = Self::of(&mut current, preview) else {
            return 0;
        };
        match result {
            Ok(run) => {
                let mut left = std::mem::take(&mut job.skipped);
                let stopped = run.stopped();
                left.extend(run.left);
                let count = left.len() as u64;
                job.phase = Phase::Done {
                    uploaded: run.uploaded,
                    left,
                    stopped,
                };
                count
            }
            Err(error) => {
                job.phase = Phase::Failed(error);
                0
            }
        }
    }

    pub fn stopped(&self, preview: u64) -> bool {
        Self::of(&mut self.lock(), preview).is_some_and(|job| job.stop.load(Ordering::Relaxed))
    }

    /// "Stop" on the sync shown: interrupts the check, or queues nothing more.
    pub fn stop(&self, preview: u64) {
        let mut job = self.lock();
        if let Some(current) = Self::of(&mut job, preview) {
            current.stop.store(true, Ordering::Relaxed);
            if matches!(current.phase, Phase::Ready(_)) {
                *job = None;
            }
        }
    }

    /// Stops the sync of a folder that was removed, or, with
    /// `automatic_only`, that was turned off.
    pub fn cancel(&self, folder: Uuid, automatic_only: bool) {
        let mut job = self.lock();
        if let Some(current) = job.as_ref()
            && current.folder == folder
            && (current.automatic || !automatic_only)
        {
            current.stop.store(true, Ordering::Relaxed);
            if matches!(current.phase, Phase::Ready(_)) {
                *job = None;
            }
        }
    }

    /// Forgets a preview or a result, if it is still the one shown.
    pub fn dismiss(&self, preview: u64) {
        let mut job = self.lock();
        if Self::of(&mut job, preview)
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
            results: self.3.load(Ordering::Relaxed),
            ..Status::default()
        };
        let Some(job) = job.as_ref().filter(|job| job.vault == vault) else {
            return status;
        };
        status.folder = Some(job.folder);
        status.preview = job.preview;
        status.seen = job.seen.load(Ordering::Relaxed);
        status.automatic = job.automatic;
        match &job.phase {
            Phase::Scanning => status.phase = "scanning",
            Phase::Ready(plan) => {
                status.phase = "ready";
                status.modified = plan
                    .items
                    .iter()
                    .filter(|item| matches!(item.change, Change::Modified { .. }))
                    .count() as u64;
                status.renamed = plan
                    .items
                    .iter()
                    .filter(|item| matches!(item.change, Change::Renamed { .. }))
                    .count() as u64;
                status.moved = plan
                    .items
                    .iter()
                    .filter(|item| matches!(item.change, Change::Moved { .. }))
                    .count() as u64;
                status.new =
                    plan.items.len() as u64 - status.modified - status.renamed - status.moved;
                status.unchanged = plan.unchanged;
                status.queued = plan.queued;
                status.ignored = plan.ignored;
                status.excluded = plan.excluded;
                status.held = plan.held.len() as u64;
                status.bytes = plan.bytes;
                status.skipped = plan.skipped.len() as u64;
                status.files = plan.items.len() as u64;
                status.folders = plan.folders.len() as u64;
            }
            Phase::Applying {
                uploaded,
                files,
                bytes,
                uploaded_bytes,
                current,
                pending_bytes,
            } => {
                status.pending_bytes = *pending_bytes;
                status.phase = "applying";
                status.uploaded = *uploaded;
                status.files = *files;
                status.bytes = *bytes;
                status.uploaded_bytes = *uploaded_bytes;
                status.current.clone_from(current);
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

    /// Where on this PC the file `relative` of the preview shown is; None for
    /// any other path, or once the preview is closed.
    pub fn source(&self, vault: VaultId, preview: u64, relative: &str) -> Option<PathBuf> {
        let job = self.lock();
        let job = job.as_ref()?;
        let Phase::Ready(plan) = &job.phase else {
            return None;
        };
        (job.vault == vault && job.preview == preview)
            .then(|| plan.items.iter().find(|item| item.relative == relative))
            .flatten()
            .map(|item| item.source.clone())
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
                        Change::Renamed { .. } => "renamed",
                        Change::Moved { .. } => "moved",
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
