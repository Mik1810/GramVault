use super::{CopyCheck, LiveVault, VaultError, copies::LocalCopies};
use crate::{
    cache::{self, CacheError, ExportOutcome},
    live_session::LiveSession,
    stream::OpenStream,
    transfers::{
        DownloadError, abandon_download, abandon_queued_assembly, discard_queued_assembly,
        give_up_queued_assembly, queued_directory,
        reach::{self, Found},
        release_kept,
    },
    usecases::{FileOps, OpsError},
    user_error::UserError,
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    content::ContentRef,
    downloads::{DownloadChange, DownloadJob, MAX_DOWNLOAD_BATCH},
};
use gramvault_domain::{BlobId, JobId, LogicalName, NodeId, VaultId, VersionId};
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
    /// Since when its folder has not answered.
    silent: Option<Instant>,
}

fn timestamp() -> Result<Timestamp, VaultError> {
    Timestamp::from_system_time(SystemTime::now()).ok_or(VaultError::Io)
}

async fn abandon_content(
    live: &mut LiveSession,
    content: &ContentRef,
    shared: bool,
    player: Option<&OpenStream>,
) {
    let parts = content.parts.iter().map(|part| part.locator);
    for document in content.copies.iter().map(|copy| copy.locator).chain(parts) {
        abandon_download(live, document, shared, player).await;
    }
}

impl LiveVault {
    /// Whether downloads can be queued for `destination`. One that does not
    /// answer is accepted: the queue waits for it, the commands do not.
    async fn accepts(&self, destination: &Path) -> Result<(), VaultError> {
        if !destination.is_absolute()
            || matches!(
                reach::answer(destination).await,
                Some(Found::Away | Found::Other)
            )
        {
            return Err(CatalogError::InvalidOptions.into());
        }
        Ok(())
    }

    /// Looks at a folder chosen by the user before it is used: `InProgress`
    /// while it does not answer.
    pub(super) async fn reached(&self, folder: &Path) -> Result<Found, DownloadError> {
        let wait = !self.background.get();
        let found = self.folders.look(folder, wait).await;
        found.ok_or(DownloadError::InProgress)
    }

    /// Whether `folder` was asked and does not answer.
    pub(crate) fn silent(&self, folder: &Path) -> bool {
        self.folders.pending(folder)
    }

    pub(crate) async fn enqueue_downloads(
        &self,
        nodes: Vec<NodeId>,
        destination: PathBuf,
    ) -> Result<Value, VaultError> {
        self.accepts(&destination).await?;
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

    pub(crate) async fn enqueue_version(
        &self,
        node: NodeId,
        version: VersionId,
        label: &str,
        destination: PathBuf,
    ) -> Result<Value, VaultError> {
        self.accepts(&destination).await?;
        let queued = FileOps::new(self.handle(), self.vault())
            .download_version(node, version, label, destination, timestamp()?)
            .await?;
        Ok(json!({ "queued": u8::from(queued) }))
    }

    /// Takes a download off the queue. One already running stops, and what it
    /// had fetched is deleted; `shared` and `player` as in `abandon_download`.
    /// The answer is `cancelled: false` when it had already ended.
    pub(crate) async fn cancel_download(
        &self,
        live: &mut LiveSession,
        job: JobId,
        shared: bool,
        player: Option<&OpenStream>,
    ) -> Result<Value, VaultError> {
        let catalog = self.handle();
        // Only the first of the queue can be running.
        let running = catalog
            .downloads(self.vault(), true, 1)
            .await?
            .pop()
            .filter(|first| first.id == job && first.state == "running");
        // Recorded first: whatever happens next, it does not start again.
        let changed = catalog
            .change_download(self.vault(), DownloadChange::Cancel(job, timestamp()?))
            .await?;
        if changed == 0 {
            let ended = catalog
                .downloads(self.vault(), false, 30)
                .await?
                .into_iter()
                .find(|ended| ended.id == job)
                .ok_or(CatalogError::InvalidTransition)?;
            // Asked twice, it is still cancelled.
            return Ok(json!({ "cancelled": ended.state == "cancelled" }));
        }
        if let Some(job) = running {
            live.set_download_frame(None);
            if let Ok(content) = catalog.blob_content(self.vault(), job.blob).await {
                abandon_content(live, &content, shared, player).await;
            }
            abandon_queued_assembly(&self.disk, &self.attempts, job);
        }
        Ok(json!({ "cancelled": true }))
    }

    /// A download outside the queue is over without its file: TDLib does not go
    /// on with it. What it had fetched stays, for whoever asks again.
    pub(crate) async fn give_up_download(
        &self,
        live: &mut LiveSession,
        node: NodeId,
        destination: &Path,
    ) {
        live.set_download_frame(None);
        if let Ok(content) = self.handle().node_content(self.vault(), node).await {
            if let Ok(downloads) = self.downloads() {
                downloads.give_up(content.blob_id, destination).await;
            }
            abandon_content(live, &content, true, None).await;
        }
    }

    /// A download outside the queue ended without its file, for good.
    pub(crate) async fn abandon_file(
        &self,
        live: &mut LiveSession,
        blob: BlobId,
        destination: &Path,
    ) {
        if let Ok(downloads) = self.downloads() {
            downloads.abandon(blob, destination).await;
        }
        self.release_content(live, blob).await;
    }

    /// The file an export was at is not wanted any more; `shared` and
    /// `player` as in `abandon_download`.
    pub(super) async fn abandon_export_file(
        &self,
        live: &mut LiveSession,
        blob: BlobId,
        folder: &Path,
        shared: bool,
        player: Option<&OpenStream>,
    ) {
        live.set_download_frame(None);
        if let Ok(content) = self.handle().blob_content(self.vault(), blob).await {
            abandon_content(live, &content, shared, player).await;
        }
        if let Ok(downloads) = self.downloads() {
            downloads.abandon(blob, folder).await;
        }
    }

    /// The copies of a content kept for its work. One no longer known, as when
    /// its file was deleted for good, cannot tell which: then all.
    async fn release_content(&self, live: &mut LiveSession, blob: BlobId) {
        let documents = match self.handle().blob_content(self.vault(), blob).await {
            Ok(content) => {
                let parts = content.parts.iter().map(|part| part.locator);
                let copies = content.copies.iter().map(|copy| copy.locator);
                copies.chain(parts).collect()
            }
            Err(_) => live.all_kept(),
        };
        release_kept(live, documents).await;
    }

    /// Deletes what cancelled downloads left in a folder that was away, such
    /// as on a USB drive. Not waited for: a network folder can take long.
    pub(super) async fn clear_cancelled_downloads(&self) {
        let Ok(ended) = self.handle().downloads(self.vault(), false, 30).await else {
            return;
        };
        drop(tokio::task::spawn_blocking(move || {
            for job in ended.iter().filter(|job| job.state == "cancelled") {
                discard_queued_assembly(job);
            }
        }));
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
            if runner.job.is_some() {
                live.set_download_frame(None);
            }
            *runner = DownloadRunner::default();
            return Ok(false);
        };
        if runner.job != Some(job.id) {
            // The job before is no longer the first: its bar goes with it.
            if runner.job.is_some() {
                live.set_download_frame(None);
            }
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
        let before = live.leave_when_offline(true);
        let delivered = self.deliver_queued(live, &job, runner).await;
        live.leave_when_offline(before);
        let (ok, result) = match delivered {
            Ok(Some(path)) => (true, json!({ "saved": path.to_string_lossy() })),
            Ok(None)
            | Err(VaultError::Download(DownloadError::InProgress) | VaultError::NoConnection) => {
                return Ok(false);
            }
            Err(VaultError::Download(DownloadError::Offline)) => {
                runner.retry_at = Some(Instant::now() + Duration::from_secs(2));
                return Ok(false);
            }
            Err(VaultError::Download(DownloadError::DestinationUnavailable)) => {
                give_up_queued_assembly(&self.disk, &job);
                runner.folder_away();
                runner.retry_at = Some(Instant::now() + Duration::from_secs(2));
                return Ok(false);
            }
            // Deleted for good while it waited: the destination, there or not,
            // changes nothing, and the next downloads go on.
            Err(error @ VaultError::Ops(OpsError::VersionUnavailable)) => {
                (false, json!({ "error": UserError::from(error) }))
            }
            Err(_)
                if matches!(
                    reach::answer(&job.destination).await,
                    None | Some(Found::Away)
                ) =>
            {
                give_up_queued_assembly(&self.disk, &job);
                runner.folder_away();
                runner.retry_at = Some(Instant::now() + Duration::from_secs(2));
                return Ok(false);
            }
            Err(error) => (false, json!({ "error": UserError::from(error) })),
        };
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
        // It can end while a work on it goes on, as when the file is deleted
        // for good or its name is found taken by the same bytes.
        let blob = job.blob;
        abandon_queued_assembly(&self.disk, &self.attempts, job);
        self.release_content(live, blob).await;
        *runner = DownloadRunner::default();
        Ok(true)
    }

    async fn deliver_queued(
        &self,
        live: &mut LiveSession,
        job: &DownloadJob,
        runner: &mut DownloadRunner,
    ) -> Result<Option<PathBuf>, VaultError> {
        let content = queued_content(&self.handle(), self.vault(), job).await?;
        let found = match self.reached(&job.destination).await {
            Ok(found) => found,
            Err(error) => {
                runner.silent.get_or_insert_with(Instant::now);
                return Err(error.into());
            }
        };
        // A slow folder is not one that was away.
        let silent = runner.silent.take();
        if silent.is_some_and(|since| since.elapsed() >= Duration::from_secs(2)) {
            runner.folder_away();
        }
        if found == Found::Away {
            return Err(DownloadError::DestinationUnavailable.into());
        }
        let io_dir = queued_directory(&job.destination)?;
        let copies = LocalCopies::new(&self.paths.config);
        let target = match &job.target {
            None => {
                if stands_for_the_file(job)
                    && let Some(path) = runner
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
                    remember(&copies, job, &path);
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
        let docs = self.reading(live).await?;
        match downloads.export_queued(job, &docs).await? {
            ExportOutcome::Written(path) => {
                remember(&copies, job, &path);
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
    /// What was found there may not be when the folder is back.
    fn folder_away(&mut self) {
        self.copy = CopyCheck::default();
        self.target_check = None;
    }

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

/// What a queued job must write; gone when its file was deleted for good.
async fn queued_content(
    catalog: &CatalogHandle,
    vault: VaultId,
    job: &DownloadJob,
) -> Result<ContentRef, VaultError> {
    match catalog.blob_content(vault, job.blob).await {
        Err(CatalogError::NotFound) => Err(OpsError::VersionUnavailable.into()),
        content => Ok(content?),
    }
}

/// An earlier version is never the copy of its file on this PC (#115).
fn stands_for_the_file(job: &DownloadJob) -> bool {
    !job.earlier
}

fn remember(copies: &LocalCopies, job: &DownloadJob, path: &Path) {
    if stands_for_the_file(job) {
        copies.remember(job.node, job.blob, &job.name, path);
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
    fn an_earlier_version_is_not_remembered_as_the_copy_of_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, b"notes").unwrap();
        let mut job = DownloadJob {
            id: JobId::new_random(),
            node: NodeId::new_random(),
            blob: gramvault_domain::BlobId::new_random(),
            name: LogicalName::new("notes.txt").unwrap(),
            bytes: 5,
            destination: dir.path().to_owned(),
            target: None,
            parts_done: 0,
            earlier: true,
            state: "running".into(),
            at: String::new(),
            result: None,
        };
        let copies = LocalCopies::new(dir.path());
        let registry = dir.path().join("local-copies.json");
        remember(&copies, &job, &path);
        assert!(!registry.exists());
        job.earlier = false;
        remember(&copies, &job, &path);
        assert!(registry.exists());
    }

    #[test]
    fn a_cancelled_download_leaves_only_whole_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut job = DownloadJob {
            id: JobId::new_random(),
            node: NodeId::new_random(),
            blob: gramvault_domain::BlobId::new_random(),
            name: LogicalName::new("film.mp4").unwrap(),
            bytes: 5,
            destination: dir.path().to_owned(),
            target: Some(LogicalName::new("film.mp4").unwrap()),
            parts_done: 1,
            earlier: false,
            state: "cancelled".into(),
            at: String::new(),
            result: None,
        };
        let part = dir.path().join(format!(".gramvault-{}.part", job.id));
        let others = [
            dir.path().join("film.mp4"),
            dir.path()
                .join(format!(".gramvault-{}.part", JobId::new_random())),
        ];
        for path in others.iter().chain([&part]) {
            std::fs::write(path, b"bytes").unwrap();
        }
        discard_queued_assembly(&job);
        assert!(!part.exists());
        assert!(others.iter().all(|path| path.exists()));
        // The folder is away: nothing to do, and nothing goes wrong.
        job.destination = dir.path().join("away");
        discard_queued_assembly(&job);
    }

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
