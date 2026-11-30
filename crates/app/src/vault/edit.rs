//! Explorer edits on the real channel (#25): new folder, rename, trash and
//! restore. Each one records a metadata intention through the core use cases
//! (validated now and again before the event is frozen) and returns: the
//! background steps of the driver confirm it on the channel, so a long
//! upload ahead in the queue never blocks the window. Directory trash and
//! restore are jobs advanced one item per step.
use super::{DRAIN_LIMIT, LiveVault, VaultError};
use crate::live_session::LiveSession;
use crate::operations::OperationService;
use crate::usecases::{FileOps, JobProgress, JobRunner, RestoreTarget, Started};
use gramvault_catalog::{
    CatalogError,
    outbox::{DataPlan, Intention},
};
use gramvault_domain::{
    JobId, LogicalName, NodeId, OperationId,
    commands::{Action, Command},
};
use serde_json::{Value, json};
use std::time::Instant;

fn name(text: &str) -> Result<LogicalName, VaultError> {
    Ok(LogicalName::new(text).map_err(CatalogError::from)?)
}

impl LiveVault {
    fn ops(&self) -> FileOps {
        FileOps::new(self.handle(), self.vault())
    }

    /// The edit is recorded and queued; background steps confirm it on the
    /// channel, so a long upload ahead of it never blocks the window.
    async fn edited(&self, extra: Value) -> Result<Value, VaultError> {
        let mut report = json!({ "queued": true, "pending": self.pending_operations().await? });
        if let (Some(report), Value::Object(extra)) = (report.as_object_mut(), extra) {
            report.extend(extra);
        }
        Ok(report)
    }

    /// Creates an empty folder below `parent` (the vault root by default).
    pub async fn create_folder(
        &self,
        parent: Option<NodeId>,
        text: &str,
    ) -> Result<Value, VaultError> {
        let node = NodeId::new_random();
        let parent = parent.unwrap_or(self.seed.root_id);
        let text = name(text)?;
        self.ops().name_free(parent, &text).await?;
        let command = Command {
            operation_id: OperationId::new_random(),
            vault_id: self.vault(),
            action: Action::CreateDirectory {
                node_id: node,
                parent_id: parent,
                name: text,
            },
        };
        // Name collisions are reported before anything is queued.
        self.handle().validate(command.clone()).await?;
        OperationService::new(self.handle())
            .submit(Intention::new(command, DataPlan::None))
            .await?;
        self.edited(json!({ "node": node })).await
    }

    pub async fn rename(&self, node: NodeId, text: &str) -> Result<Value, VaultError> {
        self.ops().rename(node, name(text)?).await?;
        self.edited(json!({})).await
    }

    /// Moves a node below `parent`. Cycles, depth and name collisions are
    /// checked by the catalog before anything is queued.
    pub async fn move_node(&self, node: NodeId, parent: NodeId) -> Result<Value, VaultError> {
        self.ops().move_to(node, parent).await?;
        self.edited(json!({})).await
    }

    pub async fn trash(&self, node: NodeId) -> Result<Value, VaultError> {
        let started = self.ops().trash(node).await?;
        self.finish(started).await
    }

    /// Removes nodes in the trash from the archive (`None`: the whole
    /// trash); with `delete_remote`, also their data from the channel.
    pub async fn purge(
        &self,
        nodes: Option<Vec<NodeId>>,
        delete_remote: bool,
    ) -> Result<Value, VaultError> {
        let count = self.ops().purge(nodes, delete_remote).await?;
        self.edited(json!({ "job": Value::Null, "purged": count }))
            .await
    }

    /// Restores to the original folder and name; a collision is reported.
    pub async fn restore_node(&self, node: NodeId) -> Result<Value, VaultError> {
        let started = self.ops().restore(node, RestoreTarget::default()).await?;
        self.finish(started).await
    }

    /// A folder becomes a job that background steps advance item by item.
    async fn finish(&self, started: Started) -> Result<Value, VaultError> {
        match started {
            Started::Operation(_) => self.edited(json!({ "job": Value::Null })).await,
            Started::Job(job) => self.edited(json!({ "job": job.job_id })).await,
        }
    }

    /// Trash and restore jobs left queued or running (e.g. by a crash or a
    /// closed window). Paused jobs wait for the user: the tree changed.
    pub async fn resumable_jobs(&self) -> Result<Vec<JobId>, VaultError> {
        Ok(self
            .handle()
            .active_jobs(self.vault())
            .await?
            .into_iter()
            .filter(|job| {
                job.kind != gramvault_catalog::jobs::JobKind::Import
                    && job.state != gramvault_catalog::jobs::JobState::Paused
            })
            .map(|job| job.job_id)
            .collect())
    }

    /// Closes import jobs whose items are all settled. An import job is
    /// completed by whoever finishes its last upload: the CLI import, the
    /// background queue or a resumed drain. Until then it guards its folder
    /// from moves, so a job left running would block edits forever.
    /// Returns how many jobs were closed.
    pub async fn settle_imports(&self) -> Result<u64, VaultError> {
        let importer = crate::folders::ImportService::new(self.handle(), self.uploads()?);
        let mut closed = 0;
        for job in self.handle().active_jobs(self.vault()).await? {
            if job.kind == gramvault_catalog::jobs::JobKind::Import
                && importer.summary(job.job_id).await?.pending == 0
            {
                closed += 1;
            }
        }
        Ok(closed)
    }

    /// Resumes every interrupted trash or restore job; each item operation
    /// adopts what was submitted before the interruption, never twice.
    pub async fn resume_jobs(&self, live: &mut LiveSession) -> Result<Value, VaultError> {
        let mut outcomes = Vec::new();
        for job in self.resumable_jobs().await? {
            outcomes.push(self.run_job(live, job).await?);
        }
        Ok(json!({ "jobs": outcomes }))
    }

    /// Advances a trash or restore job until it ends or pauses. Every item
    /// operation is confirmed on the channel before the next one is planned.
    async fn run_job(&self, live: &mut LiveSession, job: JobId) -> Result<Value, VaultError> {
        let runner = JobRunner::new(self.handle(), self.vault());
        let started = Instant::now();
        let mut items = 0u64;
        loop {
            match runner.advance(job).await? {
                JobProgress::Submitted(_) => {
                    items += 1;
                    self.drain(live).await?;
                }
                JobProgress::Waiting(_) => {
                    self.drain(live).await?;
                }
                JobProgress::Done => return Ok(json!({ "job": "complete", "items": items })),
                JobProgress::Finished(state) => {
                    return Ok(
                        json!({ "job": format!("{state:?}").to_lowercase(), "items": items }),
                    );
                }
                // External changes: nothing is skipped; the job keeps its lease.
                JobProgress::Paused { reason, .. } => {
                    return Ok(json!({ "job": "paused", "reason": reason, "items": items }));
                }
                JobProgress::Delegated => return Ok(json!({ "job": "delegated" })),
            }
            if started.elapsed() > DRAIN_LIMIT {
                return Err(VaultError::Pending);
            }
        }
    }
}
