//! Serial event dispatch over the durable catalog. The transport must associate
//! final receipts with the actual send and classify uncertainty conservatively.
use crate::transfers::RetryPolicy;
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    apply::{ApplyOutcome, ConfirmedEvent},
    outbox::{
        FailureCode, NextStep, OperationChange, OperationSnapshot, OperationState, OperationUpdate,
    },
};
use gramvault_domain::{OperationId, VaultId};
use gramvault_protocol::{
    caption::Marker,
    scalars::{ChatId, MessageId, RemoteLocator, Timestamp, WireInt},
};
use std::future::Future;

pub struct EventDocument {
    pub chat: ChatId,
    pub caption: String,
    pub bytes: Vec<u8>,
}

pub enum SendOutcome {
    Confirmed(RemoteLocator),
    Pending { temporary_message_id: i64 },
    KnownFailure { retry_at_ms: i64, code: FailureCode },
    Ambiguous,
}

pub trait EventTransport {
    fn send_event(&self, document: EventDocument) -> impl Future<Output = SendOutcome> + Send;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitStep {
    Idle,
    Reconcile(OperationId),
    Deferred {
        operation: OperationId,
        until_ms: i64,
    },
    Rejected(OperationId),
    Received(ApplyOutcome),
}

#[derive(Clone)]
pub struct Committer {
    catalog: CatalogHandle,
    vault: VaultId,
    retry: RetryPolicy,
}

impl Committer {
    pub fn new(catalog: CatalogHandle, vault: VaultId) -> Self {
        Self {
            catalog,
            vault,
            retry: RetryPolicy::default(),
        }
    }

    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Does one bounded unit of work. Only the caller that persists BeginEventSend
    /// can dispatch. Dropping its future leaves durable work for reconciliation.
    pub async fn advance(
        &self,
        now: Timestamp,
        now_ms: i64,
        transport: &impl EventTransport,
    ) -> Result<CommitStep, CatalogError> {
        let Some(mut op) = self.catalog.reserve_event(self.vault, now).await? else {
            return Ok(CommitStep::Idle);
        };
        let id = op.intention.command.operation_id;
        if let NextStep::WaitForRetry { not_before_ms } = op.next_step() {
            if now_ms < not_before_ms {
                return Ok(CommitStep::Deferred {
                    operation: id,
                    until_ms: not_before_ms,
                });
            }
            op = self
                .update(&op, OperationChange::ResumeRetry { now_ms })
                .await?;
        }
        match op.next_step() {
            NextStep::DispatchFrozenEvent => {}
            NextStep::ReconcileEvent => return Ok(CommitStep::Reconcile(id)),
            NextStep::Intervention => return Ok(CommitStep::Rejected(id)),
            NextStep::ApplyConfirmedEvent => {
                let chat = self.chat().await?;
                let event = op.event.ok_or(CatalogError::Corrupt)?;
                let message_id = event
                    .final_message_id
                    .and_then(MessageId::new)
                    .ok_or(CatalogError::Corrupt)?;
                return self
                    .confirm(ConfirmedEvent {
                        remote: RemoteLocator {
                            chat_id: chat,
                            message_id,
                        },
                        bytes: event.bytes,
                    })
                    .await
                    .map(CommitStep::Received);
            }
            _ => return Err(CatalogError::InvalidTransition),
        }
        let record = self.catalog.vault(self.vault).await?;
        let chat = ChatId::new(record.chat_id).ok_or(CatalogError::Corrupt)?;
        let mut sending = self.update(&op, OperationChange::BeginEventSend).await?;
        let event = sending.event.take().ok_or(CatalogError::Corrupt)?;
        let seq = WireInt::new(event.seq).ok_or(CatalogError::Corrupt)?;
        // `GV2 EVENT` with the sealed event in an encrypted archive (#90).
        let caption = Marker::Event {
            vault_id: self.vault.into(),
            operation_id: id.into(),
            seq,
        }
        .caption(record.is_encrypted());
        let document = EventDocument {
            chat,
            caption,
            bytes: event.bytes.clone(),
        };
        // Recovery test (STORAGE-03): the event is frozen with its seq and
        // the process ends before sending it, so another PC can take that
        // seq first.
        crate::debug_marks::failpoint("event_frozen");
        let result = transport.send_event(document).await;
        let (change, step) = match result {
            SendOutcome::Confirmed(remote) => {
                // Recovery test: event confirmed on Telegram, not yet in SQLite.
                crate::debug_marks::failpoint("event_confirmed");
                return self
                    .confirm(ConfirmedEvent {
                        remote,
                        bytes: event.bytes,
                    })
                    .await
                    .map(CommitStep::Received);
            }
            SendOutcome::Pending {
                temporary_message_id,
            } => (
                OperationChange::EventPending {
                    temporary_message_id,
                },
                CommitStep::Reconcile(id),
            ),
            SendOutcome::Ambiguous => (OperationChange::EventAmbiguous, CommitStep::Reconcile(id)),
            SendOutcome::KnownFailure { retry_at_ms, code } => {
                let at = self
                    .retry
                    .event_failure(id, code, sending.attempts, now_ms, retry_at_ms);
                (
                    OperationChange::RetryKnownFailure {
                        not_before_ms: at,
                        code,
                    },
                    CommitStep::Deferred {
                        operation: id,
                        until_ms: at,
                    },
                )
            }
        };
        match self.update(&sending, change).await {
            Ok(_) => Ok(step),
            Err(CatalogError::OperationChanged) => {
                // An update can be applied while the send RPC response is in
                // flight. Keep the already committed result in that case.
                let current = self.catalog.operation(self.vault, id).await?;
                if current.state == OperationState::Complete
                    && current.event.is_some_and(|frozen| {
                        frozen.hash == event.hash && frozen.bytes == event.bytes
                    })
                {
                    Ok(CommitStep::Received(ApplyOutcome::AlreadyApplied {
                        seq: event.seq,
                    }))
                } else {
                    Err(CatalogError::OperationChanged)
                }
            }
            Err(error) => Err(error),
        }
    }

    pub async fn confirm(&self, document: ConfirmedEvent) -> Result<ApplyOutcome, CatalogError> {
        self.catalog.apply_confirmed(self.vault, document).await
    }

    async fn chat(&self) -> Result<ChatId, CatalogError> {
        ChatId::new(self.catalog.vault(self.vault).await?.chat_id).ok_or(CatalogError::Corrupt)
    }

    async fn update(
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
}

#[cfg(test)]
mod tests;
