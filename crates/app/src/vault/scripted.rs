//! The open archive for a caller that waits for the answer, as the command
//! line does (#128). Reading sends nothing to the channel and leaves nothing
//! to be resumed. Uploading goes through the queue of the app, the only one:
//! what the app left there goes too, except for its import of the Saved
//! Messages; nothing is ever deleted from the channel.
use super::{LiveVault, VaultError};
use crate::{
    cache::{Conflict, ExportOutcome},
    folders::{ExportReport, export_folder},
    live_session::LiveSession,
};
use gramvault_catalog::{jobs::ItemState, outbox::OperationState};
use gramvault_domain::{NodeId, OperationId, commands::Action};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

/// How an upload went.
#[derive(Debug, Default)]
pub struct Uploaded {
    /// Confirmed on the channel.
    pub files: u64,
    pub folders: u64,
    /// `{name, reason}` of what was not even queued.
    pub skipped: Vec<Value>,
    /// `{name, kind, reason}` of what was queued and did not succeed.
    pub failed: Vec<Value>,
    /// Changes the app had left in the queue, confirmed meanwhile.
    pub also_sent: u64,
    /// What is still in the queue, for the app or the next upload.
    pub still_queued: u64,
    /// Why the queue stopped before these files were all through.
    pub stopped: Option<String>,
}

impl Uploaded {
    pub fn complete(&self) -> bool {
        self.skipped.is_empty() && self.failed.is_empty() && self.stopped.is_none()
    }
}

impl LiveVault {
    /// The current version of the file `node` into `destination`. A name
    /// already taken there is never overwritten.
    pub async fn download_file(
        &self,
        live: &mut LiveSession,
        node: NodeId,
        destination: &Path,
    ) -> Result<ExportOutcome, VaultError> {
        let downloads = self.downloads()?;
        let docs = self.reading(live).await?;
        Ok(downloads
            .export_node(node, destination, Conflict::Rename, &docs)
            .await?)
    }

    /// The folder `node` (None: the whole archive) into a new folder inside
    /// `destination`, with its manifest, checked at the end.
    pub async fn export_subtree(
        &self,
        live: &mut LiveSession,
        node: Option<NodeId>,
        destination: &Path,
    ) -> Result<ExportReport, VaultError> {
        let downloads = self.downloads()?;
        let (handle, vault) = (self.handle(), self.vault());
        let docs = self.reading(live).await?;
        Ok(export_folder(&downloads, &handle, vault, node, destination, &docs, None).await?)
    }

    /// Uploads `paths` into the folder `parent` (None: the archive's own) and
    /// waits until they are confirmed. What was queued stays so when this
    /// stops halfway.
    pub async fn upload_paths(
        &self,
        live: &mut LiveSession,
        paths: Vec<PathBuf>,
        parent: Option<NodeId>,
    ) -> Result<Uploaded, VaultError> {
        self.leave_saved(live).await?;
        let before = self.whole_queue().await?;
        let mut job = self.begin_import(paths, parent);
        let report = loop {
            live.drain_updates()?;
            if let Some(report) = self.import_step(&mut job).await? {
                break report;
            }
        };
        let mut uploaded = Uploaded {
            skipped: report["skipped"].as_array().cloned().unwrap_or_default(),
            ..Uploaded::default()
        };
        // Inside the folders, by their path there.
        for id in job.jobs() {
            for item in self
                .handle()
                .job_items(self.vault(), id)
                .await
                .unwrap_or_default()
            {
                if item.state == ItemState::Skipped {
                    uploaded.skipped.push(json!({
                        "name": item.source,
                        "reason": item.error,
                    }));
                }
            }
        }
        let ours: Vec<OperationId> = (self.whole_queue().await?.into_iter())
            .filter(|id| !before.contains(id))
            .collect();
        // With nothing of its own to send it does not run the queue at all.
        if !ours.is_empty()
            && let Err(error) = self.drain_until(live, Some(ours.clone())).await
        {
            uploaded.stopped = Some(error.to_string());
        }
        self.settle_imports().await?;
        uploaded.failed = self.settled(&ours).await.1;
        for id in &ours {
            let op = self.handle().operation(self.vault(), *id).await?;
            if op.state == OperationState::Complete {
                match op.intention.command.action {
                    Action::CreateDirectory { .. } => uploaded.folders += 1,
                    _ => uploaded.files += 1,
                }
            }
        }
        for id in &before {
            let op = self.handle().operation(self.vault(), *id).await?;
            uploaded.also_sent += u64::from(op.state == OperationState::Complete);
        }
        uploaded.still_queued = self.whole_queue().await?.len() as u64;
        Ok(uploaded)
    }

    async fn whole_queue(&self) -> Result<HashSet<OperationId>, VaultError> {
        let mut all = HashSet::new();
        let mut after = None;
        loop {
            let page = (self.handle())
                .pending_operations(self.vault(), after, 1000)
                .await?;
            all.extend(page.items.iter().map(|item| item.operation_id));
            after = page.next;
            if after.is_none() {
                return Ok(all);
            }
        }
    }
}
