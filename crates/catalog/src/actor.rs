use crate::apply::{self, ApplyOutcome, ConfirmedEvent};
use crate::outbox::{
    self, Intention, OperationSnapshot, OperationUpdate, PendingPage, ProgressUpdate,
};
use crate::{
    CatalogError,
    checkpoint::{self, CheckpointRecord, CheckpointSnapshot},
    connection,
    content::{self, ContentRef, CopyToCheck, RecoveryCounts},
    downloads::{self, DownloadChange, DownloadJob},
    export::{self, SnapshotInfo},
    history::{self, MarkerType, Observation, ScanPage, ScanState, Validation},
    jobs::{self, DiscoveredItem, Job, JobItem, JobItemUpdate, JobState, NewJob},
    migrations,
    queries::{
        self, CatalogInfo, CatalogPage, CheckpointInfo, NavigationState, PageCursor,
        RemoteAvailability, VaultRecord, ancestors::Breadcrumb, children::ChildrenQuery,
        search::SearchQuery,
    },
    transactions::{self, FileMetadata, VaultSeed},
};
use gramvault_domain::{
    commands::{Command, ValidatedCommand},
    *,
};
use gramvault_platform::lock::WriterLock;
use gramvault_protocol::crypto::ArchiveKey;
use gramvault_protocol::scalars::{MessageId, RemoteLocator, Timestamp};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone)]
pub struct CatalogOptions {
    pub path: PathBuf,
    pub backups: PathBuf,
    pub queue_capacity: usize,
    pub busy_timeout: Duration,
    pub backup_timeout: Duration,
    pub min_free_disk_bytes: u64,
}
impl CatalogOptions {
    pub fn new(path: PathBuf, backups: PathBuf) -> Self {
        Self {
            path,
            backups,
            queue_capacity: 64,
            busy_timeout: Duration::from_secs(5),
            backup_timeout: Duration::from_secs(60),
            min_free_disk_bytes: 1024 * 1024 * 1024,
        }
    }
    fn validate(&self) -> Result<(), CatalogError> {
        if !self.path.is_absolute()
            || !self.backups.is_absolute()
            || !(1..=1024).contains(&self.queue_capacity)
            || self.busy_timeout.is_zero()
            || self.busy_timeout > Duration::from_secs(30)
            || self.backup_timeout.is_zero()
            || self.backup_timeout > Duration::from_secs(3600)
        {
            return Err(CatalogError::InvalidOptions);
        }
        Ok(())
    }
}
type Reply<T> = oneshot::Sender<Result<T, CatalogError>>;
enum Request {
    Info(Reply<CatalogInfo>),
    Integrity(Reply<()>),
    Check(VaultId, Reply<crate::fsck::CheckReport>),
    Space(VaultId, u16, Reply<crate::fsck::SpaceReport>),
    Checkpoint(Reply<CheckpointInfo>),
    Vault(VaultId, Reply<VaultRecord>),
    Node(VaultId, NodeId, Reply<Option<Node>>),
    Seed(VaultSeed, Reply<()>),
    Directory(VaultId, NodeId, NodeId, LogicalName, Reply<()>),
    File(FileMetadata, Reply<()>),
    Validate(Command, Reply<ValidatedCommand>),
    Children(ChildrenQuery, Option<PageCursor>, Reply<CatalogPage>),
    Search(SearchQuery, Option<PageCursor>, Reply<CatalogPage>),
    Breadcrumb(VaultId, NodeId, Reply<Breadcrumb>),
    Enqueue(Intention, Timestamp, Reply<OperationSnapshot>),
    Operation(VaultId, OperationId, Reply<OperationSnapshot>),
    OperationChange(OperationUpdate, Reply<OperationSnapshot>),
    Progress(ProgressUpdate, Reply<()>),
    Pending(VaultId, Option<OperationId>, u16, Reply<PendingPage>),
    PendingClaims(VaultId, Reply<Vec<crate::outbox::PendingClaim>>),
    RecentClosed(VaultId, u16, Reply<Vec<crate::outbox::OperationSummary>>),
    BlockingSends(VaultId, Reply<Vec<OperationId>>),
    Unlock(VaultId, Arc<ArchiveKey>, Reply<()>),
    Apply(VaultId, ConfirmedEvent, Reply<ApplyOutcome>),
    ResumeReplay(VaultId, Reply<Option<ApplyOutcome>>),
    Reserve(VaultId, Timestamp, Reply<Option<OperationSnapshot>>),
    NodeContent(VaultId, NodeId, Reply<ContentRef>),
    VersionContent(VaultId, NodeId, VersionId, Reply<ContentRef>),
    CurrentVersion(VaultId, NodeId, Reply<Option<VersionId>>),
    DownloadChange(VaultId, DownloadChange, Reply<usize>),
    Downloads(VaultId, bool, u16, Reply<Vec<DownloadJob>>),
    DownloadCount(VaultId, Reply<u64>),
    BlobContent(VaultId, BlobId, Reply<ContentRef>),
    MarkRemote(
        VaultId,
        RemoteLocator,
        RemoteAvailability,
        Timestamp,
        Reply<()>,
    ),
    CreateJob(VaultId, NewJob, Reply<Job>),
    GetJob(VaultId, JobId, Reply<Job>),
    ActiveJobs(VaultId, Reply<Vec<Job>>),
    LastTrash(VaultId, NodeId, Reply<Option<Job>>),
    JobItems(VaultId, JobId, Reply<Vec<JobItem>>),
    UpdateJobItem(JobItemUpdate, Reply<()>),
    SetJobState(VaultId, JobId, JobState, Option<String>, Reply<Job>),
    ActiveSubtree(VaultId, NodeId, Reply<Vec<NodeId>>),
    PurgePlan(
        VaultId,
        Option<Vec<NodeId>>,
        Reply<Vec<(NodeId, gramvault_domain::Revision)>>,
    ),
    PendingDeletions(VaultId, u16, Reply<Vec<crate::outbox::RemoteDeletion>>),
    CloseDeletion(VaultId, i64, bool, Reply<()>),
    Snapshot(VaultId, Option<NodeId>, PathBuf, Reply<SnapshotInfo>),
    AppendJobItems(VaultId, JobId, Vec<DiscoveredItem>, Reply<usize>),
    ScanStateGet(VaultId, Reply<Option<ScanState>>),
    ScanBegin(VaultId, Option<MessageId>, Reply<ScanState>),
    ScanPage(ScanPage, Reply<ScanState>),
    Observations(
        VaultId,
        MarkerType,
        Option<Validation>,
        i64,
        u16,
        Reply<Vec<Observation>>,
    ),
    SetValidation(VaultId, RemoteLocator, Validation, Reply<()>),
    SettleRegisteredEvents(VaultId, Reply<u64>),
    CountObservations(VaultId, MarkerType, Option<Validation>, Reply<u64>),
    ForkLost(VaultId, Reply<bool>),
    QueuedByKind(VaultId, Reply<Vec<(String, u64)>>),
    CollectLeftOut(VaultId, Reply<Vec<crate::left_out::LeftOut>>),
    RecordLeftOut(VaultId, Vec<crate::left_out::LeftOut>, String, Reply<()>),
    LeftOutCount(VaultId, Reply<u64>),
    ListLeftOut(VaultId, String, Reply<crate::left_out::LeftOutList>),
    RemoveLeftOut(VaultId, Vec<OperationId>, Reply<u64>),
    CopiesToCheck(
        VaultId,
        RemoteAvailability,
        i64,
        u16,
        Reply<Vec<CopyToCheck>>,
    ),
    RecoveryCounts(VaultId, Reply<RecoveryCounts>),
    Documents(
        VaultId,
        std::ops::Range<i64>,
        Option<String>,
        bool,
        u16,
        Reply<Vec<crate::checks::StoredDocument>>,
    ),
    NewestDocument(VaultId, Reply<i64>),
    MarkSeen(VaultId, Vec<RemoteLocator>, Timestamp, Reply<()>),
    RecordContent(VaultId, RemoteLocator, bool, Timestamp, Reply<()>),
    BeginCheck(VaultId, crate::checks::CheckKind, Timestamp, Reply<()>),
    FinishCheck(
        VaultId,
        crate::checks::CheckKind,
        (String, i64),
        Timestamp,
        String,
        Reply<()>,
    ),
    CheckRun(
        VaultId,
        crate::checks::CheckKind,
        Reply<Option<crate::checks::CheckRun>>,
    ),
    CheckStatus(VaultId, Reply<crate::checks::CheckStatus>),
    RecordDuplicateCopies(VaultId, Reply<u64>),
    CheckpointRecords(VaultId, PathBuf, Reply<CheckpointSnapshot>),
    RestoreCheckpoint(Box<VaultSeed>, u64, Hash256, PathBuf, Reply<()>),
    RecordCheckpoint(VaultId, CheckpointRecord, Reply<()>),
    KeepCheckpoints(VaultId, Vec<CheckpointRecord>, u64, Reply<u64>),
    Checkpoints(VaultId, Reply<Vec<CheckpointRecord>>),
    CheckpointEstimate(VaultId, Reply<u64>),
    ForgetCheckpoint(VaultId, CheckpointId, Reply<bool>),
    Wake,
    #[cfg(test)]
    Barrier(
        std::sync::mpsc::SyncSender<()>,
        std::sync::mpsc::Receiver<()>,
    ),
}
#[derive(Clone)]
pub struct CatalogHandle {
    sender: mpsc::Sender<Request>,
    stop: Arc<AtomicBool>,
}
impl CatalogHandle {
    /// Gives the catalog the key of an encrypted archive (#90), checked
    /// against the recipient fingerprint it keeps. Until then its events
    /// are neither frozen nor applied ([`CatalogError::Locked`]). The key
    /// stays in memory, never in the catalog.
    pub async fn unlock(&self, vault: VaultId, key: Arc<ArchiveKey>) -> Result<(), CatalogError> {
        self.call(|r| Request::Unlock(vault, key, r)).await
    }
    pub async fn apply_confirmed(
        &self,
        vault: VaultId,
        document: ConfirmedEvent,
    ) -> Result<ApplyOutcome, CatalogError> {
        self.call(|r| Request::Apply(vault, document, r)).await
    }
    pub async fn resume_replay(
        &self,
        vault: VaultId,
    ) -> Result<Option<ApplyOutcome>, CatalogError> {
        self.call(|r| Request::ResumeReplay(vault, r)).await
    }
    pub async fn reserve_event(
        &self,
        vault: VaultId,
        now: Timestamp,
    ) -> Result<Option<OperationSnapshot>, CatalogError> {
        self.call(|r| Request::Reserve(vault, now, r)).await
    }
    pub async fn enqueue(
        &self,
        intention: Intention,
        created_at: Timestamp,
    ) -> Result<OperationSnapshot, CatalogError> {
        self.call(|r| Request::Enqueue(intention, created_at, r))
            .await
    }
    pub async fn operation(
        &self,
        vault: VaultId,
        id: OperationId,
    ) -> Result<OperationSnapshot, CatalogError> {
        self.call(|r| Request::Operation(vault, id, r)).await
    }
    pub async fn update_operation(
        &self,
        update: OperationUpdate,
    ) -> Result<OperationSnapshot, CatalogError> {
        self.call(|r| Request::OperationChange(update, r)).await
    }
    pub async fn update_progress(&self, update: ProgressUpdate) -> Result<(), CatalogError> {
        self.call(|r| Request::Progress(update, r)).await
    }
    pub async fn pending_operations(
        &self,
        vault: VaultId,
        after: Option<OperationId>,
        limit: u16,
    ) -> Result<PendingPage, CatalogError> {
        self.call(|r| Request::Pending(vault, after, limit, r))
            .await
    }
    /// The node and the name each unconfirmed operation holds, in one call.
    pub async fn pending_claims(
        &self,
        vault: VaultId,
    ) -> Result<Vec<crate::outbox::PendingClaim>, CatalogError> {
        self.call(|r| Request::PendingClaims(vault, r)).await
    }
    /// The latest closed operations, newest first.
    pub async fn recent_operations(
        &self,
        vault: VaultId,
        limit: u16,
    ) -> Result<Vec<crate::outbox::OperationSummary>, CatalogError> {
        self.call(|r| Request::RecentClosed(vault, limit, r)).await
    }
    /// Cancelled uploads that keep another one of the same content waiting.
    pub async fn blocking_sends(&self, vault: VaultId) -> Result<Vec<OperationId>, CatalogError> {
        self.call(|r| Request::BlockingSends(vault, r)).await
    }
    pub async fn node_content(
        &self,
        vault: VaultId,
        node: NodeId,
    ) -> Result<ContentRef, CatalogError> {
        self.call(|r| Request::NodeContent(vault, node, r)).await
    }
    /// The content of one version of `node`, current or not (#115).
    pub async fn version_content(
        &self,
        vault: VaultId,
        node: NodeId,
        version: VersionId,
    ) -> Result<ContentRef, CatalogError> {
        self.call(|r| Request::VersionContent(vault, node, version, r))
            .await
    }
    pub async fn current_version(
        &self,
        vault: VaultId,
        node: NodeId,
    ) -> Result<Option<VersionId>, CatalogError> {
        self.call(|r| Request::CurrentVersion(vault, node, r)).await
    }
    pub async fn blob_content(
        &self,
        vault: VaultId,
        blob: BlobId,
    ) -> Result<ContentRef, CatalogError> {
        self.call(|r| Request::BlobContent(vault, blob, r)).await
    }
    pub async fn mark_remote(
        &self,
        vault: VaultId,
        locator: RemoteLocator,
        state: RemoteAvailability,
        checked_at: Timestamp,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::MarkRemote(vault, locator, state, checked_at, r))
            .await
    }
    pub async fn create_job(&self, vault: VaultId, job: NewJob) -> Result<Job, CatalogError> {
        self.call(|r| Request::CreateJob(vault, job, r)).await
    }

    pub async fn change_download(
        &self,
        vault: VaultId,
        change: DownloadChange,
    ) -> Result<usize, CatalogError> {
        self.call(|r| Request::DownloadChange(vault, change, r))
            .await
    }

    pub async fn downloads(
        &self,
        vault: VaultId,
        active: bool,
        limit: u16,
    ) -> Result<Vec<DownloadJob>, CatalogError> {
        self.call(|r| Request::Downloads(vault, active, limit, r))
            .await
    }

    pub async fn download_count(&self, vault: VaultId) -> Result<u64, CatalogError> {
        self.call(|r| Request::DownloadCount(vault, r)).await
    }
    pub async fn job(&self, vault: VaultId, job: JobId) -> Result<Job, CatalogError> {
        self.call(|r| Request::GetJob(vault, job, r)).await
    }
    pub async fn active_jobs(&self, vault: VaultId) -> Result<Vec<Job>, CatalogError> {
        self.call(|r| Request::ActiveJobs(vault, r)).await
    }
    pub async fn last_trash_job(
        &self,
        vault: VaultId,
        root: NodeId,
    ) -> Result<Option<Job>, CatalogError> {
        self.call(|r| Request::LastTrash(vault, root, r)).await
    }
    pub async fn job_items(
        &self,
        vault: VaultId,
        job: JobId,
    ) -> Result<Vec<JobItem>, CatalogError> {
        self.call(|r| Request::JobItems(vault, job, r)).await
    }
    pub async fn update_job_item(&self, update: JobItemUpdate) -> Result<(), CatalogError> {
        self.call(|r| Request::UpdateJobItem(update, r)).await
    }
    pub async fn set_job_state(
        &self,
        vault: VaultId,
        job: JobId,
        state: JobState,
        reason: Option<String>,
    ) -> Result<Job, CatalogError> {
        self.call(|r| Request::SetJobState(vault, job, state, reason, r))
            .await
    }
    pub async fn active_subtree(
        &self,
        vault: VaultId,
        root: NodeId,
    ) -> Result<Vec<NodeId>, CatalogError> {
        self.call(|r| Request::ActiveSubtree(vault, root, r)).await
    }
    /// See `jobs::purge_plan`.
    pub async fn purge_plan(
        &self,
        vault: VaultId,
        roots: Option<Vec<NodeId>>,
    ) -> Result<Vec<(NodeId, gramvault_domain::Revision)>, CatalogError> {
        self.call(|r| Request::PurgePlan(vault, roots, r)).await
    }
    /// Data documents of purged content still to delete from the channel.
    pub async fn pending_deletions(
        &self,
        vault: VaultId,
        limit: u16,
    ) -> Result<Vec<crate::outbox::RemoteDeletion>, CatalogError> {
        self.call(|r| Request::PendingDeletions(vault, limit, r))
            .await
    }
    /// Closes a remote deletion: `deleted` when the message is gone,
    /// otherwise skipped (not found, or not a data document of this vault).
    pub async fn close_deletion(
        &self,
        vault: VaultId,
        message_id: i64,
        deleted: bool,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::CloseDeletion(vault, message_id, deleted, r))
            .await
    }
    pub async fn append_job_items(
        &self,
        vault: VaultId,
        job: JobId,
        batch: Vec<DiscoveredItem>,
    ) -> Result<usize, CatalogError> {
        self.call(|r| Request::AppendJobItems(vault, job, batch, r))
            .await
    }
    pub async fn scan_state(&self, vault: VaultId) -> Result<Option<ScanState>, CatalogError> {
        self.call(|r| Request::ScanStateGet(vault, r)).await
    }
    pub async fn begin_scan(
        &self,
        vault: VaultId,
        upper: Option<MessageId>,
    ) -> Result<ScanState, CatalogError> {
        self.call(|r| Request::ScanBegin(vault, upper, r)).await
    }
    /// Observations and cursor in one transaction.
    pub async fn record_scan_page(&self, page: ScanPage) -> Result<ScanState, CatalogError> {
        self.call(|r| Request::ScanPage(page, r)).await
    }
    pub async fn observations(
        &self,
        vault: VaultId,
        marker: MarkerType,
        validation: Option<Validation>,
        after_message: i64,
        limit: u16,
    ) -> Result<Vec<Observation>, CatalogError> {
        self.call(|r| Request::Observations(vault, marker, validation, after_message, limit, r))
            .await
    }
    pub async fn set_observation(
        &self,
        vault: VaultId,
        locator: RemoteLocator,
        validation: Validation,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::SetValidation(vault, locator, validation, r))
            .await
    }
    /// Event messages already in the registry (a restored checkpoint)
    /// become valid without being read; returns how many.
    pub async fn settle_registered_events(&self, vault: VaultId) -> Result<u64, CatalogError> {
        self.call(|r| Request::SettleRegisteredEvents(vault, r))
            .await
    }
    /// How many observations of a kind (and state) the vault holds.
    pub async fn count_observations(
        &self,
        vault: VaultId,
        marker: MarkerType,
        validation: Option<Validation>,
    ) -> Result<u64, CatalogError> {
        self.call(|r| Request::CountObservations(vault, marker, validation, r))
            .await
    }
    /// True when this catalog lost a fork (STORAGE-03): its branch was not
    /// Operations not sent yet and not finished, by kind (STORAGE-03).
    pub async fn queued_by_kind(&self, vault: VaultId) -> Result<Vec<(String, u64)>, CatalogError> {
        self.call(|r| Request::QueuedByKind(vault, r)).await
    }
    /// The operations of this PC a realignment leaves out (STORAGE-03).
    pub async fn collect_left_out(
        &self,
        vault: VaultId,
    ) -> Result<Vec<crate::left_out::LeftOut>, CatalogError> {
        self.call(|r| Request::CollectLeftOut(vault, r)).await
    }
    /// Keeps the operations left out in a rebuilt catalog, at `at`.
    pub async fn record_left_out(
        &self,
        vault: VaultId,
        left: Vec<crate::left_out::LeftOut>,
        at: String,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::RecordLeftOut(vault, left, at, r))
            .await
    }
    /// How many operations of this PC a realignment left out.
    pub async fn left_out_count(&self, vault: VaultId) -> Result<u64, CatalogError> {
        self.call(|r| Request::LeftOutCount(vault, r)).await
    }
    /// The changes left out that can be made again (phase 3), after
    /// forgetting those left out before expire_before (RFC 3339).
    pub async fn list_left_out(
        &self,
        vault: VaultId,
        expire_before: String,
    ) -> Result<crate::left_out::LeftOutList, CatalogError> {
        self.call(|r| Request::ListLeftOut(vault, expire_before, r))
            .await
    }
    /// Forgets changes left out that were made again or given up.
    pub async fn remove_left_out(
        &self,
        vault: VaultId,
        operations: Vec<OperationId>,
    ) -> Result<u64, CatalogError> {
        self.call(|r| Request::RemoveLeftOut(vault, operations, r))
            .await
    }
    /// kept and it must realign by rebuilding from the channel.
    pub async fn fork_lost(&self, vault: VaultId) -> Result<bool, CatalogError> {
        self.call(|r| Request::ForkLost(vault, r)).await
    }
    pub async fn copies_to_check(
        &self,
        vault: VaultId,
        availability: RemoteAvailability,
        after_message: i64,
        limit: u16,
    ) -> Result<Vec<CopyToCheck>, CatalogError> {
        self.call(|r| Request::CopiesToCheck(vault, availability, after_message, limit, r))
            .await
    }
    /// See [`crate::checks`] (#124), as the calls below.
    /// Documents after `range.start` and up to `range.end`, included.
    pub async fn stored_documents(
        &self,
        vault: VaultId,
        range: std::ops::Range<i64>,
        unverified_since: Option<String>,
        newest_first: bool,
        limit: u16,
    ) -> Result<Vec<crate::checks::StoredDocument>, CatalogError> {
        self.call(|r| Request::Documents(vault, range, unverified_since, newest_first, limit, r))
            .await
    }
    /// The newest document the archive knows of; 0 without any.
    pub async fn newest_document(&self, vault: VaultId) -> Result<i64, CatalogError> {
        self.call(|r| Request::NewestDocument(vault, r)).await
    }
    pub async fn mark_seen(
        &self,
        vault: VaultId,
        documents: Vec<RemoteLocator>,
        at: Timestamp,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::MarkSeen(vault, documents, at, r))
            .await
    }
    pub async fn record_content(
        &self,
        vault: VaultId,
        document: RemoteLocator,
        damaged: bool,
        at: Timestamp,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::RecordContent(vault, document, damaged, at, r))
            .await
    }
    pub async fn begin_check(
        &self,
        vault: VaultId,
        kind: crate::checks::CheckKind,
        at: Timestamp,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::BeginCheck(vault, kind, at, r)).await
    }
    pub async fn finish_check(
        &self,
        vault: VaultId,
        kind: crate::checks::CheckKind,
        since: String,
        through: i64,
        at: Timestamp,
        detail: String,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::FinishCheck(vault, kind, (since, through), at, detail, r))
            .await
    }
    pub async fn check_run(
        &self,
        vault: VaultId,
        kind: crate::checks::CheckKind,
    ) -> Result<Option<crate::checks::CheckRun>, CatalogError> {
        self.call(|r| Request::CheckRun(vault, kind, r)).await
    }
    pub async fn check_status(
        &self,
        vault: VaultId,
    ) -> Result<crate::checks::CheckStatus, CatalogError> {
        self.call(|r| Request::CheckStatus(vault, r)).await
    }
    pub async fn recovery_counts(&self, vault: VaultId) -> Result<RecoveryCounts, CatalogError> {
        self.call(|r| Request::RecoveryCounts(vault, r)).await
    }
    /// Registers the identical copies a repeated data send left on the
    /// channel (see `content::record_duplicate_copies`).
    pub async fn record_duplicate_copies(&self, vault: VaultId) -> Result<u64, CatalogError> {
        self.call(|r| Request::RecordDuplicateCopies(vault, r))
            .await
    }
    /// Writes every confirmed record, in checkpoint order, to a new file.
    pub async fn checkpoint_records(
        &self,
        vault: VaultId,
        out: PathBuf,
    ) -> Result<CheckpointSnapshot, CatalogError> {
        self.call(|r| Request::CheckpointRecords(vault, out, r))
            .await
    }
    /// Populates this empty catalog from validated checkpoint records.
    pub async fn restore_checkpoint(
        &self,
        seed: VaultSeed,
        seq: u64,
        head_hash: Hash256,
        records: PathBuf,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::RestoreCheckpoint(Box::new(seed), seq, head_hash, records, r))
            .await
    }
    pub async fn record_checkpoint(
        &self,
        vault: VaultId,
        record: CheckpointRecord,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::RecordCheckpoint(vault, record, r))
            .await
    }
    /// Keeps, in a rebuilt catalog, the checkpoints of the one it replaces
    /// that are still on its history (`trusted_up_to`: the checkpoint the
    /// rebuild started from). Returns how many were kept.
    pub async fn keep_checkpoints(
        &self,
        vault: VaultId,
        records: Vec<CheckpointRecord>,
        trusted_up_to: u64,
    ) -> Result<u64, CatalogError> {
        self.call(|r| Request::KeepCheckpoints(vault, records, trusted_up_to, r))
            .await
    }
    pub async fn checkpoints(&self, vault: VaultId) -> Result<Vec<CheckpointRecord>, CatalogError> {
        self.call(|r| Request::Checkpoints(vault, r)).await
    }
    /// Estimated bytes of a checkpoint made now (#65), from row counts.
    pub async fn checkpoint_estimate(&self, vault: VaultId) -> Result<u64, CatalogError> {
        self.call(|r| Request::CheckpointEstimate(vault, r)).await
    }
    /// Forgets a complete checkpoint deleted from the channel (#65).
    pub async fn forget_checkpoint(
        &self,
        vault: VaultId,
        checkpoint: CheckpointId,
    ) -> Result<bool, CatalogError> {
        self.call(|r| Request::ForgetCheckpoint(vault, checkpoint, r))
            .await
    }
    /// Writes a consistent snapshot of the active subtree to a new JSONL file.
    pub async fn export_snapshot(
        &self,
        vault: VaultId,
        root: Option<NodeId>,
        out: PathBuf,
    ) -> Result<SnapshotInfo, CatalogError> {
        self.call(|r| Request::Snapshot(vault, root, out, r)).await
    }
    async fn call<T>(&self, build: impl FnOnce(Reply<T>) -> Request) -> Result<T, CatalogError> {
        if self.stop.load(Ordering::Acquire) {
            return Err(CatalogError::Closed);
        }
        let (send, receive) = oneshot::channel();
        self.sender.try_send(build(send)).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => CatalogError::Busy,
            mpsc::error::TrySendError::Closed(_) => CatalogError::Closed,
        })?;
        receive.await.map_err(|_| CatalogError::Closed)?
    }
    pub async fn info(&self) -> Result<CatalogInfo, CatalogError> {
        self.call(Request::Info).await
    }
    pub async fn check_integrity(&self) -> Result<(), CatalogError> {
        self.call(Request::Integrity).await
    }
    /// The local check of a vault's catalog (FEAT-02); read-only.
    pub async fn check(&self, vault: VaultId) -> Result<crate::fsck::CheckReport, CatalogError> {
        self.call(|r| Request::Check(vault, r)).await
    }
    /// The space a vault's files take, with the `top` largest files.
    pub async fn space(
        &self,
        vault: VaultId,
        top: u16,
    ) -> Result<crate::fsck::SpaceReport, CatalogError> {
        self.call(|r| Request::Space(vault, top, r)).await
    }
    pub async fn checkpoint(&self) -> Result<CheckpointInfo, CatalogError> {
        self.call(Request::Checkpoint).await
    }
    pub async fn vault(&self, id: VaultId) -> Result<VaultRecord, CatalogError> {
        self.call(|r| Request::Vault(id, r)).await
    }
    pub async fn node(&self, vault: VaultId, id: NodeId) -> Result<Option<Node>, CatalogError> {
        self.call(|r| Request::Node(vault, id, r)).await
    }
    pub async fn validate(&self, command: Command) -> Result<ValidatedCommand, CatalogError> {
        self.call(|r| Request::Validate(command, r)).await
    }
    pub async fn children(
        &self,
        query: ChildrenQuery,
        cursor: Option<PageCursor>,
    ) -> Result<CatalogPage, CatalogError> {
        self.call(|r| Request::Children(query, cursor, r)).await
    }
    pub async fn search(
        &self,
        query: SearchQuery,
        cursor: Option<PageCursor>,
    ) -> Result<CatalogPage, CatalogError> {
        self.call(|r| Request::Search(query, cursor, r)).await
    }
    pub async fn breadcrumb(
        &self,
        vault: VaultId,
        node: NodeId,
    ) -> Result<Breadcrumb, CatalogError> {
        self.call(|r| Request::Breadcrumb(vault, node, r)).await
    }
    pub async fn create_local_vault(&self, seed: VaultSeed) -> Result<(), CatalogError> {
        self.call(|r| Request::Seed(seed, r)).await
    }
    /// Materialize already-authoritative metadata; NOT a UI command or remote commit.
    pub async fn materialize_directory(
        &self,
        vault: VaultId,
        id: NodeId,
        parent: NodeId,
        name: LogicalName,
    ) -> Result<(), CatalogError> {
        self.call(|r| Request::Directory(vault, id, parent, name, r))
            .await
    }
    pub async fn materialize_file(&self, file: FileMetadata) -> Result<(), CatalogError> {
        self.call(|r| Request::File(file, r)).await
    }
}

/// Owns the worker. The caller's writer guard is moved into that worker, so even
/// cloned handles or a shutdown error cannot release the lock before SQLite closes.
pub struct Catalog {
    handle: CatalogHandle,
    join: Option<JoinHandle<Result<(), CatalogError>>>,
    interrupt: Arc<rusqlite::InterruptHandle>,
}
impl Catalog {
    pub fn open_with_guard(
        options: CatalogOptions,
        guard: WriterLock,
    ) -> Result<Self, CatalogError> {
        options.validate()?;
        let (sender, mut receiver) = mpsc::channel(options.queue_capacity);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready_send, ready) = std::sync::mpsc::sync_channel(1);
        let join = std::thread::Builder::new()
            .name("gramvault-catalog".into())
            .spawn(move || {
                let _guard = guard;
                let startup = (|| {
                    std::fs::create_dir_all(absolute_parent(&options.path)?)?;
                    let mut conn = connection::open(&options.path, options.busy_timeout)?;
                    migrations::migrate(
                        &mut conn,
                        &options.backups,
                        options.backup_timeout,
                        options.min_free_disk_bytes,
                    )?;
                    queries::integrity(&conn)?;
                    Ok::<_, CatalogError>(conn)
                })();
                let mut conn = match startup {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready_send.send(Err(e));
                        return Ok(());
                    }
                };
                let interrupt = Arc::new(conn.get_interrupt_handle());
                if ready_send.send(Ok(interrupt)).is_err() {
                    return Ok(());
                }
                let mut navigation = NavigationState::new();
                let mut keys = crate::seal::Keys::default();
                while let Some(request) = receiver.blocking_recv() {
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    match request {
                        Request::Info(r) => {
                            let _ = r.send(queries::info(&conn, &options.path));
                        }
                        Request::Integrity(r) => {
                            let _ = r.send(queries::integrity(&conn));
                        }
                        Request::Check(v, r) => {
                            let _ = r.send(crate::fsck::check(&conn, v));
                        }
                        Request::Space(v, top, r) => {
                            let _ = r.send(crate::fsck::space(&conn, v, top));
                        }
                        Request::Checkpoint(r) => {
                            let _ = r.send(queries::checkpoint(&conn, false));
                        }
                        Request::Vault(v, r) => {
                            let _ = r.send(queries::vault(&conn, v));
                        }
                        Request::Node(v, n, r) => {
                            let _ = r.send(queries::get_node(&conn, v, n));
                        }
                        Request::Seed(seed, r) => {
                            let _ = r.send(transactions::create_vault(&mut conn, &seed));
                        }
                        Request::Directory(v, n, p, name, r) => {
                            let _ = r.send(transactions::directory(&mut conn, v, n, p, &name));
                        }
                        Request::File(file, r) => {
                            let _ = r.send(transactions::file(&mut conn, &file));
                        }
                        Request::Validate(command, r) => {
                            let _ = r.send(queries::validate(&mut conn, &command, &stopping));
                        }
                        Request::Children(query, cursor, r) => {
                            let _ = r.send(queries::children::list(
                                &mut conn,
                                &mut navigation,
                                query,
                                cursor,
                            ));
                        }
                        Request::Search(query, cursor, r) => {
                            let _ = r.send(queries::search::find(
                                &mut conn,
                                &mut navigation,
                                query,
                                cursor,
                            ));
                        }
                        Request::Breadcrumb(vault, node, r) => {
                            let _ = r.send(queries::ancestors::path(
                                &mut conn,
                                &mut navigation,
                                vault,
                                node,
                            ));
                        }
                        Request::Wake => {}
                        Request::Enqueue(i, t, r) => {
                            let _ = r.send(outbox::enqueue(&mut conn, i, t));
                        }
                        Request::Operation(v, id, r) => {
                            let _ = r.send(outbox::get(&mut conn, v, id));
                        }
                        Request::OperationChange(u, r) => {
                            let _ = r.send(outbox::change(&mut conn, &keys, u));
                        }
                        Request::Progress(u, r) => {
                            let _ = r.send(outbox::progress(&mut conn, u));
                        }
                        Request::Pending(v, a, l, r) => {
                            let _ = r.send(outbox::pending(&conn, v, a, l));
                        }
                        Request::PendingClaims(v, r) => {
                            let _ = r.send(outbox::pending_claims(&conn, v));
                        }
                        Request::RecentClosed(v, l, r) => {
                            let _ = r.send(outbox::recent_closed(&conn, v, l));
                        }
                        Request::BlockingSends(v, r) => {
                            let _ = r.send(outbox::blocking_sends(&conn, v));
                        }
                        Request::Unlock(v, key, r) => {
                            let _ = r.send(
                                queries::vault(&conn, v)
                                    .and_then(|record| keys.unlock(&record, key)),
                            );
                        }
                        Request::Apply(v, doc, r) => {
                            let _ = r.send(apply::apply(&mut conn, &keys, v, doc));
                        }
                        Request::ResumeReplay(v, r) => {
                            let _ = r.send(apply::resume(&mut conn, &keys, v));
                        }
                        Request::Reserve(v, t, r) => {
                            let _ = r.send(outbox::reserve(&mut conn, &keys, v, t));
                        }
                        Request::VersionContent(v, n, version, r) => {
                            let _ = r.send(content::version_content(&conn, v, n, version));
                        }
                        Request::CurrentVersion(v, n, r) => {
                            let _ = r.send(content::current_version(&conn, v, n));
                        }
                        Request::NodeContent(v, n, r) => {
                            let _ = r.send(content::node_content(&conn, v, n));
                        }
                        Request::DownloadChange(v, change, r) => {
                            let _ = r.send(downloads::change(&mut conn, v, change));
                        }
                        Request::Downloads(v, active, limit, r) => {
                            let _ = r.send(downloads::list(&conn, v, active, limit));
                        }
                        Request::DownloadCount(v, r) => {
                            let _ = r.send(downloads::count(&conn, v));
                        }
                        Request::BlobContent(v, b, r) => {
                            let _ = r.send(content::blob_content(&conn, v, b));
                        }
                        Request::MarkRemote(v, l, s, t, r) => {
                            let _ = r.send(content::mark_remote(&conn, v, l, s, &t));
                        }
                        Request::CreateJob(v, job, r) => {
                            let _ = r.send(jobs::create(&mut conn, v, &job));
                        }
                        Request::GetJob(v, job, r) => {
                            let _ = r.send(jobs::get(&conn, v, job));
                        }
                        Request::ActiveJobs(v, r) => {
                            let _ = r.send(jobs::active(&conn, v));
                        }
                        Request::LastTrash(v, root, r) => {
                            let _ = r.send(jobs::last_trash(&conn, v, root));
                        }
                        Request::JobItems(v, job, r) => {
                            let _ = r.send(jobs::items(&conn, v, job));
                        }
                        Request::UpdateJobItem(u, r) => {
                            let _ = r.send(jobs::update_item(
                                &conn,
                                u.vault_id,
                                u.job_id,
                                u.node_id,
                                u.operation_id,
                                u.state,
                                u.error.as_deref(),
                            ));
                        }
                        Request::SetJobState(v, job, state, reason, r) => {
                            let _ =
                                r.send(jobs::set_state(&conn, v, job, state, reason.as_deref()));
                        }
                        Request::ActiveSubtree(v, root, r) => {
                            let _ = r.send(jobs::active_subtree(&conn, v, root));
                        }
                        Request::PurgePlan(v, roots, r) => {
                            let _ = r.send(jobs::purge_plan(&conn, v, roots.as_deref()));
                        }
                        Request::PendingDeletions(v, limit, r) => {
                            let _ = r.send(outbox::pending_deletions(&conn, v, limit));
                        }
                        Request::CloseDeletion(v, message, deleted, r) => {
                            let _ = r.send(outbox::close_deletion(&conn, v, message, deleted));
                        }
                        Request::Snapshot(v, root, out, r) => {
                            let _ = r.send(export::snapshot(&mut conn, v, root, &out));
                        }
                        Request::AppendJobItems(v, job, batch, r) => {
                            let _ = r.send(jobs::append_items(&mut conn, v, job, &batch));
                        }
                        Request::ScanStateGet(v, r) => {
                            let _ = r.send(history::state(&conn, v));
                        }
                        Request::ScanBegin(v, upper, r) => {
                            let _ = r.send(history::begin(&mut conn, v, upper));
                        }
                        Request::ScanPage(p, r) => {
                            let _ = r.send(history::record_page(
                                &mut conn,
                                p.vault_id,
                                p.generation,
                                &p.observations,
                                p.cursor,
                                p.complete,
                            ));
                        }
                        Request::Observations(v, m, val, after, limit, r) => {
                            let _ = r.send(history::list(&conn, v, m, val, after, limit));
                        }
                        Request::SetValidation(v, l, val, r) => {
                            let _ = r.send(history::set_validation(&conn, v, l, val));
                        }
                        Request::SettleRegisteredEvents(v, r) => {
                            let _ = r.send(history::settle_registered_events(&conn, v));
                        }
                        Request::CountObservations(v, m, val, r) => {
                            let _ = r.send(history::count(&conn, v, m, val));
                        }
                        Request::ForkLost(v, r) => {
                            let _ = r.send(crate::apply::fork::lost(&conn, v));
                        }
                        Request::QueuedByKind(v, r) => {
                            let _ = r.send(crate::left_out::queued_by_kind(&conn, v));
                        }
                        Request::CollectLeftOut(v, r) => {
                            let _ = r.send(crate::left_out::collect(&conn, v));
                        }
                        Request::RecordLeftOut(v, left, at, r) => {
                            let _ = r.send(crate::left_out::record(&mut conn, v, &left, &at));
                        }
                        Request::LeftOutCount(v, r) => {
                            let _ = r.send(crate::left_out::count(&conn, v));
                        }
                        Request::ListLeftOut(v, before, r) => {
                            let _ =
                                r.send(crate::left_out::expire(&mut conn, v, &before).and_then(
                                    |expired| {
                                        let mut list = crate::left_out::list(&mut conn, v)?;
                                        list.expired = expired;
                                        Ok(list)
                                    },
                                ));
                        }
                        Request::RemoveLeftOut(v, ops, r) => {
                            let _ = r.send(crate::left_out::remove(&mut conn, v, &ops));
                        }
                        Request::CopiesToCheck(v, a, after, limit, r) => {
                            let _ = r.send(content::copies_to_check(&conn, v, a, after, limit));
                        }
                        Request::NewestDocument(v, r) => {
                            let _ = r.send(crate::checks::newest(&conn, v));
                        }
                        Request::Documents(v, range, since, newest_first, limit, r) => {
                            let _ = r.send(crate::checks::documents(
                                &conn,
                                v,
                                range.start,
                                range.end,
                                since.as_deref(),
                                newest_first,
                                limit,
                            ));
                        }
                        Request::MarkSeen(v, seen, t, r) => {
                            let _ = r.send(crate::checks::mark_seen(&mut conn, v, &seen, &t));
                        }
                        Request::RecordContent(v, l, damaged, t, r) => {
                            let _ = r.send(crate::checks::record_content(&conn, v, l, damaged, &t));
                        }
                        Request::BeginCheck(v, kind, t, r) => {
                            let _ = r.send(crate::checks::begin_run(&mut conn, v, kind, &t));
                        }
                        Request::FinishCheck(v, kind, (since, through), t, detail, r) => {
                            let _ = r.send(crate::checks::finish_run(
                                &mut conn, v, kind, &since, through, &t, &detail,
                            ));
                        }
                        Request::CheckRun(v, kind, r) => {
                            let _ = r.send(crate::checks::run(&conn, v, kind));
                        }
                        Request::CheckStatus(v, r) => {
                            let _ = r.send(crate::checks::status(&mut conn, v));
                        }
                        Request::RecoveryCounts(v, r) => {
                            let _ = r.send(content::recovery_counts(&conn, v));
                        }
                        Request::RecordDuplicateCopies(v, r) => {
                            let _ = r.send(content::record_duplicate_copies(&conn, v));
                        }
                        Request::CheckpointRecords(v, out, r) => {
                            let _ = r.send(checkpoint::snapshot_records(&mut conn, v, &out));
                        }
                        Request::RestoreCheckpoint(seed, seq, head, path, r) => {
                            let _ = r.send(checkpoint::restore_records(
                                &mut conn, &seed, seq, head, &path,
                            ));
                        }
                        Request::RecordCheckpoint(v, record, r) => {
                            let _ = r.send(checkpoint::record_checkpoint(&conn, v, &record));
                        }
                        Request::KeepCheckpoints(v, records, trusted, r) => {
                            let _ = r.send(checkpoint::keep_checkpoints(
                                &mut conn, v, &records, trusted,
                            ));
                        }
                        Request::Checkpoints(v, r) => {
                            let _ = r.send(checkpoint::checkpoints(&conn, v));
                        }
                        Request::CheckpointEstimate(v, r) => {
                            let _ = r.send(checkpoint::estimated_size(&conn, v));
                        }
                        Request::ForgetCheckpoint(v, c, r) => {
                            let _ = r.send(checkpoint::forget_checkpoint(&conn, v, c));
                        }
                        #[cfg(test)]
                        Request::Barrier(entered, release) => {
                            let _ = entered.send(());
                            let _ = release.recv();
                        }
                    }
                }
                receiver.close();
                drop(receiver);
                // PASSIVE never waits for an external reader to release its snapshot.
                // Auto-checkpoint and journal_size_limit bound the normal unpinned case.
                let _ = queries::checkpoint(&conn, false);
                conn.close().map_err(|(c, e)| {
                    drop(c);
                    CatalogError::from(e)
                })?;
                Ok(())
            })?;
        match ready.recv() {
            Ok(Ok(interrupt)) => Ok(Self {
                handle: CatalogHandle { sender, stop },
                join: Some(join),
                interrupt,
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                Err(CatalogError::Worker)
            }
        }
    }
    pub fn handle(&self) -> CatalogHandle {
        self.handle.clone()
    }
    fn finish(&mut self) -> Result<(), CatalogError> {
        self.handle.stop.store(true, Ordering::Release);
        self.interrupt.interrupt();
        let _ = self.handle.sender.try_send(Request::Wake);
        self.join
            .take()
            .map_or(Ok(()), |j| j.join().map_err(|_| CatalogError::Worker)?)
    }
    pub fn close(mut self) -> Result<(), CatalogError> {
        self.finish()
    }
}
impl Drop for Catalog {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub(crate) fn absolute_parent(path: &Path) -> Result<&Path, CatalogError> {
    path.parent()
        .filter(|p| p.is_absolute())
        .ok_or(CatalogError::InvalidOptions)
}

#[cfg(test)]
mod tests;
