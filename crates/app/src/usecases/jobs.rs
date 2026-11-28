//! Drives directory trash and restore jobs one item at a time. Each item's
//! operation ID is derived from the job and node, so a restarted job adopts
//! an operation submitted before a crash instead of submitting it twice.
use super::{OpsError, submit};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    jobs::{ItemState, Job, JobItemUpdate, JobKind, JobState},
    outbox::OperationState,
};
use gramvault_domain::{
    DomainError, JobId, NodeId, OperationId, VaultId,
    commands::{Action, Command},
    errors::ConflictReason,
};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobProgress {
    /// A new item operation was queued.
    Submitted(OperationId),
    /// The current item's operation is still in progress.
    Waiting(OperationId),
    /// External changes invalidated the plan; nothing was skipped. Resume
    /// after the tree is fixed, or cancel to release the lease.
    Paused {
        node: NodeId,
        reason: String,
    },
    Done,
    /// Complete, failed or cancelled.
    Finished(JobState),
    /// Driven by its own service (folder import), not by this runner.
    Delegated,
}

pub(crate) fn planned_operation(job: JobId, node: NodeId) -> OperationId {
    let mut digest = Sha256::new();
    digest.update(b"gramvault-job-item-v1");
    digest.update(job.as_bytes());
    digest.update(node.as_bytes());
    let mut bytes: [u8; 16] = digest.finalize()[..16].try_into().unwrap_or([1; 16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80; // UUID version 8: application-defined
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    OperationId::from_bytes(bytes).unwrap_or_else(|_| OperationId::new_random())
}

fn reason(error: &CatalogError) -> &'static str {
    match error {
        CatalogError::Domain(DomainError::Conflict {
            reason: ConflictReason::ActiveChildren,
            ..
        }) => "new_children",
        CatalogError::Domain(DomainError::NameConflict { .. }) => "name_conflict",
        CatalogError::Domain(DomainError::RevisionMismatch { .. }) => "node_changed",
        CatalogError::Domain(DomainError::Conflict {
            reason: ConflictReason::TrashedNode,
            ..
        }) => "parent_trashed",
        _ => "plan_invalid",
    }
}

#[derive(Clone)]
pub struct JobRunner {
    catalog: CatalogHandle,
    vault: VaultId,
}

impl JobRunner {
    pub fn new(catalog: CatalogHandle, vault: VaultId) -> Self {
        Self { catalog, vault }
    }

    async fn item(
        &self,
        job: JobId,
        node: NodeId,
        operation: Option<OperationId>,
        state: ItemState,
        error: Option<&str>,
    ) -> Result<(), CatalogError> {
        self.catalog
            .update_job_item(JobItemUpdate {
                vault_id: self.vault,
                job_id: job,
                node_id: node,
                operation_id: operation,
                state,
                error: error.map(str::to_owned),
            })
            .await
    }

    async fn stop(
        &self,
        job: &Job,
        state: JobState,
        node: NodeId,
        why: &str,
    ) -> Result<JobProgress, OpsError> {
        self.catalog
            .set_job_state(self.vault, job.job_id, state, Some(why.to_owned()))
            .await?;
        Ok(if state == JobState::Paused {
            JobProgress::Paused {
                node,
                reason: why.to_owned(),
            }
        } else {
            JobProgress::Finished(state)
        })
    }

    /// One bounded step. Call again after the scheduler completes the
    /// returned operation; a paused job stays paused until `resume`.
    pub async fn advance(&self, id: JobId) -> Result<JobProgress, OpsError> {
        let mut job = self.catalog.job(self.vault, id).await?;
        if job.kind == JobKind::Import {
            return Ok(if job.state.is_active() {
                JobProgress::Delegated
            } else {
                JobProgress::Finished(job.state)
            });
        }
        match job.state {
            JobState::Complete | JobState::Failed | JobState::Cancelled => {
                return Ok(JobProgress::Finished(job.state));
            }
            JobState::Paused => {
                let node = job.root;
                return Ok(JobProgress::Paused {
                    node,
                    reason: job.reason.unwrap_or_default(),
                });
            }
            JobState::Queued => {
                job = self
                    .catalog
                    .set_job_state(self.vault, id, JobState::Running, None)
                    .await?;
            }
            JobState::Running => {}
        }
        for item in self.catalog.job_items(self.vault, id).await? {
            match item.state {
                ItemState::Complete | ItemState::Skipped => continue,
                ItemState::Failed | ItemState::Cancelled => {
                    return self
                        .stop(&job, JobState::Failed, item.node_id, "item_failed")
                        .await;
                }
                ItemState::Running => {
                    let operation = item.operation_id.ok_or(CatalogError::Corrupt)?;
                    let op = self.catalog.operation(self.vault, operation).await?;
                    match op.state {
                        OperationState::Complete => {
                            self.item(id, item.node_id, None, ItemState::Complete, None)
                                .await?;
                        }
                        OperationState::Failed | OperationState::Cancelled => {
                            let code = op.failure.map_or("cancelled", |f| f.as_str());
                            self.item(id, item.node_id, None, ItemState::Failed, Some(code))
                                .await?;
                            return self
                                .stop(&job, JobState::Failed, item.node_id, "operation_failed")
                                .await;
                        }
                        _ => return Ok(JobProgress::Waiting(operation)),
                    }
                }
                ItemState::Queued => {
                    let operation = planned_operation(id, item.node_id);
                    match self.catalog.operation(self.vault, operation).await {
                        // Submitted before a crash, or by `restore` for the root.
                        Ok(_) => {
                            self.item(id, item.node_id, Some(operation), ItemState::Running, None)
                                .await?;
                            return Ok(JobProgress::Waiting(operation));
                        }
                        Err(CatalogError::NotFound) => {}
                        Err(error) => return Err(error.into()),
                    }
                    let node = self
                        .catalog
                        .node(self.vault, item.node_id)
                        .await?
                        .ok_or(OpsError::MissingNode)?;
                    let action = match job.kind {
                        JobKind::Trash if node.trashed => None,
                        JobKind::Restore if !node.trashed => None,
                        JobKind::Trash => Some(Action::Trash {
                            node_id: node.id,
                            expected_revision: node.revision,
                        }),
                        JobKind::Restore => Some(Action::Restore {
                            node_id: node.id,
                            expected_revision: node.revision,
                            parent_id: node.parent_id.ok_or(CatalogError::Corrupt)?,
                            name: node.name.clone().ok_or(CatalogError::Corrupt)?,
                        }),
                        // Returned above: imports are driven by ImportService.
                        JobKind::Import => return Ok(JobProgress::Delegated),
                    };
                    let Some(action) = action else {
                        // Already in the requested state: never act twice.
                        self.item(id, item.node_id, None, ItemState::Skipped, None)
                            .await?;
                        continue;
                    };
                    let command = Command {
                        operation_id: operation,
                        vault_id: self.vault,
                        action,
                    };
                    match submit(&self.catalog, command, node.id, node.revision).await {
                        Ok(_) => {}
                        Err(error @ CatalogError::Domain(_)) => {
                            return self
                                .stop(&job, JobState::Paused, node.id, reason(&error))
                                .await;
                        }
                        Err(error) => return Err(error.into()),
                    }
                    self.item(id, item.node_id, Some(operation), ItemState::Running, None)
                        .await?;
                    return Ok(JobProgress::Submitted(operation));
                }
            }
        }
        self.catalog
            .set_job_state(self.vault, id, JobState::Complete, None)
            .await?;
        Ok(JobProgress::Done)
    }

    /// Revalidates a paused job from its first unfinished item.
    pub async fn resume(&self, id: JobId) -> Result<JobProgress, OpsError> {
        let job = self.catalog.job(self.vault, id).await?;
        if job.state == JobState::Paused {
            self.catalog
                .set_job_state(self.vault, id, JobState::Running, None)
                .await?;
        }
        self.advance(id).await
    }

    /// Releases the lease; finished items stay as they are.
    pub async fn cancel(&self, id: JobId) -> Result<JobProgress, OpsError> {
        let job = self.catalog.job(self.vault, id).await?;
        if !job.state.is_active() {
            return Ok(JobProgress::Finished(job.state));
        }
        self.catalog
            .set_job_state(
                self.vault,
                id,
                JobState::Cancelled,
                Some("user_cancelled".into()),
            )
            .await?;
        Ok(JobProgress::Finished(JobState::Cancelled))
    }

    /// Advances every active job once, e.g. at startup before new intentions.
    pub async fn advance_all(&self) -> Result<Vec<(JobId, JobProgress)>, OpsError> {
        let mut progress = Vec::new();
        for job in self.catalog.active_jobs(self.vault).await? {
            progress.push((job.job_id, self.advance(job.job_id).await?));
        }
        Ok(progress)
    }
}
