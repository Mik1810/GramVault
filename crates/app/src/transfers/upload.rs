use super::{
    Prepared, StagedFile, Stager, StagingError,
    retry::{RetryDecision, RetryPolicy},
};
use crate::{
    committer::{Committer, EventTransport, SendOutcome},
    operations::{OperationService, ProgressGate},
    remote::{Document, DocumentSource, RemoteError},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    apply::{ApplyOutcome, ConfirmedEvent},
    outbox::{
        DataPlan, FailureCode, Intention, NextStep, OperationChange, OperationSnapshot,
        OperationState, OperationUpdate, PartPlan, PartState, ProgressUpdate, TransferState,
    },
};
use gramvault_domain::{Hash256, OperationId, VaultId, commands::Action};
use gramvault_protocol::{
    caption::Marker,
    scalars::{ChatId, RemoteLocator, WireInt},
};
use std::{future::Future, time::Instant};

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
}

#[derive(Clone)]
pub struct UploadService {
    catalog: CatalogHandle,
    vault: VaultId,
    stager: Stager,
    retry: RetryPolicy,
}

impl UploadService {
    pub fn new(catalog: CatalogHandle, vault: VaultId, stager: Stager) -> Self {
        Self {
            catalog,
            vault,
            stager,
            retry: RetryPolicy::default(),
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
                let stager = self.stager.clone();
                crate::debug_marks::mark("prepare_begin", id);
                let result = tokio::task::spawn_blocking(move || stager.prepare_any(id, &source))
                    .await
                    .map_err(|_| UploadError::Worker)?;
                crate::debug_marks::mark("prepare_end", id);
                let change = match result {
                    Ok(Prepared::Whole(staged)) => OperationChange::DataPrepared {
                        staging_path: staged.path,
                        size: staged.size,
                        sha256: staged.sha256,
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
        let stager = self.stager.clone();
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
        let name = self.display_name(&op).await;
        let outcome = transport
            .send_data(Document {
                chat: expected.chat,
                caption: expected.caption,
                source: DocumentSource::StagedFile(staged.path),
                name,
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
        let offset = part.offset(&op.parts);
        let stager = self.stager.clone();
        let staged = tokio::task::spawn_blocking(move || {
            stager.stage_part(id, &source, part.index, offset, part.size, part.sha256)
        })
        .await
        .map_err(|_| UploadError::Worker)?;
        let path = match staged {
            Ok(path) => path,
            Err(error) => return self.fail_staging(&op, error).await,
        };
        let sending = self
            .change(&op, OperationChange::BeginPartSend { index: part.index })
            .await?;
        let chat = self.chat().await?;
        let name = self
            .display_name(&op)
            .await
            .map(|name| format!("{name}.{:03}", part.index));
        let outcome = transport
            .send_data(Document {
                chat,
                caption: self.part_caption(&op, part.index)?,
                source: DocumentSource::StagedFile(path),
                name,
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
        let stager = self.stager.clone();
        // Best effort: whatever is left goes with the rest at completion.
        let _ = tokio::task::spawn_blocking(move || stager.remove_part(id, index)).await;
        Ok(match next.state {
            OperationState::ReadyToCommit => UploadStep::ReadyToCommit,
            OperationState::Cancelled => UploadStep::Rejected,
            _ => UploadStep::Prepared,
        })
    }

    fn part_caption(&self, op: &OperationSnapshot, index: u16) -> Result<String, UploadError> {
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
        .to_string())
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
        let expected = ExpectedDocument {
            chat: self.chat().await?,
            caption: self.part_caption(&op, part.index)?,
            bytes: part.size,
            sha256: part.sha256,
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
        let event = op.event.ok_or(CatalogError::Corrupt)?;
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
        let Some(remote) = transport.find_confirmed(expected).await? else {
            return Ok(None);
        };
        // Recovery test: event confirmed on Telegram, not yet in SQLite.
        crate::debug_marks::failpoint("event_confirmed");
        Ok(Some(
            Committer::new(self.catalog.clone(), self.vault)
                .confirm(ConfirmedEvent {
                    remote,
                    bytes: event.bytes,
                })
                .await?,
        ))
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

    /// Only confirmed completion permits automatic removal. In particular a
    /// cancelled or failed send may still have an untracked remote effect.
    pub async fn clean_completed(&self, id: OperationId) -> Result<(), UploadError> {
        let op = self.catalog.operation(self.vault, id).await?;
        if op.state != OperationState::Complete {
            return Err(CatalogError::InvalidTransition.into());
        }
        let stager = self.stager.clone();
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

    async fn data_document(&self, op: &OperationSnapshot) -> Result<ExpectedDocument, UploadError> {
        let staged = staged(op)?;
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
            .to_string(),
            bytes: staged.size,
            sha256: staged.sha256,
        })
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
            StagingError::Budget => FailureCode::DiskBudget,
            StagingError::InvalidSource | StagingError::SourceChanged => FailureCode::SourceChanged,
            // Usually another application holds the file open: the user
            // closes it and retries. Nothing about the data is known.
            StagingError::Io => FailureCode::SourceUnreadable,
        };
        self.change(op, OperationChange::FailKnown { code }).await?;
        Err(error.into())
    }
}

fn staged(op: &OperationSnapshot) -> Result<StagedFile, CatalogError> {
    let transfer = op.transfer.as_ref().ok_or(CatalogError::Corrupt)?;
    Ok(StagedFile {
        path: transfer.staging_path.clone().ok_or(CatalogError::Corrupt)?,
        size: transfer.size.ok_or(CatalogError::Corrupt)?,
        sha256: transfer.sha256.ok_or(CatalogError::Corrupt)?,
    })
}
