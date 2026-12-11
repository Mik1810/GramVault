use super::{CopyCheck, LiveVault, VaultError, copies::LocalCopies};
use crate::{
    cache::{self, CacheError, ExportOutcome},
    live_session::LiveSession,
    transfers::{DownloadError, discard_queued_assembly, queued_directory},
    user_error::UserError,
};
use gramvault_catalog::{
    CatalogError,
    content::ContentRef,
    downloads::{DownloadChange, DownloadJob, MAX_DOWNLOAD_BATCH},
};
use gramvault_domain::{JobId, LogicalName, NodeId};
use gramvault_protocol::scalars::Timestamp;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use tokio::task::JoinHandle;

#[derive(Default)]
pub(crate) struct DownloadRunner {
    job: Option<JobId>,
    copy: CopyCheck,
    target_check: Option<JoinHandle<bool>>,
    retry_at: Option<Instant>,
}

fn timestamp() -> Result<Timestamp, VaultError> {
    Timestamp::from_system_time(SystemTime::now()).ok_or(VaultError::Io)
}

impl LiveVault {
    pub(crate) async fn enqueue_downloads(
        &self,
        nodes: Vec<NodeId>,
        destination: PathBuf,
    ) -> Result<Value, VaultError> {
        if !destination.is_absolute() || !destination.is_dir() {
            return Err(CatalogError::InvalidOptions.into());
        }
        let queued = self
            .handle()
            .change_download(
                self.vault(),
                DownloadChange::Enqueue {
                    nodes,
                    destination,
                    at: timestamp()?,
                },
            )
            .await?;
        Ok(json!({ "queued": queued }))
    }

    pub(crate) async fn cancel_download(&self, job: JobId) -> Result<Value, VaultError> {
        let cancelled = self
            .handle()
            .change_download(self.vault(), DownloadChange::Cancel(job, timestamp()?))
            .await?;
        if cancelled == 0 {
            return Err(CatalogError::InvalidTransition.into());
        }
        Ok(json!({ "cancelled": true }))
    }

    pub(crate) async fn pending_downloads(&self) -> Result<u64, CatalogError> {
        self.handle().download_count(self.vault()).await
    }

    pub(super) async fn list_downloads(&self) -> Result<Value, CatalogError> {
        let catalog = self.handle();
        let active = catalog
            .downloads(self.vault(), true, MAX_DOWNLOAD_BATCH as u16)
            .await?;
        let recent = catalog.downloads(self.vault(), false, 30).await?;
        Ok(json!({ "active": active, "recent": recent }))
    }

    /// Run one durable download at a time. Return true when the visible queue changes.
    pub(crate) async fn step_download(
        &self,
        live: &mut LiveSession,
        runner: &mut DownloadRunner,
    ) -> Result<bool, VaultError> {
        let catalog = self.handle();
        let Some(job) = catalog.downloads(self.vault(), true, 1).await?.pop() else {
            *runner = DownloadRunner::default();
            return Ok(false);
        };
        if runner.job != Some(job.id) {
            *runner = DownloadRunner {
                job: Some(job.id),
                ..DownloadRunner::default()
            };
        }
        if job.state == "queued" {
            catalog
                .change_download(self.vault(), DownloadChange::Start(job.id))
                .await?;
            return Ok(true);
        }
        if runner.retry_at.is_some_and(|at| Instant::now() < at) {
            return Ok(false);
        }
        let (ok, result) = match self.deliver_queued(live, &job, runner).await {
            Ok(Some(path)) => (true, json!({ "saved": path.to_string_lossy() })),
            Ok(None) | Err(VaultError::Download(DownloadError::InProgress)) => {
                return Ok(false);
            }
            Err(VaultError::Download(
                DownloadError::Offline | DownloadError::DestinationUnavailable,
            )) => {
                runner.retry_at = Some(Instant::now() + Duration::from_secs(2));
                return Ok(false);
            }
            Err(_)
                if matches!(
                    queued_directory(&job.destination),
                    Err(DownloadError::DestinationUnavailable)
                ) =>
            {
                runner.retry_at = Some(Instant::now() + Duration::from_secs(2));
                return Ok(false);
            }
            Err(error) => (false, json!({ "error": UserError::from(error) })),
        };
        discard_queued_assembly(&job);
        catalog
            .change_download(
                self.vault(),
                DownloadChange::Finish {
                    job: job.id,
                    ok,
                    result,
                    at: timestamp()?,
                },
            )
            .await?;
        if let Ok(downloads) = self.downloads() {
            let _ = std::fs::remove_file(downloads.cache().queued_assembly_path(job.id));
        }
        *runner = DownloadRunner::default();
        Ok(true)
    }

    async fn deliver_queued(
        &self,
        live: &mut LiveSession,
        job: &DownloadJob,
        runner: &mut DownloadRunner,
    ) -> Result<Option<PathBuf>, VaultError> {
        let io_dir = queued_directory(&job.destination)?;
        let content = self.handle().blob_content(self.vault(), job.blob).await?;
        let copies = LocalCopies::new(&self.paths.config);
        let target = match &job.target {
            None => {
                if let Some(path) = runner
                    .copy
                    .poll(
                        &copies,
                        job.node,
                        &content,
                        &job.name,
                        &job.destination,
                        false,
                    )
                    .await?
                {
                    return Ok(Some(path));
                }
                self.plan_output(job).await?;
                return Ok(None);
            }
            Some(target) => target,
        };
        let name = cache::validated_name(target)?;
        let path = job.destination.join(name);
        if runner.target_check.is_some() || path_exists(&io_dir.join(name))? {
            match runner.verify_target(path.clone(), &content).await? {
                None => return Ok(None),
                Some(true) => {
                    copies.remember(job.node, job.blob, &job.name, &path);
                    return Ok(Some(path));
                }
                Some(false) => {
                    // Someone else occupied the name, or a previous output changed.
                    self.plan_output(job).await?;
                    return Ok(None);
                }
            }
        }
        let downloads = self.downloads()?;
        let docs = self.queue_documents(live).await?;
        match downloads.export_queued(job, &docs).await? {
            ExportOutcome::Written(path) => {
                copies.remember(job.node, job.blob, &job.name, &path);
                Ok(Some(path))
            }
            ExportOutcome::Skipped(_) => Ok(None), // Reconcile the race on the next step.
        }
    }

    async fn plan_output(&self, job: &DownloadJob) -> Result<(), VaultError> {
        let target = available_name(&job.destination, &job.name)?;
        self.handle()
            .change_download(self.vault(), DownloadChange::Target(job.id, target))
            .await?;
        Ok(())
    }
}

impl DownloadRunner {
    async fn verify_target(
        &mut self,
        path: PathBuf,
        content: &ContentRef,
    ) -> Result<Option<bool>, CacheError> {
        let (size, hash) = (content.size, content.sha256);
        let worker = self.target_check.get_or_insert_with(|| {
            tokio::task::spawn_blocking(move || {
                path.parent()
                    .and_then(|parent| parent.canonicalize().ok())
                    .zip(path.file_name())
                    .is_some_and(|(directory, name)| {
                        crate::transfers::verify_download(&directory.join(name), size, hash).is_ok()
                    })
            })
        });
        if !worker.is_finished() {
            return Ok(None);
        }
        let result = worker.await.map_err(|_| CacheError::Worker);
        self.target_check = None;
        result.map(Some)
    }
}

fn path_exists(path: &Path) -> Result<bool, CacheError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn available_name(directory: &Path, name: &LogicalName) -> Result<LogicalName, VaultError> {
    let io_dir = queued_directory(directory)?;
    let safe = cache::validated_name(name)?;
    for number in 0..10_000 {
        let name = if number == 0 {
            name.clone()
        } else {
            LogicalName::new(crate::folders::paths::numbered(safe, number))
                .map_err(|_| CacheError::InvalidName)?
        };
        if !path_exists(&io_dir.join(cache::validated_name(&name)?))? {
            return Ok(name);
        }
    }
    Err(CacheError::Io.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_download_picks_an_available_shortened_name() {
        let out = tempfile::tempdir().unwrap();
        let name = LogicalName::new(format!("{}xyz.pdf", "é".repeat(124))).unwrap();
        let original = out.path().join(name.as_str());
        std::fs::write(&original, b"keep this file").unwrap();
        let chosen = available_name(out.path(), &name).unwrap();
        assert_eq!(chosen.as_str(), format!("{} (1).pdf", "é".repeat(123)));
        assert_eq!(std::fs::read(original).unwrap(), b"keep this file");
    }
}
