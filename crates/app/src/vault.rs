//! A vault opened on the real channel through an authenticated session.
//!
//! It binds the services already tested against the fake backend to
//! `TdDocuments`: folder import with the scheduler, export with hash
//! verification, checkpoint creation, a restore check in a scratch catalog
//! and reconciliation. It is used by the local CLI for real-channel tests.
//! Nothing here deletes remote messages.
use crate::{
    bootstrap::{BootstrapError, UnlockCredential},
    cache::{CacheError, DownloadArea},
    folders::{ExportChecks, ExportError, ExportRun, ImportError, ImportService},
    live_session::{LiveError, LiveSession},
    recovery::{
        ArchiveCheck, CheckScope, CheckStep, CheckpointJob, CheckpointOptions, CheckpointReport,
        CheckpointStep, Reconciler, RecoveryError, create_checkpoint, restore_with_progress,
    },
    remote::RemoteBackend,
    session::{Connection, SessionError},
    transfers::{
        Attempts, DownloadService, Folders, Limits, MissingEvents, RetryPolicy, Scheduler, Stager,
        StagingError, Step, SystemClock, TdDocuments, UploadService, disk::DiskWork, reach::Reach,
    },
};
use gramvault_catalog::{
    Catalog, CatalogError, CatalogHandle, CatalogOptions, VaultSeed, checkpoint::CheckpointRecord,
};
use gramvault_domain::VaultId;
use gramvault_platform::{
    lock::{LockError, WriterLock},
    paths::{AppPaths, PathError},
};
use gramvault_protocol::{
    crypto::ArchiveKey,
    limits::CheckpointBudget,
    scalars::{ChatId, RemoteLocator},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

mod copies;
pub(crate) use copies::CopyCheck;
mod edit;
pub use edit::Batch;
mod exports;
pub(crate) use exports::ExportJob;
mod imports;
pub(crate) use imports::ImportJob;
pub use imports::ReadingImport;
mod left_out;
mod notes;
mod queued_download;
mod saved;
mod scripted;
pub(crate) use queued_download::DownloadRunner;
pub(crate) use saved::SavedImport;
pub(crate) use saved::{Allowed, Source};
pub use saved::{AutoSaved, Origin, SavedChoice, SavedProgress};
pub use scripted::Uploaded;
mod transfer;
pub(crate) mod watched;
pub use transfer::MAX_DROPPED;

/// Staging budget for one vault: enough for the test folders, bounded.
/// Largest document Telegram accepts from a regular account.
pub const UPLOAD_LIMIT: u64 = 2000 * (1 << 20);
/// A larger file goes in parts of this size (#87): far enough below the
/// limit, and the part sizes Telegram shows stay round.
pub const PART_BYTES: u64 = 1900 * (1 << 20);
/// The largest file: 999 parts, `.001` to `.999` (about 1.85 TiB).
pub const MAX_FILE_BYTES: u64 = PART_BYTES * gramvault_protocol::limits::MAX_BLOB_PARTS as u64;

/// Staging holds staged copies until each upload is confirmed: room for two
/// files at the upload limit. Free disk space is checked separately.
const STAGING_BUDGET: u64 = 2 * UPLOAD_LIMIT;
/// A drain gives up after this long without progress (bytes moving,
/// operations ending or staging given back): a large file on a slow line may
/// take far longer in total and must not be cut off.
const DRAIN_LIMIT: Duration = Duration::from_secs(900);
/// After this long a step of the queue starts nothing more: the commands wait
/// for it to end.
const ROUND: Duration = Duration::from_millis(250);
/// Before the next step, when there was more to do.
const ROUND_PAUSE: Duration = Duration::from_millis(20);
/// How long one block of a sync may hold the driver (#96).
const SYNC_STEP: Duration = Duration::from_millis(500);
/// Upper bound for waiting for the connection and re-verifying authority.
pub(crate) const REAUTHORIZE_LIMIT: Duration = Duration::from_secs(120);

/// Whether a drain round moved forward: fewer operations pending, or staged
/// space given back. Each side is (pending, released).
fn drain_advanced(before: (u64, u64), after: (u64, u64)) -> bool {
    after.0 < before.0 || after.1 > before.1
}

#[cfg(test)]
mod drain_tests {
    use super::drain_advanced;

    #[test]
    fn only_ended_operations_and_freed_space_count_as_progress() {
        assert!(drain_advanced((3, 0), (2, 0)));
        assert!(drain_advanced((3, 0), (3, 1)));
        assert!(!drain_advanced((3, 1), (3, 1)));
        assert!(!drain_advanced((3, 1), (4, 1)));
    }
}

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("the file has changed in the archive: sync the folder again")]
    ArchiveFileChanged,
    #[error(transparent)]
    Bootstrap(#[from] BootstrapError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Live(#[from] LiveError),
    #[error(transparent)]
    Recovery(#[from] RecoveryError),
    #[error(transparent)]
    Import(#[from] ImportError),
    #[error(transparent)]
    Export(#[from] ExportError),
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Staging(#[from] StagingError),
    #[error(transparent)]
    Paths(#[from] PathError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Ops(#[from] crate::usecases::OpsError),
    #[error(transparent)]
    Download(#[from] crate::transfers::DownloadError),
    #[error(transparent)]
    Stream(#[from] crate::stream::StreamError),
    #[error("Telegram request failed: {0:?}")]
    Remote(crate::remote::RemoteError),
    #[error("local vault files are not usable")]
    Io,
    #[error("the archive key could not be saved in the system's protected storage")]
    KeyStorage,
    #[error("the complete archive history could not be verified")]
    RecoveryIncomplete,
    /// Whoever does not wait for the connection asks again later.
    #[error("there is no connection to Telegram")]
    NoConnection,
    /// STORAGE-03: realigning a copy that did not lose a fork.
    #[error("this copy of the archive is not behind the channel")]
    NotBehind,
    /// STORAGE-03: the queue changed after the window counted it.
    #[error("the operations waiting changed; check them and realign again")]
    QueueChanged,
    #[error("uploads are still pending after the drain limit; run the same command again")]
    Pending,
    #[error("no complete checkpoint is recorded for this vault")]
    NoCheckpoint,
    #[error("source file of the upload is gone")]
    SourceMissing,
    #[error("more than 1000 nodes selected")]
    TooMany,
}

/// The exact cause of a precondition failure, for the user.
pub(crate) fn precondition_cause(error: &gramvault_domain::DomainError) -> &'static str {
    use gramvault_domain::{DomainError, errors::ConflictReason};
    match error {
        DomainError::NameConflict { .. } => "name_taken",
        DomainError::MissingNode { .. } | DomainError::MissingParent { .. } => "missing",
        DomainError::ParentNotDirectory { .. } => "not_folder",
        DomainError::RevisionMismatch { .. } => "changed",
        DomainError::Cycle { .. } => "cycle",
        DomainError::TooDeep { .. } => "too_deep",
        DomainError::ReadOnly { .. } => "read_only",
        DomainError::Conflict {
            reason: ConflictReason::TrashedNode,
            ..
        } => "in_trash",
        DomainError::Conflict {
            reason: ConflictReason::NotTrashed,
            ..
        } => "not_in_trash",
        DomainError::Conflict {
            reason: ConflictReason::ActiveChildren,
            ..
        } => "has_children",
        DomainError::Conflict {
            reason: ConflictReason::ContentMissing,
            ..
        } => "content_missing",
        _ => "folder_changed",
    }
}

/// Whether `op` makes an earlier version current again (#115): a new version
/// with no data to send.
fn restores_version(op: &gramvault_catalog::outbox::OperationSnapshot) -> bool {
    !op.intention.data.requires_upload()
        && matches!(
            op.intention.command.action,
            gramvault_domain::commands::Action::AddFileVersion { .. }
        )
}

/// Outcome of one background step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepReport {
    /// Operations and interrupted jobs still to complete.
    pub pending: u64,
    /// Operations completed by this step.
    pub completed: u64,
    /// When the next step is worth running.
    pub wait: Duration,
}

#[cfg(test)]
thread_local! {
    /// The upload limit and the size of a part, for small files in parts.
    pub(crate) static PARTS: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

pub struct LiveVault {
    catalog: Catalog,
    paths: AppPaths,
    seed: VaultSeed,
    archive_key: Option<Arc<ArchiveKey>>,
    data_root: PathBuf,
    /// Times the write authority was revoked by an update and re-verified.
    reauthorized: Cell<u64>,
    /// Queue steps, downloads and opens return while TDLib still fetches
    /// (see `in_background`); recovery and export always wait.
    background: Cell<bool>,
    /// What goes on in background with the files downloaded and exported.
    disk: DiskWork<Step>,
    attempts: Attempts,
    rebuilt_in: Folders,
    export_checks: ExportChecks,
    /// The folders of exports to go on with, being looked at.
    export_loads: DiskWork<Option<ExportRun>>,
    /// The folders of downloads and exports that have not answered yet.
    folders: Arc<Reach>,
    /// Events being looked for on the channel, since when.
    missing_events: MissingEvents,
    /// The folders still being read: their jobs are not over.
    importing: std::cell::RefCell<std::collections::HashSet<gramvault_domain::JobId>>,
    /// What each upload still being read has queued: shown as one.
    being_read: std::cell::RefCell<imports::BeingRead>,
    /// Bootstrap message verified when the vault was opened: a later
    /// reauthorization checks only this message, not the whole history.
    bootstrap_message: Cell<Option<i64>>,
    /// The uploads of the import from the Saved Messages.
    saved: std::cell::RefCell<SavedQueue>,
}

#[derive(Default)]
struct SavedQueue {
    /// By the message each is a file of.
    operations: std::collections::HashMap<gramvault_domain::OperationId, Origin>,
    paused: bool,
}

/// Opens (or creates) a catalog in `catalog_dir` under the writer lock of
/// `lock_root`: the vault root for the live catalog, the scratch directory
/// for a restore check.
async fn open_catalog(
    live: &mut LiveSession,
    lock_root: PathBuf,
    catalog_dir: PathBuf,
    backups: PathBuf,
) -> Result<Catalog, VaultError> {
    let opened = tokio::task::spawn_blocking(move || -> Result<Catalog, VaultError> {
        std::fs::create_dir_all(&catalog_dir).map_err(|_| VaultError::Io)?;
        std::fs::create_dir_all(&backups).map_err(|_| VaultError::Io)?;
        let guard = WriterLock::acquire(&lock_root)?;
        Ok(Catalog::open_with_guard(
            CatalogOptions::new(catalog_dir.join("catalog.sqlite3"), backups),
            guard,
        )?)
    });
    live.wait_for_input(opened)
        .await?
        .map_err(|_| CatalogError::Worker)?
}

async fn open_live(live: &mut LiveSession, paths: &AppPaths) -> Result<Catalog, VaultError> {
    open_catalog(
        live,
        paths.vault_root.clone(),
        paths.catalog.clone(),
        paths.backups.clone(),
    )
    .await
}

async fn close_catalog(live: &mut LiveSession, catalog: Catalog) -> Result<(), VaultError> {
    let closed = tokio::task::spawn_blocking(move || catalog.close());
    Ok(live
        .wait_for_input(closed)
        .await?
        .map_err(|_| CatalogError::Worker)??)
}

fn work_dir(paths: &AppPaths, kind: &str) -> Result<PathBuf, VaultError> {
    let dir = paths
        .vault_root
        .join("work")
        .join(format!("{kind}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).map_err(|_| VaultError::Io)?;
    Ok(dir)
}

/// The operations queued on a copy that lost a fork (STORAGE-03), by kind:
/// the realignment cancels them, and the window says how many and of which
/// kinds before it starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct ForkQueue {
    pub upload: u64,
    pub folder: u64,
    pub rename: u64,
    #[serde(rename = "move")]
    pub moves: u64,
    pub trash: u64,
    pub other: u64,
}

impl ForkQueue {
    pub fn total(self) -> u64 {
        self.upload + self.folder + self.rename + self.moves + self.trash + self.other
    }
}

/// Where the documents of a restore come from: the open archive, which can
/// reauthorize, or the seed of an archive being taken over or unlocked.
#[derive(Clone, Copy)]
enum RestoreFrom<'v> {
    Open(&'v LiveVault),
    Seed,
}

/// A restore into a new catalog in a work folder, still open: the caller
/// checks it, publishes or compares it, closes it and removes the folder.
struct Scratch {
    dir: PathBuf,
    catalog: Catalog,
    report: crate::recovery::RestoreReport,
}

impl Scratch {
    fn catalog_file(&self) -> PathBuf {
        self.dir.join("catalog").join("catalog.sqlite3")
    }
}

/// Restores into a new catalog in a work folder of `paths`, trying the
/// `candidates` newest first. A checkpoint found on the branch that lost a
/// fork (STORAGE-03) is left out, and the restore starts again in another
/// new catalog without it.
async fn restore_scratch(
    live: &mut LiveSession,
    paths: &AppPaths,
    seed: &VaultSeed,
    candidates: &[RemoteLocator],
    key: Option<Arc<gramvault_protocol::crypto::ArchiveKey>>,
    kind: &str,
    from: RestoreFrom<'_>,
) -> Result<Scratch, VaultError> {
    let mut candidates = candidates.to_vec();
    loop {
        let dir = work_dir(paths, kind)?;
        let target =
            match open_catalog(live, dir.clone(), dir.join("catalog"), dir.join("backups")).await {
                Ok(target) => target,
                Err(error) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
            };
        let progress = live.rebuild_progress();
        let restored = async {
            let docs = match from {
                RestoreFrom::Open(vault) => vault.documents(live).await?,
                RestoreFrom::Seed => TdDocuments::for_seed(live, seed, &paths.staging)?,
            };
            Ok::<_, VaultError>(
                restore_with_progress(
                    &target.handle(),
                    seed,
                    &docs,
                    &candidates,
                    &dir.join("history"),
                    &CheckpointBudget::default(),
                    key.clone(),
                    &progress,
                )
                .await?,
            )
        }
        .await;
        match restored {
            Ok(report) => {
                return Ok(Scratch {
                    dir,
                    catalog: target,
                    report,
                });
            }
            Err(error) => {
                let _ = close_catalog(live, target).await;
                let _ = std::fs::remove_dir_all(&dir);
                match error {
                    VaultError::Recovery(RecoveryError::LosingCheckpoint(root))
                        if candidates.contains(&root) =>
                    {
                        candidates.retain(|candidate| *candidate != root);
                    }
                    error => return Err(error),
                }
            }
        }
    }
}

/// The restore report without content, for the window and the trace.
fn restore_json(report: &crate::recovery::RestoreReport) -> Value {
    json!({
        "source": format!("{:?}", report.source),
        "rejected": report.rejected.iter().map(|(_, reason)| *reason).collect::<Vec<_>>(),
        "scan": format!("{:?}", report.scan),
        "replay_applied": report.replay.applied,
        "replay_invalid": report.replay.invalid,
        "replay_unavailable": report.replay.unavailable,
        "replay_set_aside": report.replay.set_aside,
        "head_seq": report.head_seq,
        "unresolved_events": report.unresolved_events,
    })
}

fn locator(chat: i64, message: i64) -> Option<RemoteLocator> {
    Some(RemoteLocator {
        chat_id: ChatId::new(chat)?,
        message_id: gramvault_protocol::scalars::MessageId::new(message)?,
    })
}

impl LiveVault {
    /// Reopens the local catalog of the selected vault.
    pub async fn open(live: &mut LiveSession, data_root: &Path) -> Result<Self, VaultError> {
        let seed = live.open_vault(data_root).await?;
        let paths = AppPaths::for_vault(data_root, seed.account_id, seed.vault_id.as_uuid())?;
        paths.create_directories()?;
        // A copy put aside by a verification interrupted at exit goes back.
        crate::transfers::restore_holds(&paths.staging);
        let archive_key = if let Some(expected) = seed.recipient_sha256 {
            let key = crate::archive_key::load(&paths, seed.vault_id, expected.into())
                .map_err(|_| CatalogError::Locked)?
                .ok_or(CatalogError::Locked)?;
            Some(Arc::new(key))
        } else {
            None
        };
        let catalog = open_live(live, &paths).await?;
        if let Some(key) = &archive_key {
            catalog.handle().unlock(seed.vault_id, key.clone()).await?;
        }
        let vault = Self {
            catalog,
            paths,
            seed,
            archive_key,
            data_root: data_root.to_owned(),
            reauthorized: Cell::new(0),
            background: Cell::new(false),
            disk: DiskWork::default(),
            attempts: Attempts::default(),
            rebuilt_in: Folders::default(),
            export_checks: ExportChecks::default(),
            export_loads: DiskWork::default().waiting(false),
            folders: Arc::default(),
            missing_events: MissingEvents::default(),
            importing: Default::default(),
            being_read: Default::default(),
            bootstrap_message: Cell::new(live.session().bootstrap_message()),
            saved: Default::default(),
        };
        vault.noted_imports();
        // Import jobs finished by an earlier run but never closed.
        vault.settle_imports().await?;
        // The open-copies folder of earlier versions is no longer used.
        vault.remove_retired_open_copies();
        // Downloads go straight to their folder: the copies earlier versions
        // kept, and whatever a crash left, are deleted.
        vault.clear_download_area();
        vault.clear_cancelled_downloads().await;
        Ok(vault)
    }

    /// Adopts the selected vault on this installation and rebuilds its
    /// catalog from the channel: newest valid checkpoint found by the history
    /// scan if any, otherwise replay from the bootstrap.
    pub async fn adopt(
        live: &mut LiveSession,
        data_root: &Path,
        confirm_chat_id: i64,
        genesis_hash: &str,
    ) -> Result<(Self, Value), VaultError> {
        let _rebuild = live.rebuild_progress().scope();
        let (seed, checkpoints) = live
            .adopt_vault(data_root, confirm_chat_id, genesis_hash)
            .await?;
        let paths = AppPaths::for_vault(data_root, seed.account_id, seed.vault_id.as_uuid())?;
        paths.create_directories()?;
        // Rebuilt in a work folder, then published as the archive's catalog,
        // as the unlock does: a checkpoint of a branch that lost a fork is
        // left out by starting again in a new catalog (STORAGE-03).
        let report = {
            let _writer = WriterLock::acquire(&paths.vault_root)?;
            let scratch = restore_scratch(
                live,
                &paths,
                &seed,
                &checkpoints,
                None,
                "adopt",
                RestoreFrom::Seed,
            )
            .await?;
            let report = restore_json(&scratch.report);
            let file = scratch.catalog_file();
            let published = async {
                close_catalog(live, scratch.catalog).await?;
                gramvault_catalog::publish::replace_catalog(
                    &file,
                    &paths.catalog.join("catalog.sqlite3"),
                )?;
                Ok::<(), VaultError>(())
            }
            .await;
            let _ = std::fs::remove_dir_all(&scratch.dir);
            published?;
            report
        };
        Ok((Self::open(live, data_root).await?, report))
    }

    pub(crate) async fn unlock(
        live: &mut LiveSession,
        data_root: &Path,
        chat: i64,
        genesis: &str,
        credential: UnlockCredential,
        previous_writer_stopped: bool,
    ) -> Result<Self, VaultError> {
        let _rebuild = live.rebuild_progress().scope();
        let archive = live
            .unlock_archive(
                data_root,
                chat,
                genesis,
                credential,
                previous_writer_stopped,
            )
            .await?;
        let seed = archive.seed;
        let paths = AppPaths::for_vault(data_root, seed.account_id, seed.vault_id.as_uuid())?;
        paths.create_directories()?;
        let key = Arc::new(archive.key);
        {
            let _writer = WriterLock::acquire(&paths.vault_root)?;
            let catalog_file = paths.catalog.join("catalog.sqlite3");
            if archive.existing != catalog_file.try_exists().map_err(|_| VaultError::Io)? {
                return Err(BootstrapError::CatalogMismatch.into());
            }
            if archive.existing {
                crate::archive_key::save(&paths, seed.vault_id, &key)
                    .map_err(|_| VaultError::KeyStorage)?;
            } else {
                let scratch = restore_scratch(
                    live,
                    &paths,
                    &seed,
                    &archive.checkpoints,
                    Some(key.clone()),
                    "unlock",
                    RestoreFrom::Seed,
                )
                .await?;
                let report = &scratch.report;
                let checked =
                    if !matches!(report.scan, crate::recovery::ScanProgress::Complete { .. })
                        || report.replay.unavailable > 0
                    {
                        Err(VaultError::Recovery(RecoveryError::Unavailable))
                    } else if report.unresolved_events > 0
                        || report.replay.invalid > 0
                        || report.replay.blocked.is_some()
                    {
                        Err(VaultError::RecoveryIncomplete)
                    } else {
                        Ok(())
                    };
                let file = scratch.catalog_file();
                let result = async {
                    let closed = close_catalog(live, scratch.catalog).await;
                    checked?;
                    closed?;
                    crate::archive_key::save(&paths, seed.vault_id, &key)
                        .map_err(|_| VaultError::KeyStorage)?;
                    gramvault_catalog::publish::replace_catalog(&file, &catalog_file)?;
                    Ok::<(), VaultError>(())
                }
                .await;
                let _ = std::fs::remove_dir_all(&scratch.dir);
                result?;
            }
        }
        Self::open(live, data_root).await
    }

    /// STORAGE-03, phase 2: this copy lost a fork. Rebuilds its catalog from
    /// the channel, which follows the branch kept, and replaces it; the
    /// previous catalog stays among the `before-restore` copies. The
    /// operations of this PC the rebuild leaves out (sent on the branch set
    /// aside, or still queued and so cancelled) are kept in the new catalog
    /// to be made again. `queued` is the count the window showed: a queue
    /// that changed since is refused. On an error before the catalog is
    /// closed the open copy comes back; after it, None, and the caller opens
    /// what is on disk again.
    pub async fn realign(
        self,
        live: &mut LiveSession,
        data_root: &Path,
        queued: u64,
    ) -> Result<(Self, Value), (Option<Box<Self>>, VaultError)> {
        let handle = self.handle();
        let vault = self.vault();
        let checked = async {
            if !handle.fork_lost(vault).await? {
                return Err(VaultError::NotBehind);
            }
            let left = handle.collect_left_out(vault).await?;
            if left.iter().filter(|item| !item.sent).count() as u64 != queued {
                return Err(VaultError::QueueChanged);
            }
            // Its own checkpoints, newest first: one of the branch set aside
            // is refused by the restore, which then tries the next one.
            let mut roots: Vec<_> = handle
                .checkpoints(vault)
                .await?
                .into_iter()
                .filter(|c| c.state == "complete")
                .collect();
            roots.sort_by_key(|c| std::cmp::Reverse(c.seq));
            let candidates: Vec<_> = roots
                .iter()
                .filter_map(|c| c.root)
                .filter_map(|message| locator(self.seed.chat_id, message.get()))
                .collect();
            Ok::<_, VaultError>((left, candidates, roots))
        }
        .await;
        let (left, candidates, checkpoints) = match checked {
            Ok(found) => found,
            Err(error) => return Err((Some(Box::new(self)), error)),
        };
        self.end_disk_work(live).await;
        let LiveVault {
            catalog,
            paths,
            seed,
            archive_key,
            ..
        } = self;
        let _rebuild = live.rebuild_progress().scope();
        if let Err(error) = close_catalog(live, catalog).await {
            return Err((None, error));
        }
        let left_count = left.len() as u64;
        let rebuilt = async {
            let _writer = WriterLock::acquire(&paths.vault_root)?;
            let scratch = restore_scratch(
                live,
                &paths,
                &seed,
                &candidates,
                archive_key,
                "realign",
                RestoreFrom::Seed,
            )
            .await?;
            let report = &scratch.report;
            let complete = matches!(report.scan, crate::recovery::ScanProgress::Complete { .. })
                && report.replay.unavailable == 0
                && report.unresolved_events == 0
                && report.replay.invalid == 0
                && report.replay.blocked.is_none();
            let mut json = restore_json(report);
            let file = scratch.catalog_file();
            let published = async {
                if !complete {
                    return Err(VaultError::RecoveryIncomplete);
                }
                let at = gramvault_protocol::scalars::Timestamp::from_system_time(
                    std::time::SystemTime::now(),
                )
                .ok_or(VaultError::Io)?;
                scratch
                    .catalog
                    .handle()
                    .record_left_out(seed.vault_id, left, at.as_str().to_owned())
                    .await?;
                // Its own checkpoints still on the history kept: a later
                // rebuild starts from them again.
                let trusted = match report.source {
                    crate::recovery::RestoreSource::Checkpoint { seq, .. } => seq,
                    crate::recovery::RestoreSource::Bootstrap => 0,
                };
                let kept = scratch
                    .catalog
                    .handle()
                    .keep_checkpoints(seed.vault_id, checkpoints, trusted)
                    .await?;
                Ok::<u64, VaultError>(kept)
            }
            .await;
            let closed = close_catalog(live, scratch.catalog).await;
            let kept = published.as_ref().map_or(0, |kept| *kept);
            let result = published.map(drop).and(closed).and_then(|()| {
                gramvault_catalog::publish::replace_catalog(
                    &file,
                    &paths.catalog.join("catalog.sqlite3"),
                )
                .map_err(VaultError::from)
            });
            let _ = std::fs::remove_dir_all(&scratch.dir);
            result?;
            json["left_out"] = json!(left_count);
            json["checkpoints_kept"] = json!(kept);
            Ok::<Value, VaultError>(json)
        }
        .await;
        match rebuilt {
            Ok(report) => match Self::open(live, data_root).await {
                Ok(opened) => Ok((opened, report)),
                Err(error) => Err((None, error)),
            },
            Err(error) => Err((None, error)),
        }
    }

    /// Stops what goes on with the files being downloaded or exported. What
    /// is left of them is not a file under its name.
    async fn end_disk_work(&self, live: &mut LiveSession) {
        let mut ended = std::pin::pin!(async {
            self.disk.end_all().await;
            self.export_checks.end_all().await;
        });
        // Nothing depends on them, and a folder of the network can take long.
        self.export_loads.drop_all();
        if live.wait_for_input(&mut ended).await.is_err() {
            // TDLib is gone: the rest does not need it.
            ended.await;
        }
        // What TDLib has of them stays, for whoever asks again.
        live.forget_kept();
    }

    pub async fn close(self, live: &mut LiveSession) -> Result<(), VaultError> {
        self.end_disk_work(live).await;
        close_catalog(live, self.catalog).await
    }

    /// For a caller that steps the work itself (the desktop driver): a
    /// download still running in TDLib makes `step` look again later,
    /// and `download_file`/`open_file` return
    /// `DownloadError::InProgress` until the file is complete, so the
    /// caller asks again instead of waiting.
    pub fn in_background(&self) {
        self.background.set(true);
    }

    /// Like `documents`, for downloads and queue steps. In background mode it
    /// waits neither for downloads nor for the connection: without one it is
    /// `NoConnection` at once, and the caller looks again later.
    async fn queue_documents<'a>(
        &self,
        live: &'a mut LiveSession,
    ) -> Result<TdDocuments<'a>, VaultError> {
        if !self.background.get() {
            return self.documents(live).await;
        }
        self.authorize_now(live).await?;
        Ok(self.authorized_documents(live)?.without_waiting())
    }

    /// `queue_documents` for the downloads, which say when the copy TDLib has
    /// of a document can go.
    async fn reading<'a>(&self, live: &'a mut LiveSession) -> Result<TdDocuments<'a>, VaultError> {
        Ok(self.queue_documents(live).await?.keeping_copies())
    }

    pub(crate) fn vault(&self) -> VaultId {
        self.seed.vault_id
    }

    /// The channel that holds the archive.
    pub(crate) fn chat_id(&self) -> i64 {
        self.seed.chat_id
    }

    /// What the WebDAV proof of concept (#130) lists.
    #[cfg(any(test, feature = "webdav"))]
    pub(crate) fn offered(&self) -> (CatalogHandle, VaultId, gramvault_domain::NodeId) {
        (self.handle(), self.vault(), self.seed.root_id)
    }

    fn handle(&self) -> CatalogHandle {
        self.catalog.handle()
    }

    pub(crate) fn encrypted(&self) -> bool {
        self.archive_key.is_some()
    }

    pub(crate) async fn change_password(
        &self,
        live: &mut LiveSession,
        confirm_vault_id: uuid::Uuid,
        password: gramvault_protocol::crypto::SecretString,
    ) -> Result<Value, VaultError> {
        if self.seed.vault_id.as_uuid() != confirm_vault_id {
            return Err(BootstrapError::ConfirmationMismatch.into());
        }
        let key = self
            .archive_key
            .clone()
            .ok_or(BootstrapError::ArchiveNotEncrypted)?;
        // Restore the channel selection after a reconnect, as for other writes.
        drop(self.documents(live).await?);
        live.change_archive_password(&self.seed, &self.paths.config, key, password)
            .await?;
        Ok(json!({ "changed": true }))
    }

    /// The session revokes write authority on some channel updates (edited
    /// or permanently deleted messages, connection changes). Before using the
    /// channel, verify the bootstrap and the catalog identity again.
    /// A connection change also clears the channel selection: wait until the
    /// connection is ready again, select the same channel (read-only checks
    /// of membership and posting rights), then verify the bootstrap.
    async fn documents<'a>(
        &self,
        live: &'a mut LiveSession,
    ) -> Result<TdDocuments<'a>, VaultError> {
        self.authorize(live, true).await?;
        self.authorized_documents(live)
    }

    /// The verification of `documents`. Without `wait` a missing connection
    /// is `NoConnection` at once.
    async fn authorize(&self, live: &mut LiveSession, wait: bool) -> Result<(), VaultError> {
        let deadline = Instant::now() + REAUTHORIZE_LIMIT;
        loop {
            live.drain_updates()?;
            if live.session().destination().is_ok() {
                return Ok(());
            }
            let connected = live.session().connection() == Connection::Ready;
            if !connected && !wait {
                return Err(VaultError::NoConnection);
            }
            if Instant::now() > deadline {
                self.trace(live, "reauthorize_timeout", json!({}));
                return Err(if connected {
                    SessionError::NotAuthorized.into()
                } else {
                    VaultError::NoConnection
                });
            }
            if !connected {
                live.wait_for_input(tokio::time::sleep(Duration::from_millis(500)))
                    .await?;
                continue;
            }
            let targeted =
                self.bootstrap_message.get().is_some() && !live.session().full_scan_required();
            self.trace(live, "reauthorize", json!({ "targeted": targeted }));
            let started = Instant::now();
            if live.session().selected_channel().is_none() {
                live.select_channel(self.seed.chat_id, self.seed.vault_id.as_uuid())
                    .await?;
            }
            let seed = match self.bootstrap_message.get() {
                Some(message) => live.reverify_vault(&self.data_root, message).await?,
                None => live.open_vault(&self.data_root).await?,
            };
            if let Some(message) = live.session().bootstrap_message() {
                self.bootstrap_message.set(Some(message));
            }
            let same = seed.vault_id == self.seed.vault_id
                && seed.account_id == self.seed.account_id
                && seed.chat_id == self.seed.chat_id
                && seed.root_id == self.seed.root_id
                && seed.writer_id == self.seed.writer_id
                && seed.genesis_hash == self.seed.genesis_hash
                && seed.recipient_sha256 == self.seed.recipient_sha256;
            if !same {
                return Err(BootstrapError::CatalogMismatch.into());
            }
            self.reauthorized.set(self.reauthorized.get() + 1);
            self.trace(
                live,
                "reauthorized",
                json!({ "targeted": targeted, "ms": started.elapsed().as_millis() as u64 }),
            );
        }
    }

    /// `authorize` without ever waiting for the connection.
    async fn authorize_now(&self, live: &mut LiveSession) -> Result<(), VaultError> {
        let losses = live.session().losses();
        let before = live.leave_when_offline(true);
        let result = self.authorize(live, false).await;
        live.leave_when_offline(before);
        // Lost in the middle of it, even if back already: not a refusal.
        result.map_err(|error| {
            let session = live.session();
            if session.connection() == Connection::Ready && session.losses() == losses {
                error
            } else {
                VaultError::NoConnection
            }
        })
    }

    fn authorized_documents<'a>(
        &self,
        live: &'a mut LiveSession,
    ) -> Result<TdDocuments<'a>, VaultError> {
        let documents = TdDocuments::for_seed(live, &self.seed, &self.paths.staging)?
            .with_originals(self.saved.borrow().operations.clone());
        Ok(match &self.archive_key {
            Some(key) => documents.with_archive_key(key.clone()),
            None => documents,
        })
    }

    /// Gets the write authority back after a revocation (a connection change
    /// clears it), so the next edit does not have to wait for it.
    pub async fn reauthorize(&self, live: &mut LiveSession) -> Result<(), VaultError> {
        self.authorize_now(live).await
    }

    /// One JSON line per event in the vault log directory: counters, states
    /// and update kinds only, never payloads, names or credentials.
    fn trace(&self, live: &LiveSession, event: &str, mut detail: Value) {
        detail["t_ms"] = json!(now_ms());
        detail["event"] = json!(event);
        detail["connection"] = json!(format!("{:?}", live.session().connection()));
        detail["write_authority"] = json!(live.session().destination().is_ok());
        detail["last_revocation"] = json!(live.session().last_revocation());
        let line = format!("{detail}\n");
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.paths.logs.join("vault-trace.jsonl"))
            .and_then(|mut file| std::io::Write::write_all(&mut file, line.as_bytes()));
    }

    /// Operations still waiting in the queue (first 200), to watch for
    /// failures between background steps.
    pub async fn queued_ids(&self) -> Vec<gramvault_domain::OperationId> {
        self.handle()
            .pending_operations(self.vault(), None, 200)
            .await
            .map(|page| {
                page.items
                    .into_iter()
                    .map(|item| item.operation_id)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Splits watched operations into finished ones and, among them, those
    /// that failed, with the item name and the failure code for the user.
    pub async fn settled(
        &self,
        ids: &[gramvault_domain::OperationId],
    ) -> (Vec<gramvault_domain::OperationId>, Vec<Value>) {
        use gramvault_catalog::outbox::OperationState;
        let (mut done, mut failed) = (Vec::new(), Vec::new());
        for id in ids {
            let Ok(op) = self.handle().operation(self.vault(), *id).await else {
                continue;
            };
            if !matches!(
                op.state,
                OperationState::Complete | OperationState::Failed | OperationState::Cancelled
            ) {
                continue;
            }
            done.push(*id);
            if op.state != OperationState::Failed {
                continue;
            }
            let (kind, name) = self.describe_target(&op).await;
            failed.push(json!({
                "reason": self.failure_reason(&op).await,
                "name": name,
                "kind": kind,
            }));
        }
        (done, failed)
    }

    /// The kind of an operation and the name of the item it touches.
    async fn describe_target(
        &self,
        op: &gramvault_catalog::outbox::OperationSnapshot,
    ) -> (&'static str, Option<String>) {
        use gramvault_domain::commands::Action;
        let (kind, name, node) = match &op.intention.command.action {
            Action::CreateFile { name, .. } => ("upload", Some(name.as_str().to_owned()), None),
            Action::CreateDirectory { name, .. } => {
                ("create_folder", Some(name.as_str().to_owned()), None)
            }
            Action::Rename { node_id, .. } => ("rename", None, Some(*node_id)),
            Action::Move { node_id, .. } => ("move", None, Some(*node_id)),
            Action::Trash { node_id, .. } => ("trash", None, Some(*node_id)),
            Action::Restore { node_id, .. } => ("restore", None, Some(*node_id)),
            // Without data to send it is an earlier version made current (#115).
            Action::AddFileVersion { node_id, .. } => (
                if restores_version(op) {
                    "restore_version"
                } else {
                    "new_version"
                },
                None,
                Some(*node_id),
            ),
            // Once confirmed the node is gone and its name with it.
            Action::Purge { node_id, .. } => ("purge", None, Some(*node_id)),
        };
        let name = match (name, node) {
            (Some(name), _) => Some(name),
            (None, Some(node)) => self
                .handle()
                .node(self.vault(), node)
                .await
                .ok()
                .flatten()
                .and_then(|node| node.name)
                .map(|name| name.as_str().to_owned()),
            _ => None,
        };
        (kind, name)
    }

    /// Why a failed operation failed, as a stable code for the window. A
    /// precondition is checked again now to name its exact cause; if the
    /// cause is gone, only "the folder changed" is certain.
    async fn failure_reason(
        &self,
        op: &gramvault_catalog::outbox::OperationSnapshot,
    ) -> &'static str {
        match op.failure {
            Some(gramvault_catalog::outbox::FailureCode::Precondition) => {
                match self.handle().validate(op.intention.command.clone()).await {
                    Err(CatalogError::Domain(error)) => precondition_cause(&error),
                    Ok(_) if self.restored_content_missing(op).await => "content_missing",
                    // Its content may be back since: only this is certain.
                    _ if restores_version(op) => "not_restored",
                    _ => "folder_changed",
                }
            }
            code => code.map_or("unknown", |code| code.as_str()),
        }
    }

    /// Whether `op` restores a version whose content is no longer there.
    async fn restored_content_missing(
        &self,
        op: &gramvault_catalog::outbox::OperationSnapshot,
    ) -> bool {
        match op.intention.command.action {
            gramvault_domain::commands::Action::AddFileVersion { blob_id, .. }
                if restores_version(op) =>
            {
                matches!(
                    crate::usecases::FileOps::new(self.handle(), self.vault())
                        .content_usable(blob_id)
                        .await,
                    Ok(false)
                )
            }
            _ => false,
        }
    }

    /// One operation as the Transfers page shows it.
    async fn transfer_entry(&self, op: &gramvault_catalog::outbox::OperationSnapshot) -> Value {
        use gramvault_catalog::outbox::OperationState as S;
        let (kind, name) = self.describe_target(op).await;
        let stage = match op.state {
            S::Queued => "queued",
            S::Preparing => "preparing",
            S::DataSending => "uploading",
            S::ReadyToCommit | S::EventSending => "confirming",
            S::DataUnknown | S::EventUnknown => "checking",
            S::RetryWait => "retry",
            S::Complete => "complete",
            S::Failed => "failed",
            S::Cancelled => "cancelled",
        };
        let to = match &op.intention.command.action {
            gramvault_domain::commands::Action::Rename { name, .. } => {
                Some(name.as_str().to_owned())
            }
            _ => None,
        };
        // A file in parts (#87): the part being sent.
        let current = op
            .parts
            .iter()
            .find(|part| part.phase != gramvault_catalog::outbox::PartState::Complete);
        json!({
            "id": op.intention.command.operation_id.to_string(),
            "kind": kind,
            "name": name,
            "to": to,
            "stage": stage,
            "bytes_done": op.transfer.as_ref().map(|transfer| transfer.bytes_done),
            "bytes_total": op.transfer.as_ref().and_then(|transfer| transfer.size),
            "parts": (!op.parts.is_empty()).then_some(op.parts.len()),
            "part": current.map(|part| part.index),
            "attempts": op.attempts,
            "retry_in_ms": op.retry_due_ms.map(|due| (due - now_ms()).max(0)),
            "reason": if op.state == S::Failed { Some(self.failure_reason(op).await) } else { None },
            "at": op.created_at.as_str(),
        })
    }

    /// Cancels an operation not yet confirmed. Before its event is frozen it
    /// is cancelled at once (a data document already sent stays tracked as an
    /// orphan, never deleted); after, the request is recorded and the chain is
    /// reconciled first, so the operation may still complete.
    ///
    /// A data document TDLib is still uploading is stopped once the operation
    /// is cancelled in the catalog: its local message is removed only while
    /// TDLib still reports it as pending; one already on the channel stays. Its staged copy goes once nothing is being sent.
    pub async fn cancel_operation(
        &self,
        live: &mut LiveSession,
        id: gramvault_domain::OperationId,
    ) -> Result<Value, VaultError> {
        use crate::transfers::{CancelOutcome, CancelRegistry, CancelService};
        let outcome = CancelService::new(self.handle(), self.vault(), CancelRegistry::default())
            .cancel(id)
            .await?;
        let mut upload_stopped = false;
        if matches!(outcome, CancelOutcome::Cancelled { .. }) {
            // Best effort: the catalog already says cancelled. Offline, nothing
            // is waited for: the upload cannot progress either, and
            // `settle_uploads` asks later.
            if live.session().connection() == Connection::Ready {
                upload_stopped = self.settle_upload(live, id).await.unwrap_or(false);
            }
        }
        self.end_upload_bars(live).await;
        Ok(
            json!({ "upload_stopped": upload_stopped, "outcome": match outcome {
            CancelOutcome::Cancelled { .. } => "cancelled",
            CancelOutcome::PendingReconciliation => "pending_reconciliation",
            CancelOutcome::AlreadyComplete => "already_complete",
            CancelOutcome::AlreadyCancelled => "already_cancelled",
            CancelOutcome::AlreadyFailed => "already_failed",
        } }),
        )
    }

    async fn settle_upload(
        &self,
        live: &mut LiveSession,
        id: gramvault_domain::OperationId,
    ) -> Option<bool> {
        let uploads = self.uploads().ok()?;
        if !uploads.may_be_sending(id).await {
            return None;
        }
        uploads.settle(id, &self.documents(live).await.ok()?).await
    }

    /// Gives back the space of uploads cancelled while being sent, as without
    /// a connection. Asks Telegram only when there are some, and only with the
    /// authority it has: housekeeping does not wait for a new one.
    pub async fn settle_uploads(&self, live: &mut LiveSession) {
        if let Ok(uploads) = self.uploads()
            && !uploads.unsettled().await.is_empty()
            && live.drain_updates().is_ok()
            && live.session().destination().is_ok()
            && let Ok(docs) = self.documents(live).await
        {
            uploads.settle_closed(&docs).await;
        }
    }

    /// Queues again what a failed or cancelled operation tried to do, as a
    /// new operation checked against the catalog as it is now. Closed
    /// operations never change: history is not rewritten.
    pub async fn retry_operation(
        &self,
        id: gramvault_domain::OperationId,
    ) -> Result<Value, VaultError> {
        use gramvault_catalog::outbox::{DataPlan, OperationState};
        use gramvault_domain::commands::Action;
        let op = self.handle().operation(self.vault(), id).await?;
        if !matches!(op.state, OperationState::Failed | OperationState::Cancelled) {
            return Err(CatalogError::InvalidTransition.into());
        }
        match (&op.intention.command.action, &op.intention.data) {
            (Action::CreateFile { parent_id, .. }, DataPlan::Upload { source }) => {
                if !self.source_there(source).await {
                    return Err(VaultError::SourceMissing);
                }
                self.import_again(source, *parent_id).await
            }
            (
                Action::AddFileVersion {
                    node_id,
                    expected_revision,
                    ..
                },
                DataPlan::Upload { source },
            ) => {
                // #96: never older content over newer.
                if !crate::sync::version_may_be_retried(
                    &self.handle(),
                    self.vault(),
                    *node_id,
                    *expected_revision,
                )
                .await?
                {
                    return Err(VaultError::ArchiveFileChanged);
                }
                if !self.source_there(source).await {
                    return Err(VaultError::SourceMissing);
                }
                self.upload_version(*node_id, source).await
            }
            (
                Action::AddFileVersion {
                    node_id,
                    expected_revision,
                    version_id,
                    blob_id,
                },
                DataPlan::None,
            ) => {
                self.restore_version_again(*node_id, *blob_id, *version_id, *expected_revision)
                    .await
            }
            (
                Action::CreateDirectory {
                    parent_id, name, ..
                },
                _,
            ) => self.create_folder(Some(*parent_id), name.as_str()).await,
            (Action::Rename { node_id, name, .. }, _) => self.rename(*node_id, name.as_str()).await,
            (
                Action::Move {
                    node_id, parent_id, ..
                },
                _,
            ) => self.move_node(*node_id, *parent_id).await,
            (Action::Trash { node_id, .. }, _) => self.trash(*node_id).await,
            (Action::Restore { node_id, .. }, _) => self.restore_node(*node_id).await,
            _ => Err(CatalogError::InvalidTransition.into()),
        }
    }

    /// The Transfers page: unfinished operations, oldest first, and the
    /// latest closed ones, newest first. Read-only.
    pub async fn transfers(&self, live: &LiveSession) -> Result<Value, VaultError> {
        use gramvault_catalog::outbox::OperationState as S;
        let mut active = Vec::new();
        for item in self
            .handle()
            .pending_operations(self.vault(), None, 200)
            .await?
            .items
        {
            if let Ok(op) = self
                .handle()
                .operation(self.vault(), item.operation_id)
                .await
            {
                let mut entry = self.transfer_entry(&op).await;
                let ours = &self.saved.borrow().operations;
                entry["saved"] = json!(ours.contains_key(&item.operation_id));
                entry["reading"] = json!(self.is_being_read(item.operation_id));
                // The catalog knows only that Telegram has not confirmed it.
                if matches!(op.state, S::DataSending | S::DataUnknown)
                    && let Some((done, total)) = live.uploading(item.operation_id)
                {
                    entry["stage"] = json!("uploading");
                    // An encrypted copy is a little larger than its file.
                    let size = entry["bytes_total"].as_u64().unwrap_or(total);
                    entry["bytes_done"] = json!(done.min(size));
                }
                active.push(entry);
            }
        }
        let mut recent = Vec::new();
        for item in self.handle().recent_operations(self.vault(), 30).await? {
            if let Ok(op) = self
                .handle()
                .operation(self.vault(), item.operation_id)
                .await
            {
                recent.push(self.transfer_entry(&op).await);
            }
        }
        Ok(
            json!({ "vault_id": self.vault(), "active": active, "recent": recent, "downloads": self.list_downloads().await? }),
        )
    }

    /// States of the operations still pending (first page), for the trace.
    async fn pending_states(&self) -> Value {
        let Ok(page) = self
            .handle()
            .pending_operations(self.vault(), None, 50)
            .await
        else {
            return json!(null);
        };
        let mut items = Vec::new();
        for item in page.items {
            let entry = match self
                .handle()
                .operation(self.vault(), item.operation_id)
                .await
            {
                Ok(op) => json!({
                    "state": format!("{:?}", op.state),
                    "attempts": op.attempts,
                    "failure": op.failure.map(|f| format!("{f:?}")),
                    "retry_in_ms": op.retry_due_ms.map(|due| due - now_ms()),
                }),
                Err(_) => json!({"state": format!("{:?}", item.state)}),
            };
            items.push(entry);
        }
        json!(items)
    }

    fn uploads(&self) -> Result<UploadService, VaultError> {
        #[cfg(not(test))]
        let (limit, part) = (UPLOAD_LIMIT, PART_BYTES);
        #[cfg(test)]
        let (limit, part) = PARTS.get().unwrap_or((UPLOAD_LIMIT, PART_BYTES));
        let mut stager =
            Stager::new(self.paths.staging.clone(), STAGING_BUDGET, 0, limit)?.with_part_size(part);
        if let Some(key) = &self.archive_key {
            stager = stager.with_archive_key(key.clone());
        }
        Ok(UploadService::new(self.handle(), self.vault(), stager)
            .with_folders(self.folders.clone())
            .with_missing_events(self.missing_events.clone())
            .with_held(self.held_uploads()))
    }

    /// The uploads the user paused.
    fn held_uploads(&self) -> std::collections::HashSet<gramvault_domain::OperationId> {
        let saved = self.saved.borrow();
        match saved.paused {
            true => saved.operations.keys().copied().collect(),
            false => Default::default(),
        }
    }

    /// Queues one block of a synced folder (#96) and reports how the run's
    /// operations are doing. Returns after a short time, so the queue keeps
    /// moving between blocks.
    pub async fn sync_step(&self, block: &crate::sync::Block) -> Result<Value, VaultError> {
        let result = crate::sync::apply(
            &self.handle(),
            &self.uploads()?,
            self.vault(),
            block,
            Instant::now() + SYNC_STEP,
        )
        .await?;
        Ok(serde_json::to_value(result).unwrap_or_default())
    }

    /// "Stop" (#96): cancels what the run has not started sending.
    pub async fn sync_stop(
        &self,
        operations: &[crate::sync::Watched],
    ) -> Result<Value, VaultError> {
        let cancel = crate::transfers::CancelService::new(
            self.handle(),
            self.vault(),
            crate::transfers::CancelRegistry::default(),
        );
        let cancelled =
            crate::sync::stop(&self.handle(), &cancel, self.vault(), operations).await?;
        Ok(json!({ "cancelled": cancelled }))
    }

    /// STORAGE-03: when this copy lost a fork, the operations still queued,
    /// by the kinds the window shows; None when it did not.
    pub async fn fork_queue(&self) -> Result<Option<ForkQueue>, VaultError> {
        if !self.handle().fork_lost(self.vault()).await? {
            return Ok(None);
        }
        let mut queue = ForkQueue::default();
        for (kind, count) in self.handle().queued_by_kind(self.vault()).await? {
            let slot = match kind.as_str() {
                "file_create" | "file_version_add" => &mut queue.upload,
                "dir_create" => &mut queue.folder,
                "node_rename" => &mut queue.rename,
                "node_move" => &mut queue.moves,
                "node_trash" => &mut queue.trash,
                _ => &mut queue.other,
            };
            *slot += count;
        }
        Ok(Some(queue))
    }

    /// Intentions recorded locally and not yet confirmed on the channel, but
    /// for the uploads that wait for the user to resume them.
    pub async fn pending_operations(&self) -> Result<u64, VaultError> {
        let counts = self.handle().recovery_counts(self.vault()).await?;
        let mut waiting = 0;
        for id in self.held_uploads() {
            let op = self.handle().operation(self.vault(), id).await;
            waiting += u64::from(op.is_ok_and(|op| op.can_be_held()));
        }
        Ok(counts.pending_operations.saturating_sub(waiting))
    }

    /// The local check of the catalog (FEAT-02). Reads only; the channel is
    /// not contacted.
    pub async fn check_catalog(&self) -> Result<Value, VaultError> {
        let report = self.handle().check(self.vault()).await?;
        Ok(crate::fsck::check_json(&report))
    }

    /// The space the archive's files take, with the ten largest.
    pub async fn storage_space(&self) -> Result<Value, VaultError> {
        let space = self.handle().space(self.vault(), 10).await?;
        Ok(crate::fsck::space_json(&space))
    }

    pub async fn status(&self, live: &LiveSession) -> Result<Value, VaultError> {
        let record = self.handle().vault(self.vault()).await?;
        let counts = self.handle().recovery_counts(self.vault()).await?;
        let checkpoints = self.handle().checkpoints(self.vault()).await?;
        Ok(json!({
            "vault_id": self.vault().as_uuid(),
            "write_authority": live.session().destination().is_ok(),
            "last_revocation": live.session().last_revocation(),
            "reauthorized": self.reauthorized.get(),
            "head_seq": record.head_seq,
            "head_hash": record.head_hash.to_string(),
            "read_only": record.read_only.map(|reason| format!("{reason:?}")),
            "pending_operations": counts.pending_operations,
            "blobs": counts.blobs,
            "copies_available": counts.copies_available,
            "copies_unknown": counts.copies_unknown,
            "copies_missing": counts.copies_missing,
            "orphan_data": counts.orphan_data,
            "unresolved_events": counts.unresolved_events,
            "checkpoints": checkpoints.iter().map(|c| json!({
                "seq": c.seq, "state": c.state, "root": c.root.map(|m| m.get()),
            })).collect::<Vec<_>>(),
        }))
    }

    /// Imports `source` below `parent` (the vault root by default) and drains
    /// the upload queue until every operation is confirmed or the drain limit
    /// is reached. The target is fixed when the command is given.
    pub async fn import_folder(
        &self,
        live: &mut LiveSession,
        source: &Path,
        parent: Option<gramvault_domain::NodeId>,
    ) -> Result<Value, VaultError> {
        let importer = ImportService::new(self.handle(), self.uploads()?);
        let started = importer
            .import_folder(source, parent.unwrap_or(self.seed.root_id))
            .await?;
        let rounds = self.drain(live).await?;
        let summary = importer.summary(started.job).await?;
        let record = self.handle().vault(self.vault()).await?;
        Ok(json!({
            "discovered": started.discovered,
            "skipped": started.skipped,
            "completed": summary.completed,
            "pending": summary.pending,
            "failed": summary.failed,
            "drain_rounds": rounds,
            "head_seq": record.head_seq,
        }))
    }

    /// Completes operations already queued, for example after an import was
    /// interrupted. Nothing new is queued.
    pub async fn drain_uploads(&self, live: &mut LiveSession) -> Result<Value, VaultError> {
        let rounds = self.drain(live).await?;
        let mut status = self.status(live).await?;
        status["drain_rounds"] = json!(rounds);
        Ok(status)
    }

    /// Runs the scheduler on the real channel until no operation is pending.
    /// Between rounds the session borrow ends, so updates keep flowing while
    /// waiting for a retry.
    async fn drain(&self, live: &mut LiveSession) -> Result<u64, VaultError> {
        self.drain_until(live, None).await
    }

    /// As `drain`, and over as soon as all of `wanted` ended: something else
    /// in the queue may never do.
    async fn drain_until(
        &self,
        live: &mut LiveSession,
        mut wanted: Option<Vec<gramvault_domain::OperationId>>,
    ) -> Result<u64, VaultError> {
        let mut started = Instant::now();
        let mut moved = live.transfer_progress();
        let mut left = self.pending_operations().await?;
        let mut released = self.uploads()?.released();
        let mut rounds = 0;
        // Why the last round did not run, if authorization was refused.
        let mut refused = None;
        loop {
            rounds += 1;
            let round_started = Instant::now();
            // Looked at here, so that a retried authorization counts it too.
            let progress = live.transfer_progress();
            let now_pending = self.pending_operations().await?;
            let given_back = self.uploads()?.released();
            // Not the scheduler's completed jobs: they count refusals too.
            if (progress.is_some() && progress != moved)
                || drain_advanced((left, released), (now_pending, given_back))
            {
                started = Instant::now();
            }
            (moved, left, released) = (progress, now_pending, given_back);
            // After the look above, so that what the last round did counts.
            if started.elapsed() > DRAIN_LIMIT {
                return Err(refused.take().unwrap_or(VaultError::Pending));
            }
            let (next, stats) = {
                let docs = match self.documents(live).await {
                    Ok(docs) => docs,
                    // Our own sends still in flight make the history look
                    // incomplete to the bootstrap scan: wait and retry.
                    Err(
                        error @ VaultError::Bootstrap(
                            BootstrapError::IncompleteHistory | BootstrapError::HistoryChanged,
                        ),
                    ) => {
                        self.trace(
                            live,
                            "reauthorize_retry",
                            json!({"round": rounds, "error": error.to_string()}),
                        );
                        refused = Some(error);
                        live.wait_for_input(tokio::time::sleep(Duration::from_secs(2)))
                            .await?;
                        continue;
                    }
                    Err(error) => {
                        self.trace(
                            live,
                            "round_error",
                            json!({"round": rounds, "error": error.to_string()}),
                        );
                        return Err(error);
                    }
                };
                refused = None;
                self.clean_staging().await;
                let mut scheduler = Scheduler::new(
                    self.uploads()?,
                    self.handle(),
                    &docs,
                    Arc::new(SystemClock),
                    Limits::default(),
                    RetryPolicy::default(),
                );
                scheduler.rebuild().await?;
                scheduler.run_until_idle(now_ms()).await?;
                (scheduler.next_wake(), scheduler.stats())
            };
            self.end_upload_bars(live).await;
            self.clean_staging().await;
            let pending = self.pending_operations().await?;
            let states = self.pending_states().await;
            self.trace(
                live,
                "round",
                json!({
                    "round": rounds,
                    "round_ms": round_started.elapsed().as_millis() as u64,
                    "dispatched": stats.dispatched,
                    "completed": stats.completed,
                    "pending": pending,
                    "next_wake_in_ms": next.map(|due| due - now_ms()),
                    "operations": states,
                }),
            );
            if let Some(ids) = &mut wanted {
                let (ended, _) = self.settled(ids).await;
                let ended: std::collections::HashSet<_> = ended.into_iter().collect();
                ids.retain(|id| !ended.contains(id));
            }
            if pending == 0 || wanted.as_ref().is_some_and(Vec::is_empty) {
                return Ok(rounds);
            }
            let wait = next.map_or(1000, |due| due.saturating_sub(now_ms()).clamp(200, 5000));
            live.wait_for_input(tokio::time::sleep(Duration::from_millis(wait as u64)))
                .await?;
        }
    }

    /// One bounded piece of background work, so the caller can handle other
    /// commands in between: every interrupted trash or restore job advances
    /// by one item, then one scheduler round dispatches what is ready.
    /// Uploads keep running in TDLib between steps.
    pub async fn step(&self, live: &mut LiveSession) -> Result<StepReport, VaultError> {
        let result = self.step_inner(live).await;
        self.end_upload_bars(live).await;
        if let Err(error) = &result {
            self.trace(live, "step_error", json!({ "error": error.to_string() }));
        }
        result
    }

    /// Takes off the bar the files in parts no longer being sent.
    async fn end_upload_bars(&self, live: &mut LiveSession) {
        use gramvault_catalog::outbox::OperationState as S;
        for id in live.upload_frames() {
            let sending = self
                .handle()
                .operation(self.vault(), id)
                .await
                .is_ok_and(|op| matches!(op.state, S::DataSending | S::DataUnknown));
            if !sending {
                live.end_upload_frame(id);
            }
        }
    }

    /// Removes the staged copies nothing needs any more (see
    /// `UploadService::clean_staging`). Returns how many operations gave
    /// space back.
    pub async fn clean_staging(&self) -> u64 {
        match self.uploads() {
            Ok(uploads) => uploads.clean_staging().await,
            Err(_) => 0,
        }
    }

    /// A trace line that needs no session (used while the session is lent
    /// to the transport), to locate where a step spends its time.
    fn mark(&self, event: &str) {
        let line = format!("{}\n", json!({ "t_ms": now_ms(), "event": event }));
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.paths.logs.join("vault-trace.jsonl"))
            .and_then(|mut file| std::io::Write::write_all(&mut file, line.as_bytes()));
    }

    async fn step_inner(&self, live: &mut LiveSession) -> Result<StepReport, VaultError> {
        self.mark("step_begin");
        // What an interrupted round left is removed before anything waits
        // for room.
        self.clean_staging().await;
        let runner = crate::usecases::JobRunner::new(self.handle(), self.vault());
        for job in self.resumable_jobs().await? {
            runner.advance(job).await?;
        }
        let round_started = Instant::now();
        let (next, stats, cut) = {
            let docs = self.queue_documents(live).await?;
            self.mark("step_authorized");
            self.uploads()?.settle_closed(&docs).await;
            let mut scheduler = Scheduler::new(
                self.uploads()?,
                self.handle(),
                &docs,
                Arc::new(SystemClock),
                Limits::default(),
                RetryPolicy::default(),
            );
            scheduler.rebuild().await?;
            self.mark("step_round_start");
            let cut = scheduler.run_for(now_ms(), ROUND).await?;
            self.mark("step_round_done");
            (scheduler.next_wake(), scheduler.stats(), cut)
        };
        let deletions = self.delete_purged(live).await?;
        let pending = self.pending_operations().await?
            + self.resumable_jobs().await?.len() as u64
            + deletions;
        self.settle_imports().await?;
        let cleaned = self.clean_staging().await;
        self.trace(
            live,
            "step",
            json!({
                "round_ms": round_started.elapsed().as_millis() as u64,
                "dispatched": stats.dispatched,
                "completed": stats.completed,
                "pending": pending,
                "cleaned": cleaned,
            }),
        );
        let wait = next.map_or(1000, |due| due.saturating_sub(now_ms()).clamp(200, 5000));
        let wait = match cut {
            true => ROUND_PAUSE,
            false => Duration::from_millis(wait as u64),
        };
        Ok(StepReport {
            pending,
            completed: stats.completed,
            wait,
        })
    }

    /// Closes the deletions of purged content and, when the user chose so,
    /// deletes its data documents from the channel, a few per step.
    /// Content kept on the channel needs no connection. Returns how many
    /// are still waiting; the queue survives restarts.
    async fn delete_purged(&self, live: &mut LiveSession) -> Result<u64, VaultError> {
        const BATCH: u16 = 20;
        let mut queue = self.handle().pending_deletions(self.vault(), BATCH).await?;
        if queue.is_empty() {
            return Ok(0);
        }
        let mut deleted = 0;
        let mut removed = 0u64;
        for item in queue.iter().filter(|item| !item.delete_remote) {
            self.handle()
                .close_deletion(self.vault(), item.message_id, false)
                .await?;
            deleted += 1;
        }
        queue.retain(|item| item.delete_remote);
        if queue.is_empty() || live.session().connection() != Connection::Ready {
            if deleted > 0 {
                self.trace(
                    live,
                    "purged_documents",
                    json!({ "closed": deleted, "removed": 0 }),
                );
            }
            return Ok(queue.len() as u64);
        }
        let docs = match self.queue_documents(live).await {
            Err(VaultError::NoConnection) => return Ok(queue.len() as u64),
            docs => docs?,
        };
        for item in &queue {
            let (Some(chat_id), Some(message_id)) = (
                ChatId::new(item.chat_id),
                gramvault_protocol::scalars::MessageId::new(item.message_id),
            ) else {
                self.handle()
                    .close_deletion(self.vault(), item.message_id, false)
                    .await?;
                continue;
            };
            let gone = docs
                .delete_data(
                    RemoteLocator {
                        chat_id,
                        message_id,
                    },
                    item.size,
                )
                .await;
            match gone {
                Ok(done) => {
                    self.handle()
                        .close_deletion(self.vault(), item.message_id, done)
                        .await?;
                    deleted += 1;
                    removed += u64::from(done);
                }
                // Transient: try again at a later step.
                Err(_) => break,
            }
        }
        drop(docs);
        let left = self
            .handle()
            .pending_deletions(self.vault(), BATCH)
            .await?
            .len() as u64;
        if deleted > 0 {
            self.trace(
                live,
                "purged_documents",
                // `removed` were deleted from the channel; the others were
                // kept by choice, already gone or not ours, and left alone.
                json!({ "closed": deleted, "removed": removed, "left": left }),
            );
        }
        Ok(left)
    }

    fn downloads(&self) -> Result<DownloadService, VaultError> {
        let area = DownloadArea::open(&self.paths.cache)?;
        let wait = !self.background.get();
        let downloads = DownloadService::new(self.handle(), self.vault(), area).with_works(
            self.disk.clone().waiting(wait),
            self.attempts.clone(),
            self.export_checks.clone().waiting(wait),
            self.rebuilt_in.clone(),
        );
        Ok(match &self.archive_key {
            Some(key) => downloads.with_archive_key(key.clone()),
            None => downloads,
        })
    }

    /// Deletes the open-copies folder of earlier versions: files are now
    /// opened from the downloads folder. A copy still held by an application
    /// stays until a later opening of the archive.
    /// Empties the download work area: run when the archive opens, before
    /// any download starts.
    fn clear_download_area(&self) {
        if let Ok(area) = DownloadArea::open(&self.paths.cache) {
            let _ = area.clear();
        }
    }

    fn remove_retired_open_copies(&self) {
        let folder = self.paths.retired_open_copies();
        match std::fs::symlink_metadata(&folder) {
            Ok(meta) if meta.is_dir() && !crate::transfers::is_link(&meta) => {
                let _ = std::fs::remove_dir_all(&folder);
            }
            _ => {}
        }
    }

    pub async fn checkpoint(&self, live: &mut LiveSession) -> Result<Value, VaultError> {
        // Parts are sent from disk: TdDocuments only sends checkpoint parts
        // located below the vault staging directory.
        let work = self
            .paths
            .staging
            .join(format!("checkpoint-work-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&work).map_err(|_| VaultError::Io)?;
        let report = {
            let docs = self.documents(live).await?;
            create_checkpoint(
                &self.handle(),
                self.vault(),
                &docs,
                &work,
                &CheckpointOptions {
                    key: self.archive_key.clone(),
                    ..CheckpointOptions::default()
                },
            )
            .await
        };
        let _ = std::fs::remove_dir_all(&work);
        Ok(checkpoint_json(&report?))
    }

    /// The automatic checkpoint, published by [`Self::step_checkpoint`] one
    /// document at a time so that the session keeps serving commands.
    pub async fn begin_checkpoint(
        &self,
        live: &mut LiveSession,
    ) -> Result<CheckpointJob, VaultError> {
        // One at a time: whatever is here was left by a stopped one.
        let work = self.paths.staging.join("checkpoint-job");
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).map_err(|_| VaultError::Io)?;
        // The write authority first, as for a checkpoint on command.
        drop(self.documents(live).await?);
        let options = CheckpointOptions {
            key: self.archive_key.clone(),
            ..CheckpointOptions::default()
        };
        Ok(CheckpointJob::prepare(&self.handle(), self.vault(), &work, &options).await?)
    }

    pub async fn step_checkpoint(
        &self,
        live: &mut LiveSession,
        job: &mut CheckpointJob,
    ) -> Result<CheckpointStep, VaultError> {
        // A fork found meanwhile: the root of the losing side is never sent.
        if self.handle().vault(self.vault()).await?.read_only.is_some() {
            return Err(VaultError::Pending);
        }
        let docs = self.documents(live).await?;
        Ok(job.step(&self.handle(), &docs).await?)
    }

    pub async fn abandon_checkpoint(&self, job: &mut CheckpointJob) {
        job.abandon(&self.handle()).await;
    }

    /// Deletes superseded checkpoints from the channel, keeping the two
    /// newest complete ones (#65). Asked only when the user turned the
    /// cleanup on in Settings; the trace records what was deleted.
    pub async fn prune_checkpoints(&self, live: &mut LiveSession) -> Result<Value, VaultError> {
        let work = self
            .paths
            .staging
            .join(format!("checkpoint-prune-{}", uuid::Uuid::new_v4()));
        let report = {
            let docs = self.documents(live).await?;
            crate::recovery::prune_checkpoints(
                &self.handle(),
                &self.seed,
                &docs,
                &work,
                self.archive_key.as_deref(),
            )
            .await
        };
        let _ = std::fs::remove_dir_all(&work);
        let report = json!(report?);
        self.trace(live, "checkpoints_pruned", report.clone());
        Ok(report)
    }

    /// The confirmed head and the newest complete checkpoint (seq and date),
    /// for Settings and for automatic checkpoints. Local read only.
    pub async fn checkpoint_status(&self) -> Result<Value, VaultError> {
        let head = self.handle().vault(self.vault()).await?.head_seq;
        let complete: Vec<_> = self
            .handle()
            .checkpoints(self.vault())
            .await?
            .into_iter()
            .filter(|c| c.state == "complete")
            .collect();
        // #65: complete checkpoints beyond the two the cleanup keeps.
        let superseded = complete
            .len()
            .saturating_sub(crate::recovery::KEEP_CHECKPOINTS);
        let last = newest(complete);
        let since = head.saturating_sub(last.as_ref().map_or(0, |c| c.seq));
        // #65: how large a checkpoint made now would be, and the frequency
        // that size calls for; Settings shows it when above the slider.
        let estimated = self.handle().checkpoint_estimate(self.vault()).await?;
        Ok(json!({
            "head_seq": head,
            "last_seq": last.as_ref().map(|c| c.seq),
            "last_at": last.as_ref().map(|c| c.created_at.as_str().to_owned()),
            "since": since,
            "estimated_bytes": estimated,
            "balanced_every": crate::driver::balanced_checkpoint_every(estimated),
            "superseded": superseded,
        }))
    }

    /// Confirmed changes since the newest complete checkpoint (since the
    /// bootstrap when there is none), and the balanced frequency for the
    /// size of this archive (#65).
    pub async fn changes_since_checkpoint(&self) -> Result<(u64, u64), VaultError> {
        let status = self.checkpoint_status().await?;
        let read = |key: &str| status[key].as_u64().unwrap_or(0);
        Ok((read("since"), read("balanced_every")))
    }

    /// Restores the newest complete checkpoint into a scratch catalog and
    /// compares it with the live catalog. The live catalog is not modified.
    pub async fn verify_restore(&self, live: &mut LiveSession) -> Result<Value, VaultError> {
        let _rebuild = live.rebuild_progress().scope();
        let root = self
            .handle()
            .checkpoints(self.vault())
            .await?
            .into_iter()
            .filter(|c| c.state == "complete")
            .max_by_key(|c| c.seq)
            .and_then(|c| c.root)
            .and_then(|message| locator(self.seed.chat_id, message.get()))
            .ok_or(VaultError::NoCheckpoint)?;
        // The real traffic of the check (#65), from TDLib's own counters.
        let network_before = live.network_totals().await;
        let started = Instant::now();
        let mut restored_in = None;
        let result = match restore_scratch(
            live,
            &self.paths,
            &self.seed,
            &[root],
            self.archive_key.clone(),
            "restore-check",
            RestoreFrom::Open(self),
        )
        .await
        {
            Ok(scratch) => {
                restored_in = Some(started.elapsed());
                let mut report = restore_json(&scratch.report);
                let compared = self.compare(&scratch.catalog.handle(), &scratch.dir).await;
                let closed = close_catalog(live, scratch.catalog).await;
                let _ = std::fs::remove_dir_all(&scratch.dir);
                match (compared, closed) {
                    (Ok(compared), Ok(())) => {
                        report["comparison"] = compared;
                        Ok(report)
                    }
                    (Err(error), _) | (_, Err(error)) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        // Timing for the checkpoint cadence (#27): reading the checkpoint and
        // downloading each later event dominate. Counts only, no content.
        let mut detail = match &result {
            Ok(report) => json!({
                "replay_applied": report["replay_applied"],
                "head_seq": report["head_seq"],
                "source": report["source"],
            }),
            Err(error) => json!({ "error": error.to_string() }),
        };
        detail["elapsed_ms"] = json!(started.elapsed().as_millis());
        detail["restore_ms"] = json!(restored_in.map(|d| d.as_millis()));
        if let (Some((sent, received)), Some((sent_after, received_after))) =
            (network_before, live.network_totals().await)
        {
            detail["sent_bytes"] = json!(sent_after.saturating_sub(sent));
            detail["received_bytes"] = json!(received_after.saturating_sub(received));
        }
        self.trace(live, "restore_check", detail);
        result
    }

    /// Same head and same active tree, compared as snapshot hashes.
    async fn compare(&self, target: &CatalogHandle, scratch: &Path) -> Result<Value, VaultError> {
        let live_record = self.handle().vault(self.vault()).await?;
        let restored = target.vault(self.vault()).await?;
        let mut hashes = Vec::new();
        for (name, handle) in [("live", self.handle()), ("restored", target.clone())] {
            let out = scratch.join(format!("{name}.jsonl"));
            handle
                .export_snapshot(self.vault(), None, out.clone())
                .await?;
            let bytes = std::fs::read(&out).map_err(|_| VaultError::Io)?;
            hashes.push(hex(&Sha256::digest(&bytes)));
        }
        Ok(json!({
            "same_head": live_record.head_seq == restored.head_seq
                && live_record.head_hash == restored.head_hash,
            "same_tree": hashes[0] == hashes[1],
            "live_head_seq": live_record.head_seq,
            "restored_head_seq": restored.head_seq,
        }))
    }

    /// Checks the channel and reports in counts; `reason` (startup,
    /// reconnect, command) goes to the vault trace with the counts.
    pub async fn reconcile(
        &self,
        live: &mut LiveSession,
        copy_checks: u64,
        reason: &str,
        wait: bool,
    ) -> Result<Value, VaultError> {
        let started = Instant::now();
        let outcome = self.reconcile_report(live, copy_checks, wait).await;
        let mut detail = match &outcome {
            Ok(report) => report.clone(),
            Err(error) => json!({ "error": error.to_string() }),
        };
        detail["reason"] = json!(reason);
        detail["elapsed_ms"] = json!(started.elapsed().as_millis());
        self.trace(live, "channel_check", detail);
        outcome
    }

    /// Checks up to `limit` remote copies whose availability is unknown, with
    /// no history scan: the background sweep after the startup check.
    /// Returns how many were checked and how many are still unknown.
    pub async fn check_unknown_copies(
        &self,
        live: &mut LiveSession,
        limit: u64,
    ) -> Result<(u64, u64), VaultError> {
        let chat = ChatId::new(self.seed.chat_id).ok_or(VaultError::Io)?;
        let checked = {
            let docs = self.documents(live).await?;
            Reconciler::new(self.handle(), chat, self.uploads()?)
                .check_copies(&docs, limit)
                .await?
        };
        let unknown = self
            .handle()
            .recovery_counts(self.vault())
            .await?
            .copies_unknown;
        Ok((checked, unknown))
    }

    /// An archive check (#124) and the folder for what it compares.
    pub(crate) fn begin_archive_check(
        &self,
        scope: CheckScope,
    ) -> Result<(ArchiveCheck, PathBuf), VaultError> {
        let chat = ChatId::new(self.seed.chat_id).ok_or(VaultError::Io)?;
        let work = work_dir(&self.paths, "check")?;
        Ok((
            ArchiveCheck::new(self.handle(), self.vault(), chat, scope),
            work,
        ))
    }

    pub(crate) async fn step_archive_check(
        &self,
        live: &mut LiveSession,
        job: &mut ArchiveCheck,
        work: &Path,
    ) -> Result<CheckStep, VaultError> {
        let docs = self.documents(live).await?.without_waiting();
        Ok(job.step(&docs, work).await?)
    }

    /// Stops the download of a check. What is here of it stays when it only
    /// makes room for the user's own transfers.
    pub(crate) async fn stop_check_download(&self, live: &mut LiveSession, pause: bool) {
        crate::transfers::abandon_check(live, &self.paths.staging, pause).await;
    }

    /// What the archive checks know, for the window.
    pub async fn check_status(&self) -> Result<Value, VaultError> {
        let status = self.handle().check_status(self.vault()).await?;
        let mut value = serde_json::to_value(&status).map_err(|_| VaultError::Io)?;
        if let Some(run) = &status.catalog {
            value["catalog"]["detail"] =
                serde_json::from_str(&run.detail).unwrap_or_else(|_| json!({}));
        }
        value["vault_id"] = json!(self.vault().as_uuid());
        Ok(value)
    }

    /// When the last quick check ended, in Unix seconds.
    pub(crate) async fn last_presence_check(&self) -> Result<Option<i64>, VaultError> {
        Ok(self
            .handle()
            .check_run(self.vault(), gramvault_catalog::checks::CheckKind::Presence)
            .await?
            .and_then(|run| run.finished_unix))
    }

    /// Looks into one document said to be deleted by another device: true
    /// when it is one of this archive and the channel no longer has it. An
    /// error is no answer: ask again.
    pub(crate) async fn note_deleted(
        &self,
        live: &mut LiveSession,
        (chat, message): (i64, i64),
    ) -> Result<bool, VaultError> {
        let (true, Some(gone)) = (chat == self.seed.chat_id, locator(chat, message)) else {
            return Ok(false);
        };
        let known = (self.handle())
            .stored_documents(self.vault(), message - 1..message, None, false, 1)
            .await?;
        if known.is_empty() {
            return Ok(false);
        }
        let docs = self.documents(live).await?;
        let found = docs
            .document_positions(gone.chat_id, Some(gone.message_id), 50)
            .await
            .map_err(RecoveryError::from)?;
        if found.total == 0 {
            return Err(RecoveryError::Unavailable.into());
        }
        if found.messages.first() == Some(&gone.message_id) {
            return Ok(false);
        }
        Ok(
            Reconciler::new(self.handle(), gone.chat_id, self.uploads()?)
                .apply_deletion(gone, true, false)
                .await?,
        )
    }

    async fn reconcile_report(
        &self,
        live: &mut LiveSession,
        copy_checks: u64,
        wait: bool,
    ) -> Result<Value, VaultError> {
        let chat = ChatId::new(self.seed.chat_id).ok_or(VaultError::Io)?;
        let work = work_dir(&self.paths, "reconcile")?;
        let report = {
            let mut docs = self.documents(live).await?;
            if !wait {
                docs = docs.without_waiting_to_verify();
            }
            Reconciler::new(self.handle(), chat, self.uploads()?)
                .reconcile(&docs, &work, copy_checks)
                .await
        };
        let _ = std::fs::remove_dir_all(&work);
        let report = report?;
        Ok(json!({
            // The window shows a check only while its archive is open (UI-04).
            "vault_id": self.vault().as_uuid(),
            "access": format!("{:?}", report.access),
            "head_seq": report.head_seq,
            "read_only": report.read_only.map(|reason| format!("{reason:?}")),
            "scan": report.scan.map(|scan| format!("{scan:?}")),
            "replay_applied": report.replay.applied,
            "replay_already_applied": report.replay.already_applied,
            "replay_set_aside": report.replay.set_aside,
            "resolved_operations": report.resolved_operations,
            "still_ambiguous": report.still_ambiguous,
            "copies_recorded": report.copies_recorded,
            "copies_checked": report.copies_checked,
            "copies_available": report.counts.copies_available,
            "copies_unknown": report.counts.copies_unknown,
            "copies_missing": report.counts.copies_missing,
            "copies_inaccessible": report.counts.copies_inaccessible,
            "blobs": report.counts.blobs,
            "pending_operations": report.counts.pending_operations,
            "orphan_data": report.counts.orphan_data,
            "unresolved_events": report.counts.unresolved_events,
        }))
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::precondition_cause;
    use gramvault_domain::{DomainError, NodeId, errors::ConflictReason};

    #[test]
    fn precondition_failures_name_their_exact_cause() {
        let node = NodeId::new_random();
        assert_eq!(
            precondition_cause(&DomainError::MissingParent { parent: node }),
            "missing"
        );
        assert_eq!(precondition_cause(&DomainError::Cycle { node }), "cycle");
        assert_eq!(
            precondition_cause(&DomainError::Conflict {
                node: Some(node),
                reason: ConflictReason::TrashedNode
            }),
            "in_trash"
        );
        assert_eq!(
            precondition_cause(&DomainError::RemoteUnavailable),
            "folder_changed"
        );
    }
}

/// The checkpoint of the latest state and, among those of the same state, the
/// one made last: a new one with no change in between moves the date.
fn newest(checkpoints: Vec<CheckpointRecord>) -> Option<CheckpointRecord> {
    checkpoints
        .into_iter()
        .max_by(|a, b| (a.seq, a.created_at.as_str()).cmp(&(b.seq, b.created_at.as_str())))
}

/// What a completed checkpoint reports to the window.
pub(crate) fn checkpoint_json(report: &CheckpointReport) -> Value {
    json!({
        "seq": report.seq,
        "parts": report.parts,
        "bytes": report.bytes,
        "root_message_id": report.root.message_id.get(),
    })
}

#[cfg(test)]
mod newest_tests {
    use super::{CheckpointRecord, newest};
    use gramvault_domain::{CheckpointId, Hash256};
    use gramvault_protocol::scalars::Timestamp;

    fn record(seq: u64, at: &str) -> CheckpointRecord {
        CheckpointRecord {
            checkpoint_id: CheckpointId::new_random(),
            seq,
            head_hash: Hash256::from_bytes([0; 32]),
            root: None,
            state: "complete".into(),
            created_at: Timestamp::parse(at).unwrap(),
        }
    }

    #[test]
    fn a_checkpoint_of_the_same_state_shows_the_later_date() {
        let early = record(7, "2026-12-24T14:30:00Z");
        let late = record(7, "2026-12-25T10:53:00Z");
        let older_state = record(6, "2026-12-26T00:00:00Z");
        for order in [
            vec![late.clone(), early.clone(), older_state.clone()],
            vec![older_state, early, late.clone()],
        ] {
            assert_eq!(newest(order).unwrap().checkpoint_id, late.checkpoint_id);
        }
        assert!(newest(Vec::new()).is_none());
    }
}
