//! User cancellation (#16). A cancel never deletes a Telegram message and never
//! removes a frozen event from the chain: it stops cancellable local work,
//! records the request and reports what is still unresolved.
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    outbox::{OperationChange, OperationState, OperationUpdate, TransferState},
};
use gramvault_domain::{OperationId, VaultId};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// No event was assigned. `remote_copy_possible` marks a data send that
    /// may have published an orphan document; it stays tracked, not deleted.
    Cancelled {
        remote_copy_possible: bool,
    },
    /// The event was already frozen or its send is ambiguous: the request is
    /// recorded, the chain is reconciled first and may still complete.
    PendingReconciliation,
    /// History is not undone. Offer the trash as a new operation instead.
    AlreadyComplete,
    AlreadyCancelled,
    AlreadyFailed,
}

/// In-memory signals for work that is running now. The durable request is the
/// catalog transition; a signal only lets local staging stop early.
#[derive(Clone, Default)]
pub struct CancelRegistry {
    running: Arc<Mutex<HashMap<OperationId, watch::Sender<bool>>>>,
}

impl CancelRegistry {
    pub fn register(&self, id: OperationId) -> CancelToken {
        let (send, receive) = watch::channel(false);
        self.lock().insert(id, send);
        CancelToken(receive)
    }

    pub fn release(&self, id: OperationId) {
        self.lock().remove(&id);
    }

    /// Returns true when a running job was signalled.
    pub fn signal(&self, id: OperationId) -> bool {
        self.lock().get(&id).is_some_and(|s| s.send(true).is_ok())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<OperationId, watch::Sender<bool>>> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Clone)]
pub struct CancelToken(watch::Receiver<bool>);

impl CancelToken {
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn cancelled(&mut self) {
        while !*self.0.borrow_and_update() {
            if self.0.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

#[derive(Clone)]
pub struct CancelService {
    catalog: CatalogHandle,
    vault: VaultId,
    registry: CancelRegistry,
}

impl CancelService {
    pub fn new(catalog: CatalogHandle, vault: VaultId, registry: CancelRegistry) -> Self {
        Self {
            catalog,
            vault,
            registry,
        }
    }

    /// Idempotent: repeating the call reports the same resolved state and
    /// does not create further transitions.
    pub async fn cancel(&self, id: OperationId) -> Result<CancelOutcome, CatalogError> {
        for _ in 0..8 {
            let op = self.catalog.operation(self.vault, id).await?;
            let outcome = match op.state {
                OperationState::Complete => Some(CancelOutcome::AlreadyComplete),
                OperationState::Cancelled => Some(CancelOutcome::AlreadyCancelled),
                OperationState::Failed => Some(CancelOutcome::AlreadyFailed),
                _ if op.cancel_requested => Some(CancelOutcome::PendingReconciliation),
                _ => None,
            };
            if let Some(outcome) = outcome {
                return Ok(outcome);
            }
            match self
                .catalog
                .update_operation(OperationUpdate {
                    vault_id: self.vault,
                    operation_id: id,
                    expected_revision: op.revision,
                    change: OperationChange::Cancel,
                })
                .await
            {
                Ok(next) => {
                    self.registry.signal(id);
                    return Ok(if next.state == OperationState::Cancelled {
                        CancelOutcome::Cancelled {
                            remote_copy_possible: next
                                .transfer
                                .is_some_and(|t| t.phase == TransferState::Unknown),
                        }
                    } else {
                        CancelOutcome::PendingReconciliation
                    });
                }
                // A concurrent transition won; read the new state and decide again.
                Err(CatalogError::OperationChanged | CatalogError::InvalidTransition) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(CatalogError::OperationChanged)
    }
}
