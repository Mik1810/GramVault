use super::{
    Prepared, StagedFile, Stager, StagingError,
    reach::{Found, Reach},
    retry::{RetryDecision, RetryPolicy},
    staging::Snapshot,
};
use crate::{
    committer::{Committer, EventTransport, SendOutcome},
    operations::{OperationService, ProgressGate},
    remote::{Document, DocumentSource, RemoteBackend, RemoteError},
    transfer_progress::UploadFrame,
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    apply::{ApplyOutcome, ConfirmedEvent},
    outbox::{
        DataPlan, FailureCode, FrozenEvent, Intention, NextStep, OperationChange,
        OperationSnapshot, OperationState, OperationUpdate, PartPlan, PartSnapshot, PartState,
        ProgressUpdate, TransferState,
    },
};
use gramvault_domain::{BlobId, DomainError, Hash256, OperationId, VaultId, commands::Action};
use gramvault_protocol::{
    caption::Marker,
    scalars::{ChatId, RemoteLocator, WireInt},
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Staging(#[from] StagingError),
    #[error(transparent)]
    Remote(#[from] RemoteError),
    #[error("local upload worker stopped")]
    Worker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedDocument {
    pub chat: ChatId,
    pub caption: String,
    pub bytes: u64,
    pub sha256: Hash256,
}

/// A found receipt must be a confirmed server document with verified bytes.
/// A missing match is inconclusive and never authorizes another send.
pub trait UploadTransport: EventTransport {
    fn send_data(&self, document: Document) -> impl Future<Output = SendOutcome> + Send;
    fn find_confirmed(
        &self,
        expected: ExpectedDocument,
    ) -> impl Future<Output = Result<Option<RemoteLocator>, RemoteError>> + Send;
    /// Whether the channel surely has no trace of event `seq`: no message
    /// with its caption, not even one still being sent, and no other event
    /// with that number or a later one. False when it cannot tell, so that
    /// without an answer nothing is sent twice.
    fn event_absent(
        &self,
        _expected: &ExpectedDocument,
        _seq: u64,
    ) -> impl Future<Output = Result<bool, RemoteError>> + Send {
        async { Ok(false) }
    }
    /// For the progress bar only: the part of a file in parts (#87) being
    /// sent or read back. Ignored by default.
    fn upload_frame(
        &self,
        _id: OperationId,
        _frame: UploadFrame,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }
}

/// How long an event stays missing before it is sent again: Telegram may
/// still be sending the one it was given.
const RESEND_AFTER: Duration = Duration::from_secs(120);

/// The events looked for and not found, since when. Shared by the services of
/// an open archive, and empty again after a restart.
#[derive(Clone)]
pub struct MissingEvents {
    wait: Duration,
    since: Arc<Mutex<HashMap<OperationId, Instant>>>,
}

impl Default for MissingEvents {
    fn default() -> Self {
        Self::waiting(RESEND_AFTER)
    }
}

impl MissingEvents {
    pub fn waiting(wait: Duration) -> Self {
        Self {
            wait,
            since: Arc::default(),
        }
    }

    /// Notes that `id` is missing; true once it has been for long enough.
    fn long_enough(&self, id: OperationId) -> bool {
        let Ok(mut since) = self.since.lock() else {
            return false;
        };
        since.entry(id).or_insert_with(Instant::now).elapsed() >= self.wait
    }

    fn forget(&self, id: OperationId) {
        if let Ok(mut since) = self.since.lock() {
            since.remove(&id);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadStep {
    Prepared,
    WaitingForPeer,
    WaitingForDependencies,
    Deferred(i64),
    Reconcile,
    ReadyToCommit,
    Done,
    Rejected,
    /// Staging is full of files that will be freed: try again later. The
    /// saved state is unchanged.
    WaitingForSpace,
    /// As above, but the room depends on a send whose outcome is unknown,
    /// which may never end: the files behind need not wait.
    WaitingForUnresolved,
    /// The folder of the file does not answer: ask again in a moment. The
    /// saved state is unchanged.
    WaitingForSource,
}

#[derive(Clone)]
pub struct UploadService {
    catalog: CatalogHandle,
    vault: VaultId,
    stager: Stager,
    retry: RetryPolicy,
    /// The folders of the files to upload, asked before they are read. Only
    /// who shares them comes back later: without, the answer is waited for.
    folders: Option<Arc<Reach>>,
    /// Uploads the user paused: nothing more of them is sent.
    held: Arc<HashSet<OperationId>>,
    missing: MissingEvents,
}

impl UploadService {
    pub fn new(catalog: CatalogHandle, vault: VaultId, stager: Stager) -> Self {
        Self {
            catalog,
            vault,
            stager,
            retry: RetryPolicy::default(),
            folders: None,
            held: Arc::default(),
            missing: MissingEvents::default(),
        }
    }

    pub fn with_missing_events(mut self, missing: MissingEvents) -> Self {
        self.missing = missing;
        self
    }

    pub fn with_held(mut self, held: HashSet<OperationId>) -> Self {
        self.held = Arc::new(held);
        self
    }

    /// Whether `op` waits for the user, and not only to be sent.
    pub(crate) fn holds(&self, op: &OperationSnapshot) -> bool {
        self.held.contains(&op.intention.command.operation_id) && op.can_be_held()
    }

    /// Shares what is known of the folders with who else looks at them.
    pub(crate) fn with_folders(mut self, folders: Arc<Reach>) -> Self {
        self.folders = Some(folders);
        self
    }

    /// None while `folder` does not answer: to be asked again later.
    pub(crate) async fn look(&self, folder: &Path) -> Option<Found> {
        match &self.folders {
            Some(folders) => folders.look(folder, false).await,
            None => Reach::default().look(folder, true).await,
        }
    }

    /// Looks at the folder of `source` before the file is read, as reading
    /// holds the queue and the commands. None when it can be read now.
    async fn wait_for_source(
        &self,
        op: &OperationSnapshot,
        source: &Path,
    ) -> Result<Option<UploadStep>, UploadError> {
        let Some(folder) = source.parent() else {
            return Ok(None);
        };
        match self.look(folder).await {
            None => Ok(Some(UploadStep::WaitingForSource)),
            Some(Found::Away) => self.fail_staging(op, StagingError::Io).await.map(Some),
            Some(Found::Folder | Found::Other) => Ok(None),
        }
    }

    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    pub fn vault(&self) -> VaultId {
        self.vault
    }

    pub async fn submit(&self, draft: Intention) -> Result<OperationSnapshot, UploadError> {
        if draft.command.vault_id != self.vault {
            return Err(CatalogError::InvalidIntention.into());
        }
        let DataPlan::Upload { source } = &draft.data else {
            return Err(CatalogError::InvalidIntention.into());
        };
        self.check_archive_key().await?;
        match self
            .catalog
            .operation(self.vault, draft.command.operation_id)
            .await
        {
            Err(CatalogError::NotFound) => {
                let stager = self.stager.clone();
                let source = source.clone();
                tokio::task::spawn_blocking(move || stager.preflight(&source))
                    .await
                    .map_err(|_| UploadError::Worker)??;
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {} // Idempotent enqueue still checks the immutable payload.
        }
        Ok(OperationService::new(self.catalog.clone())
            .submit(draft)
            .await?)
    }

    /// One bounded unit of data work. Once data is ready, use the serial
    /// Committer for this vault to dispatch the immutable metadata event.
    pub async fn advance(
        &self,
        id: OperationId,
        now_ms: i64,
        transport: &impl UploadTransport,
    ) -> Result<UploadStep, UploadError> {
        self.check_archive_key().await?;
        let mut op = self.catalog.operation(self.vault, id).await?;
        let DataPlan::Upload { source } = &op.intention.data else {
            return Err(CatalogError::InvalidIntention.into());
        };
        let source = source.clone();
        if op.state == OperationState::Cancelled
            && op
                .transfer
                .as_ref()
                .is_some_and(|t| t.phase == TransferState::Unknown)
        {
            return self.reconcile_data(op, transport).await;
        }
        if let NextStep::WaitForRetry { not_before_ms } = op.next_step() {
            if op.resume_state == Some(OperationState::EventSending) {
                return Ok(UploadStep::ReadyToCommit);
            }
            if now_ms < not_before_ms {
                return Ok(UploadStep::Deferred(not_before_ms));
            }
            op = self
                .change(&op, OperationChange::ResumeRetry { now_ms })
                .await?;
        }
        match op.next_step() {
            NextStep::ValidateAndPrepare | NextStep::PrepareData => {
                if op.state == OperationState::Queued {
                    op = self.change(&op, OperationChange::BeginPreparation).await?;
                }
                let stager = self.stager.clone().for_blob(blob(&op)?);
                // A copy already made is all it needs.
                if !stager.has_copy(id)
                    && let Some(step) = self.wait_for_source(&op, &source).await?
                {
                    return Ok(step);
                }
                crate::debug_marks::mark("prepare_begin", id);
                let original = source.clone();
                let result = tokio::task::spawn_blocking(move || stager.prepare_any(id, &source))
                    .await
                    .map_err(|_| UploadError::Worker)?;
                crate::debug_marks::mark("prepare_end", id);
                let change = match result {
                    Ok(Prepared::Whole(staged)) => OperationChange::DataPrepared {
                        staging_path: staged.path,
                        size: staged.size,
                        sha256: staged.sha256,
                        stored: staged.stored,
                    },
                    Ok(Prepared::Parts(file)) => OperationChange::PartsPrepared {
                        staging_path: self.stager.parts_path(id),
                        size: file.size,
                        sha256: file.sha256,
                        parts: file
                            .parts
                            .into_iter()
                            .map(|(size, sha256)| PartPlan { size, sha256 })
                            .collect(),
                    },
                    Err(StagingError::Full) => {
                        let bytes = match self.stager.room_for(&original) {
                            Ok(bytes) => bytes,
                            Err(error) => return self.fail_staging(&op, error).await,
                        };
                        if let Some(step) = self.wait_for_room(id, bytes, 0).await {
                            return Ok(step);
                        }
                        return self.fail_staging(&op, StagingError::Budget).await;
                    }
                    Err(error) => return self.fail_staging(&op, error).await,
                };
                self.change(&op, change).await?;
                Ok(UploadStep::Prepared)
            }
            NextStep::DispatchPreparedData if !op.parts.is_empty() => {
                self.dispatch_part(op, source, now_ms, transport).await
            }
            NextStep::DispatchPreparedData => self.dispatch(op, now_ms, transport).await,
            NextStep::ReconcileData => self.reconcile_data(op, transport).await,
            NextStep::WaitForDependencies => Ok(UploadStep::WaitingForDependencies),
            NextStep::Done => Ok(UploadStep::Done),
            NextStep::Intervention | NextStep::Cancelled => Ok(UploadStep::Rejected),
            _ => Ok(UploadStep::ReadyToCommit),
        }
    }

    /// The user's file name for the data document; a new version keeps the
    /// node's current name. Unknown names fall back to the staging name.
    async fn display_name(&self, op: &OperationSnapshot) -> Option<String> {
        match &op.intention.command.action {
            Action::CreateFile { name, .. } => Some(name.as_str().to_owned()),
            Action::AddFileVersion { node_id, .. } => self
                .catalog
                .node(self.vault, *node_id)
                .await
                .ok()
                .flatten()
                .and_then(|node| node.name)
                .map(|name| name.as_str().to_owned()),
            _ => None,
        }
    }

    async fn dispatch(
        &self,
        op: OperationSnapshot,
        now_ms: i64,
        transport: &impl UploadTransport,
    ) -> Result<UploadStep, UploadError> {
        let id = op.intention.command.operation_id;
        let staged = staged(&op)?;
        let expected = self.data_document(&op).await?;
        let stager = self.stager.clone().for_blob(blob(&op)?);
        let check = staged.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || stager.verify(id, &check))
            .await
            .map_err(|_| UploadError::Worker)?
        {
            return self.fail_staging(&op, error).await;
        }
        let sending = match self.change(&op, OperationChange::BeginDataSend).await {
            Err(CatalogError::TransferOccupied) => return Ok(UploadStep::WaitingForPeer),
            result => result?,
        };
        match sending.state {
            OperationState::ReadyToCommit => return Ok(UploadStep::ReadyToCommit),
            OperationState::Failed => return Ok(UploadStep::Rejected),
            OperationState::DataSending => {}
            _ => return Err(CatalogError::InvalidTransition.into()),
        }
        let name = if staged.stored.is_some() {
            None
        } else {
            self.display_name(&op).await
        };
        let outcome = transport
            .send_data(Document {
                chat: expected.chat,
                caption: expected.caption,
                source: DocumentSource::StagedFile(staged.path),
                name,
                whole: None,
            })
            .await;
        let (change, step) = match outcome {
            SendOutcome::Confirmed(remote) if remote.chat_id == expected.chat => {
                return self.finish_data(&sending, remote).await;
            }
            SendOutcome::Pending {
                temporary_message_id,
            } if temporary_message_id != 0 => (
                OperationChange::DataPending {
                    temporary_message_id,
                },
                UploadStep::Reconcile,
            ),
            SendOutcome::KnownFailure { retry_at_ms, code } => {
                match self
                    .retry
                    .data_failure(id, code, sending.attempts, now_ms, retry_at_ms)
                {
                    RetryDecision::Fail(code) => {
                        (OperationChange::FailKnown { code }, UploadStep::Rejected)
                    }
                    RetryDecision::RetryAt(at) => (
                        OperationChange::RetryKnownFailure {
                            not_before_ms: at,
                            code,
                        },
                        UploadStep::Deferred(at),
                    ),
                }
            }
            _ => (OperationChange::DataAmbiguous, UploadStep::Reconcile),
        };
        self.change(&sending, change).await?;
        Ok(step)
    }

    /// Sends the next part of a file in parts (#87): stage it from the
    /// source, check it against the plan, send it as `<name>.NNN` with its
    /// `part=` caption. The first part of each round claims the data, as a
    /// single document does, so deduplication still applies.
    async fn dispatch_part(
        &self,
        mut op: OperationSnapshot,
        source: std::path::PathBuf,
        now_ms: i64,
        transport: &impl UploadTransport,
    ) -> Result<UploadStep, UploadError> {
        let id = op.intention.command.operation_id;
        if op.state == OperationState::Preparing
            || op
                .transfer
                .as_ref()
                .is_some_and(|t| t.phase == TransferState::Preparing)
        {
            op = match self.change(&op, OperationChange::BeginDataSend).await {
                Err(CatalogError::TransferOccupied) => return Ok(UploadStep::WaitingForPeer),
                result => result?,
            };
            match op.state {
                OperationState::ReadyToCommit => return Ok(UploadStep::ReadyToCommit),
                OperationState::Failed => return Ok(UploadStep::Rejected),
                OperationState::DataSending => {}
                _ => return Err(CatalogError::InvalidTransition.into()),
            }
        }
        let Some(part) = op.next_part().cloned() else {
            return self.reconcile_data(op, transport).await;
        };
        // Avoid staging a part while writes are blocked. BeginPartSend
        // checks again in the catalog transaction after staging.
        if let Some(reason) = self.catalog.vault(self.vault).await?.read_only {
            return Err(CatalogError::from(DomainError::ReadOnly { reason }).into());
        }
        let offset = part.offset(&op.parts);
        // The first part carries the picture of the whole file (#121).
        let whole = (part.index == 1).then(|| source.clone());
        let stager = self.stager.clone().for_blob(blob(&op)?);
        if stager.part_bytes_on_disk(id, part.index) == 0
            && let Some(step) = self.wait_for_source(&op, &source).await?
        {
            return Ok(step);
        }
        let part_stager = stager.clone();
        let staged = tokio::task::spawn_blocking(move || {
            // A restart, or a copy that could not be removed, must not keep
            // the room of the next part. Whatever stays only takes space.
            let named = part_stager.has_named_copies(id);
            for sent in 1..part.index {
                if part_stager.part_bytes_on_disk(id, sent) > 0 || (named && sent + 1 == part.index)
                {
                    let _ = part_stager.remove_part(id, sent);
                }
            }
            // Nothing held any more: a later lock starts counting again.
            if (1..part.index).all(|sent| part_stager.part_bytes_on_disk(id, sent) == 0) {
                part_stager.parts_may_go(id, false);
            }
            part_stager.stage_part(id, &source, part.index, offset, part.size, part.sha256)
        })
        .await
        .map_err(|_| UploadError::Worker)?;
        let staged = match staged {
            Ok(staged) => staged,
            Err(StagingError::Full) => {
                // Sent parts still on disk are retried next time: they count
                // as space that will be freed, for a while.
                let held: u64 = (1..part.index)
                    .map(|sent| stager.part_bytes_on_disk(id, sent))
                    .sum();
                let own = if stager.parts_may_go(id, held > 0) {
                    held
                } else {
                    0
                };
                let bytes = stager.room_for_part(part.size);
                if let Some(step) = self.wait_for_room(id, bytes, own).await {
                    return Ok(step);
                }
                return self.fail_staging(&op, StagingError::Budget).await;
            }
            Err(error) => return self.fail_staging(&op, error).await,
        };
        let sending = self
            .change(
                &op,
                OperationChange::BeginPartSend {
                    index: part.index,
                    stored: staged.stored,
                },
            )
            .await?;
        let chat = self.chat().await?;
        if let Some(part) = sending.part_in_flight() {
            transport
                .upload_frame(id, self.upload_frame(&sending, part)?)
                .await;
        }
        let name = if staged.stored.is_some() {
            None
        } else {
            self.display_name(&op)
                .await
                .map(|name| format!("{name}.{:03}", part.index))
        };
        let outcome = transport
            .send_data(Document {
                chat,
                caption: self.part_caption(&op, part.index, staged.stored.is_some())?,
                source: DocumentSource::StagedFile(staged.path),
                name,
                whole,
            })
            .await;
        let index = part.index;
        let (change, step) = match outcome {
            SendOutcome::Confirmed(remote) if remote.chat_id == chat => {
                return self.finish_part(&sending, index, remote).await;
            }
            SendOutcome::Pending {
                temporary_message_id,
            } if temporary_message_id != 0 => (
                OperationChange::PartPending {
                    index,
                    temporary_message_id,
                },
                UploadStep::Reconcile,
            ),
            SendOutcome::KnownFailure { retry_at_ms, code } => {
                match self
                    .retry
                    .data_failure(id, code, sending.attempts, now_ms, retry_at_ms)
                {
                    RetryDecision::Fail(code) => {
                        (OperationChange::FailKnown { code }, UploadStep::Rejected)
                    }
                    RetryDecision::RetryAt(at) => (
                        OperationChange::RetryKnownFailure {
                            not_before_ms: at,
                            code,
                        },
                        UploadStep::Deferred(at),
                    ),
                }
            }
            _ => (
                OperationChange::PartAmbiguous { index },
                UploadStep::Reconcile,
            ),
        };
        self.change(&sending, change).await?;
        Ok(step)
    }

    /// Records a part on the channel and drops its staged copy; after the
    /// last part the data is complete.
    async fn finish_part(
        &self,
        op: &OperationSnapshot,
        index: u16,
        remote: RemoteLocator,
    ) -> Result<UploadStep, UploadError> {
        let next = self
            .change(
                op,
                OperationChange::PartConfirmed {
                    index,
                    chat_id: remote.chat_id.get(),
                    message_id: remote.message_id.get(),
                },
            )
            .await?;
        let id = op.intention.command.operation_id;
        let stager = self.stager.clone().for_blob(blob(op)?);
        // Best effort: whatever is left goes before the next part.
        let _ = tokio::task::spawn_blocking(move || stager.remove_part(id, index)).await;
        self.stager.note_released();
        Ok(match next.state {
            OperationState::ReadyToCommit => UploadStep::ReadyToCommit,
            OperationState::Cancelled => UploadStep::Rejected,
            _ => UploadStep::Prepared,
        })
    }

    fn upload_frame(
        &self,
        op: &OperationSnapshot,
        part: &PartSnapshot,
    ) -> Result<UploadFrame, UploadError> {
        let id = op.intention.command.operation_id;
        let staged = self
            .stager
            .clone()
            .for_blob(blob(op)?)
            .part_path(id, part.index);
        Ok(UploadFrame {
            before: part.offset(&op.parts),
            part: part.size,
            stored_part: part.stored.map_or(part.size, |(bytes, _)| bytes),
            whole: op.parts.iter().map(|part| part.size).sum(),
            staged: staged
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
    }

    fn part_caption(
        &self,
        op: &OperationSnapshot,
        index: u16,
        encrypted: bool,
    ) -> Result<String, UploadError> {
        let command = &op.intention.command;
        let (Action::CreateFile { blob_id, .. } | Action::AddFileVersion { blob_id, .. }) =
            command.action
        else {
            return Err(CatalogError::InvalidIntention.into());
        };
        Ok(Marker::DataPart {
            vault_id: self.vault.into(),
            operation_id: command.operation_id.into(),
            blob_id: blob_id.into(),
            part: WireInt::new(u64::from(index)).ok_or(CatalogError::Corrupt)?,
        }
        .caption(encrypted))
    }

    async fn reconcile_data(
        &self,
        op: OperationSnapshot,
        transport: &impl UploadTransport,
    ) -> Result<UploadStep, UploadError> {
        if !op.parts.is_empty() {
            return self.reconcile_part(op, transport).await;
        }
        let expected = self.data_document(&op).await?;
        if let Some(receipt) = transport.find_confirmed(expected).await? {
            return self.finish_data(&op, receipt).await;
        }
        if op.state == OperationState::DataSending {
            self.change(&op, OperationChange::DataAmbiguous).await?;
        }
        Ok(UploadStep::Reconcile)
    }

    /// Looks for the part in flight on the channel; a found receipt is a
    /// verified document, a missing one never authorizes another send.
    async fn reconcile_part(
        &self,
        op: OperationSnapshot,
        transport: &impl UploadTransport,
    ) -> Result<UploadStep, UploadError> {
        let Some(part) = op.part_in_flight().cloned() else {
            return Ok(UploadStep::Reconcile);
        };
        let (bytes, sha256) = part.stored.unwrap_or((part.size, part.sha256));
        // Also here: after a restart the part is already on its way.
        if matches!(
            op.state,
            OperationState::DataSending | OperationState::DataUnknown
        ) {
            let id = op.intention.command.operation_id;
            transport
                .upload_frame(id, self.upload_frame(&op, &part)?)
                .await;
        }
        let expected = ExpectedDocument {
            chat: self.chat().await?,
            caption: self.part_caption(&op, part.index, part.stored.is_some())?,
            bytes,
            sha256,
        };
        if let Some(receipt) = transport.find_confirmed(expected).await? {
            return self.finish_part(&op, part.index, receipt).await;
        }
        if op.state == OperationState::DataSending && part.phase == PartState::Sending {
            self.change(&op, OperationChange::PartAmbiguous { index: part.index })
                .await?;
        }
        Ok(UploadStep::Reconcile)
    }

    async fn finish_data(
        &self,
        op: &OperationSnapshot,
        remote: RemoteLocator,
    ) -> Result<UploadStep, UploadError> {
        let next = self
            .change(
                op,
                OperationChange::DataConfirmed {
                    chat_id: remote.chat_id.get(),
                    message_id: remote.message_id.get(),
                },
            )
            .await?;
        Ok(if next.state == OperationState::Cancelled {
            UploadStep::Rejected
        } else {
            UploadStep::ReadyToCommit
        })
    }

    pub async fn reconcile_event(
        &self,
        id: OperationId,
        transport: &impl UploadTransport,
    ) -> Result<Option<ApplyOutcome>, UploadError> {
        let op = self.catalog.operation(self.vault, id).await?;
        if op.next_step() != NextStep::ReconcileEvent {
            return Err(CatalogError::InvalidTransition.into());
        }
        let event = op.event.as_ref().ok_or(CatalogError::Corrupt)?;
        let encrypted = self.catalog.vault(self.vault).await?.is_encrypted();
        let expected = ExpectedDocument {
            chat: self.chat().await?,
            caption: Marker::Event {
                vault_id: self.vault.into(),
                operation_id: id.into(),
                seq: WireInt::new(event.seq).ok_or(CatalogError::Corrupt)?,
            }
            .caption(encrypted),
            bytes: event.bytes.len() as u64,
            sha256: event.hash,
        };
        let Some(remote) = transport.find_confirmed(expected.clone()).await? else {
            self.resend_if_lost(&op, event, &expected, transport)
                .await?;
            return Ok(None);
        };
        self.missing.forget(id);
        // Recovery test: event confirmed on Telegram, not yet in SQLite.
        crate::debug_marks::failpoint("event_confirmed");
        Ok(Some(
            Committer::new(self.catalog.clone(), self.vault)
                .confirm(ConfirmedEvent {
                    remote,
                    bytes: event.bytes.clone(),
                })
                .await?,
        ))
    }

    /// An event recorded as being sent may never have reached Telegram, as
    /// when the process ends in between. Missing from the channel for a while,
    /// it is put back to be sent, with the same bytes: should the first one
    /// arrive after all, two identical events count once.
    async fn resend_if_lost(
        &self,
        op: &OperationSnapshot,
        event: &FrozenEvent,
        expected: &ExpectedDocument,
        transport: &impl UploadTransport,
    ) -> Result<(), UploadError> {
        let id = op.intention.command.operation_id;
        let record = self.catalog.vault(self.vault).await?;
        if event.temporary_message_id.is_some()
            || record.read_only.is_some()
            || record.head_seq.checked_add(1) != Some(event.seq)
            || record.head_hash != event.previous_hash
        {
            return Ok(());
        }
        if !transport.event_absent(expected, event.seq).await? {
            self.missing.forget(id);
        } else if self.missing.long_enough(id) {
            self.missing.forget(id);
            self.change(op, OperationChange::ResendEvent).await?;
        }
        Ok(())
    }

    pub async fn progress(
        &self,
        id: OperationId,
        gate: &mut ProgressGate,
        bytes_done: u64,
        now: Instant,
    ) -> Result<bool, UploadError> {
        let op = self.catalog.operation(self.vault, id).await?;
        let update = ProgressUpdate {
            vault_id: self.vault,
            operation_id: id,
            expected_revision: op.revision,
            bytes_done,
        };
        Ok(OperationService::new(self.catalog.clone())
            .flush_progress(gate, update, now, false)
            .await?)
    }

    /// The staged copy of a confirmed upload. For one cancelled or failed while
    /// being sent see [`Self::settle`].
    pub async fn clean_completed(&self, id: OperationId) -> Result<(), UploadError> {
        let op = self.catalog.operation(self.vault, id).await?;
        if op.state != OperationState::Complete {
            return Err(CatalogError::InvalidTransition.into());
        }
        let stager = self.stager.clone().for_blob(blob(&op)?);
        if !op.parts.is_empty() {
            return Ok(tokio::task::spawn_blocking(move || stager.remove_parts(id))
                .await
                .map_err(|_| UploadError::Worker)??);
        }
        let staged = staged(&op)?;
        Ok(
            tokio::task::spawn_blocking(move || stager.remove_completed(id, &staged.path))
                .await
                .map_err(|_| UploadError::Worker)??,
        )
    }

    /// Whether the operation already has its staged copy.
    pub(crate) fn has_copy(&self, id: OperationId) -> bool {
        self.stager.has_copy(id)
    }

    /// Grows whenever staged space is given back or a part is confirmed.
    pub(crate) fn released(&self) -> u64 {
        self.stager.released()
    }

    /// Removes the staged copies nothing needs any more: those of completed
    /// operations and of closed ones that are not being sent. TDLib may still
    /// read the copy of a send of unknown outcome: it stays until
    /// [`Self::settle_closed`] has asked.
    /// Unpublished copies an interrupted run left go too. Returns how many
    /// operations gave space back.
    pub async fn clean_staging(&self) -> u64 {
        let stager = self.stager.clone();
        let _ = tokio::task::spawn_blocking(move || stager.remove_partial_copies()).await;
        let Some(before) = self.snapshot().await else {
            return 0;
        };
        let mut removed = Vec::new();
        for (&owner, &bytes) in &before.used {
            let Some(id) = owner else {
                continue;
            };
            let Ok(op) = self.catalog.operation(self.vault, id).await else {
                continue;
            };
            if op.state == OperationState::Complete {
                if matches!(op.intention.data, DataPlan::None) {
                    let stager = self.stager.clone();
                    let _ =
                        tokio::task::spawn_blocking(move || stager.remove_event_files(id)).await;
                } else {
                    let _ = self.clean_completed(id).await;
                }
            } else if closed_and_not_sending(&op) {
                let stager = self.stager.clone();
                let _ = tokio::task::spawn_blocking(move || stager.remove_all(id)).await;
            } else {
                continue;
            }
            removed.push((id, bytes));
        }
        let Some(after) = self.snapshot().await else {
            return 0;
        };
        let mut cleaned = 0;
        for (id, bytes) in removed {
            let left = after.used.get(&Some(id)).copied();
            // Only what is really gone counts; what stays is not expected to
            // go, so nothing waits for it.
            self.stager.set_stuck(id, left.is_some_and(|left| left > 0));
            if left.is_none_or(|left| left < bytes) {
                self.stager.note_released();
                cleaned += 1;
            }
        }
        cleaned
    }

    /// Stops the last send of a closed operation, if it still goes on, and
    /// removes its staged copy. True when it was stopped, false when there was
    /// nothing to stop; None when that is not known, and the copy stays.
    pub async fn settle(&self, id: OperationId, transport: &impl RemoteBackend) -> Option<bool> {
        let op = self.catalog.operation(self.vault, id).await.ok()?;
        let temporary = last_send(&op)?;
        self.stop(op, temporary, transport).await
    }

    /// Stops what a closed operation may still be sending, with 0 for a
    /// temporary id never heard of. Then its content is free to be uploaded
    /// again: one that had arrived stays on the channel, used by nothing.
    async fn stop(
        &self,
        op: OperationSnapshot,
        temporary: i64,
        transport: &impl RemoteBackend,
    ) -> Option<bool> {
        let id = op.intention.command.operation_id;
        let caption = self.sent_caption(&op).await.ok()?;
        let chat = self.chat().await.ok()?;
        let stopped = transport.cancel(chat, temporary, &caption).await.ok()?;
        if in_doubt(&op) {
            self.change(&op, OperationChange::SendStopped).await.ok()?;
        }
        let stager = self.stager.clone();
        // One still open, as TDLib may have it for a moment, goes next time.
        if let Ok(Ok(())) = tokio::task::spawn_blocking(move || stager.remove_all(id)).await {
            self.stager.note_released();
        }
        Some(stopped)
    }

    /// Stops what Telegram is sending of an open operation, to send it again
    /// later: TDLib goes on from the bytes it had sent. True when it was
    /// stopped; false when there was nothing to stop, as for a file that has
    /// just arrived; None when that is not known.
    pub async fn hold(&self, id: OperationId, transport: &impl RemoteBackend) -> Option<bool> {
        let op = self.catalog.operation(self.vault, id).await.ok()?;
        if !op.sends_data() {
            return Some(false);
        }
        let temporary = match op.part_in_flight() {
            Some(part) => part.temporary_message_id,
            None => op.transfer.as_ref()?.temporary_message_id,
        };
        let caption = self.sent_caption(&op).await.ok()?;
        let chat = self.chat().await.ok()?;
        let temporary = temporary.unwrap_or(0);
        let stopped = transport.cancel(chat, temporary, &caption).await.ok()?;
        if stopped {
            self.change(&op, OperationChange::SendHeld).await.ok()?;
        }
        Some(stopped)
    }

    /// The caption of the document being sent.
    async fn sent_caption(&self, op: &OperationSnapshot) -> Result<String, UploadError> {
        match op.part_in_flight() {
            Some(part) => self.part_caption(op, part.index, part.stored.is_some()),
            None => Ok(self.data_document(op).await?.caption),
        }
    }

    /// Whether an operation is closed while its last send may still go on.
    pub async fn may_be_sending(&self, id: OperationId) -> bool {
        let op = self.catalog.operation(self.vault, id).await;
        op.is_ok_and(|op| last_send(&op).is_some())
    }

    /// The closed operations whose staged copy waits for [`Self::settle`].
    pub async fn unsettled(&self) -> Vec<OperationId> {
        let mut found = Vec::new();
        for id in self.snapshot().await.into_iter().flat_map(|at| at.used) {
            if let (Some(id), _) = id
                && self.may_be_sending(id).await
            {
                found.push(id);
            }
        }
        found
    }

    /// Gives back the space of cancelled or failed sends that could not be
    /// settled at once, as without a connection. The first one left unknown
    /// ends the round: the others would wait for an answer in turn. Also
    /// those without a copy, when another upload waits for their content.
    pub async fn settle_closed(&self, transport: &impl RemoteBackend) {
        for id in self.unsettled().await {
            if self.settle(id, transport).await.is_none() {
                return;
            }
        }
        let blocking = self.catalog.blocking_sends(self.vault).await;
        for id in blocking.unwrap_or_default() {
            let Ok(op) = self.catalog.operation(self.vault, id).await else {
                return;
            };
            let temporary = last_send(&op).unwrap_or(0);
            if in_doubt(&op) && self.stop(op, temporary, transport).await.is_none() {
                return;
            }
        }
    }

    async fn snapshot(&self) -> Option<Snapshot> {
        let stager = self.stager.clone();
        tokio::task::spawn_blocking(move || stager.snapshot())
            .await
            .ok()?
            .ok()
    }

    /// How to wait, if `bytes` will fit once the staged files that are going
    /// to be removed are gone. `own` is what this operation itself will free.
    /// None when they will not, or staging cannot be read: the upload then
    /// fails as before.
    async fn wait_for_room(&self, id: OperationId, bytes: u64, own: u64) -> Option<UploadStep> {
        let at = self.snapshot().await?;
        let mut reclaimable = own;
        // Held by sends whose outcome is unknown, or that the user paused.
        let mut unresolved = 0_u64;
        for (&owner, &size) in &at.used {
            let Some(other) = owner.filter(|other| *other != id) else {
                continue;
            };
            if self.stager.is_stuck(other) {
                continue;
            }
            let Ok(op) = self.catalog.operation(self.vault, other).await else {
                continue;
            };
            // One to be asked about still gives its space back; one that
            // cannot be never does.
            let asked = last_send(&op).is_some();
            let kept = closed(&op) && !closed_and_not_sending(&op) && !asked;
            if !kept {
                // Sent parts it cannot remove are not coming back either.
                let held: u64 = if self.stager.parts_given_up(other) {
                    let stager = self.stager.clone();
                    let stager = match blob(&op) {
                        Ok(blob) => stager.for_blob(blob),
                        Err(_) => stager,
                    };
                    op.parts
                        .iter()
                        .filter(|part| part.phase == PartState::Complete)
                        .map(|part| stager.part_bytes_on_disk(other, part.index))
                        .sum()
                } else {
                    0
                };
                let freed = size.saturating_sub(held);
                reclaimable = reclaimable.saturating_add(freed);
                if asked
                    || matches!(
                        op.state,
                        OperationState::DataUnknown | OperationState::EventUnknown
                    )
                    || self.holds(&op)
                {
                    unresolved = unresolved.saturating_add(freed);
                }
            }
        }
        if !self.stager.could_fit(bytes, &at, reclaimable) {
            None
        } else if self.stager.could_fit(bytes, &at, reclaimable - unresolved) {
            Some(UploadStep::WaitingForSpace)
        } else {
            Some(UploadStep::WaitingForUnresolved)
        }
    }

    async fn data_document(&self, op: &OperationSnapshot) -> Result<ExpectedDocument, UploadError> {
        let staged = staged(op)?;
        let (bytes, sha256) = staged.stored.unwrap_or((staged.size, staged.sha256));
        let command = &op.intention.command;
        let (Action::CreateFile { blob_id, .. } | Action::AddFileVersion { blob_id, .. }) =
            command.action
        else {
            return Err(CatalogError::InvalidIntention.into());
        };
        Ok(ExpectedDocument {
            chat: self.chat().await?,
            caption: Marker::Data {
                vault_id: self.vault.into(),
                operation_id: command.operation_id.into(),
                blob_id: blob_id.into(),
            }
            .caption(staged.stored.is_some()),
            bytes,
            sha256,
        })
    }

    async fn check_archive_key(&self) -> Result<(), CatalogError> {
        let expected = self.catalog.vault(self.vault).await?.recipient_sha256;
        match (expected, self.stager.archive_key()) {
            (None, None) => Ok(()),
            (Some(expected), Some(key)) if key.recipient_sha256() == expected.into() => Ok(()),
            (Some(_), None) => Err(CatalogError::Locked),
            _ => Err(CatalogError::WrongKey),
        }
    }

    async fn chat(&self) -> Result<ChatId, CatalogError> {
        ChatId::new(self.catalog.vault(self.vault).await?.chat_id).ok_or(CatalogError::Corrupt)
    }

    async fn change(
        &self,
        op: &OperationSnapshot,
        change: OperationChange,
    ) -> Result<OperationSnapshot, CatalogError> {
        self.catalog
            .update_operation(OperationUpdate {
                vault_id: self.vault,
                operation_id: op.intention.command.operation_id,
                expected_revision: op.revision,
                change,
            })
            .await
    }

    async fn fail_staging(
        &self,
        op: &OperationSnapshot,
        error: StagingError,
    ) -> Result<UploadStep, UploadError> {
        let code = match error {
            StagingError::Budget | StagingError::Full => FailureCode::DiskBudget,
            StagingError::InvalidSource | StagingError::SourceChanged => FailureCode::SourceChanged,
            // Usually another application holds the file open: the user
            // closes it and retries. Nothing about the data is known.
            StagingError::Io => FailureCode::SourceUnreadable,
        };
        self.change(op, OperationChange::FailKnown { code }).await?;
        Err(error.into())
    }
}

fn closed(op: &OperationSnapshot) -> bool {
    matches!(op.state, OperationState::Failed | OperationState::Cancelled)
}

/// Whether the data of a cancelled operation may still reach the channel.
fn in_doubt(op: &OperationSnapshot) -> bool {
    op.state == OperationState::Cancelled
        && op
            .transfer
            .as_ref()
            .is_some_and(|transfer| transfer.phase == TransferState::Unknown)
}

/// True for a failed or cancelled operation that has no send going on: it
/// never started one, it was refused, or all it sent was confirmed.
fn closed_and_not_sending(op: &OperationSnapshot) -> bool {
    closed(op)
        && op.part_in_flight().is_none_or(|part| {
            // Refused by Telegram: an unknown outcome never becomes Failed.
            op.state == OperationState::Failed && part.temporary_message_id.is_none()
        })
        && op.transfer.as_ref().is_none_or(|transfer| {
            (transfer.temporary_message_id.is_none() || transfer.final_message_id.is_some())
                && !matches!(
                    transfer.phase,
                    TransferState::Sending | TransferState::Unknown
                )
        })
}

/// The temporary message of a closed operation that TDLib may still be
/// sending, reading the staged copy. A send that got none cannot be asked
/// about.
fn last_send(op: &OperationSnapshot) -> Option<i64> {
    if !closed(op) || closed_and_not_sending(op) {
        return None;
    }
    if op.parts.is_empty() {
        op.transfer.as_ref()?.temporary_message_id
    } else {
        op.part_in_flight()?.temporary_message_id
    }
}

fn staged(op: &OperationSnapshot) -> Result<StagedFile, CatalogError> {
    let transfer = op.transfer.as_ref().ok_or(CatalogError::Corrupt)?;
    Ok(StagedFile {
        path: transfer.staging_path.clone().ok_or(CatalogError::Corrupt)?,
        size: transfer.size.ok_or(CatalogError::Corrupt)?,
        sha256: transfer.sha256.ok_or(CatalogError::Corrupt)?,
        stored: transfer.stored,
    })
}

fn blob(op: &OperationSnapshot) -> Result<BlobId, CatalogError> {
    match op.intention.command.action {
        Action::CreateFile { blob_id, .. } | Action::AddFileVersion { blob_id, .. } => Ok(blob_id),
        _ => Err(CatalogError::InvalidIntention),
    }
}
