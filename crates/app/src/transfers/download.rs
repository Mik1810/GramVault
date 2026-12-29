//! Download, open and export of catalog files (#17). Every download is
//! rebuilt in the folder the user chose and takes its name only once its
//! size and SHA-256 match the catalog; GramVault keeps no other copy.
use crate::{
    cache::{self, CacheError, Conflict, DownloadArea, ExportOutcome},
    folders::ExportChecks,
    remote::{RemoteBackend, RemoteError},
    transfer_progress::Frame,
    transfers::{
        StagingError,
        disk::{DiskWork, Look, Stop},
        reach::{self, Found},
    },
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    content::ContentRef,
    downloads::{DownloadChange, DownloadJob},
    queries::RemoteAvailability,
};
use gramvault_domain::{BlobId, Hash256, LogicalName, NodeId, VaultId};
use gramvault_protocol::{
    crypto::ArchiveKey,
    scalars::{RemoteLocator, Timestamp},
};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::SystemTime,
};

/// Writes one physical copy to an exclusive new file at `staging`. The
/// implementation re-reads the message for a fresh file reference instead of
/// trusting a stored TDLib file ID.
pub trait DownloadTransport {
    fn download(
        &self,
        locator: RemoteLocator,
        expected_bytes: u64,
        staging: PathBuf,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send;

    /// For the progress bar only (#87): the part of a file in parts about to
    /// be downloaded, `None` once the file is done. Ignored by default.
    fn download_frame(&self, _frame: Option<Frame>) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// The bytes of this document were checked and are where they belong, or
    /// are of no use: a copy kept for an interrupted work can go.
    fn downloaded(&self, _locator: RemoteLocator) -> impl Future<Output = ()> + Send {
        async {}
    }
}

impl<T: RemoteBackend> DownloadTransport for T {
    fn download(
        &self,
        locator: RemoteLocator,
        expected_bytes: u64,
        staging: PathBuf,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send {
        self.download_document(locator, staging, expected_bytes)
    }

    fn download_frame(&self, frame: Option<Frame>) -> impl Future<Output = ()> + Send {
        RemoteBackend::download_frame(self, frame)
    }

    fn downloaded(&self, locator: RemoteLocator) -> impl Future<Output = ()> + Send {
        self.release_document(locator)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error("no accessible copy of this file is known")]
    NoCopy,
    #[error("access to the vault channel was denied")]
    Denied,
    #[error("Telegram is unreachable; only files already downloaded can be opened")]
    Offline,
    #[error("the download destination is temporarily unavailable")]
    DestinationUnavailable,
    #[error("every copy failed verification; the file was not opened")]
    Corrupt,
    #[error("saved, but Windows has no app associated with the file")]
    Open,
    /// TDLib is still downloading: the same call completes later.
    #[error("download still in progress")]
    InProgress,
}

/// Bytes that differ from the catalog's are reported like a copy that failed.
fn placed(error: CacheError) -> DownloadError {
    match error {
        CacheError::Corrupt => DownloadError::Corrupt,
        error => error.into(),
    }
}

/// How a work on the file being rebuilt ended. With a large file it goes on
/// beside the other commands, and the next call takes it from here (#137).
pub(crate) enum Step {
    Appended(Appended),
    /// Read again whole. `copy` is the document it came from, if one.
    Verified {
        copy: Option<RemoteLocator>,
        result: Result<fs::Metadata, CacheError>,
    },
}

/// A document added to the file being rebuilt, as its `index`-th part.
pub(crate) struct Appended {
    index: usize,
    locator: RemoteLocator,
    result: Result<bool, StagingError>,
}

/// What is known of a file being rebuilt between two calls, until it ends.
#[derive(Default)]
pub(crate) struct Attempt {
    /// Copies whose bytes were not the expected ones.
    refused: Vec<RemoteLocator>,
    /// A work that ended when nobody was looking failed on the disk, and was
    /// started again: the part it is at, and the reading of the whole.
    part_redone: bool,
    reading_redone: bool,
}

/// By the file being rebuilt.
pub(crate) type Attempts = Arc<Mutex<HashMap<PathBuf, Attempt>>>;

/// The folders files were rebuilt in, by the path they were asked with.
pub(crate) type Folders = Arc<Mutex<HashMap<PathBuf, PathBuf>>>;

/// What a downloaded document must be, and where its bytes go.
struct Expected {
    index: usize,
    locator: RemoteLocator,
    offset: u64,
    size: u64,
    sha256: Hash256,
    stored: Option<(u64, Hash256)>,
}

#[derive(Clone)]
pub struct DownloadService {
    catalog: CatalogHandle,
    vault: VaultId,
    area: DownloadArea,
    key: Option<Arc<ArchiveKey>>,
    disk: DiskWork<Step>,
    attempts: Attempts,
    checks: ExportChecks,
    folders: Folders,
}

impl DownloadService {
    pub fn new(catalog: CatalogHandle, vault: VaultId, area: DownloadArea) -> Self {
        Self {
            catalog,
            vault,
            area,
            key: None,
            disk: DiskWork::default(),
            attempts: Attempts::default(),
            checks: ExportChecks::default(),
            folders: Folders::default(),
        }
    }

    pub fn with_archive_key(mut self, key: Arc<ArchiveKey>) -> Self {
        self.key = Some(key);
        self
    }

    /// The works on the disk that go on between two calls. Without them, or
    /// when they are waited for, a call ends with its file.
    pub(crate) fn with_works(
        mut self,
        disk: DiskWork<Step>,
        attempts: Attempts,
        checks: ExportChecks,
        folders: Folders,
    ) -> Self {
        self.disk = disk;
        self.attempts = attempts;
        self.checks = checks;
        self.folders = folders;
        self
    }

    pub(crate) fn checks(&self) -> &ExportChecks {
        &self.checks
    }

    pub fn area(&self) -> &DownloadArea {
        &self.area
    }

    /// "Download" and "Open": the current version of `node`, under its name,
    /// in `destination`.
    pub async fn export_node(
        &self,
        node: NodeId,
        destination: &Path,
        conflict: Conflict,
        transport: &impl DownloadTransport,
    ) -> Result<ExportOutcome, DownloadError> {
        let name = self.name(node).await?;
        let content = self.catalog.node_content(self.vault, node).await?;
        self.export(&content, destination, &name, conflict, transport)
            .await
    }

    /// One file of a folder export: the content `blob` as `name` in
    /// `destination`.
    pub async fn export_blob(
        &self,
        blob: BlobId,
        destination: &Path,
        name: &LogicalName,
        conflict: Conflict,
        transport: &impl DownloadTransport,
    ) -> Result<ExportOutcome, DownloadError> {
        let content = self.catalog.blob_content(self.vault, blob).await?;
        self.export(&content, destination, name, conflict, transport)
            .await
    }

    async fn export(
        &self,
        content: &ContentRef,
        destination: &Path,
        name: &LogicalName,
        conflict: Conflict,
        transport: &impl DownloadTransport,
    ) -> Result<ExportOutcome, DownloadError> {
        let name = cache::validated_name(name)?.to_owned();
        let io_dir = cache::usable_dir(destination)?;
        (self.folders.lock().unwrap_or_else(PoisonError::into_inner))
            .insert(destination.to_owned(), io_dir.clone());
        self.check_key(content).await?;
        let _flight = self.area.flight(content.blob_id).await;
        if conflict == Conflict::Skip && fs::symlink_metadata(io_dir.join(&name)).is_ok() {
            return Ok(ExportOutcome::Skipped(destination.join(&name)));
        }
        let assembly = assembly(&io_dir, content.blob_id);
        if assembly
            .file_name()
            .is_some_and(|rebuilt| rebuilt.eq_ignore_ascii_case(&name))
        {
            return Err(CacheError::InvalidName.into());
        }
        let verified = match self.rebuild(content, None, &assembly, transport).await {
            Ok(verified) => verified,
            Err(error @ (DownloadError::InProgress | DownloadError::Offline)) => {
                return Err(error);
            }
            // A missing or refused copy, or bytes that differ, end it: the
            // file, possibly several GB, is not kept.
            Err(error) => {
                discard(assembly).await;
                return Err(error);
            }
        };
        let dir = destination.to_owned();
        tokio::task::spawn_blocking(move || {
            cache::place(&assembly, &dir, &name, conflict, &verified, false)
        })
        .await
        .map_err(|_| CacheError::Worker)?
        .map_err(placed)
    }

    /// The file `blob` is rebuilt in, in `destination`, and whether the folder
    /// is there. While it is away the path is the one of the last use: another
    /// download of the same file could be going on elsewhere.
    async fn rebuilt_in(&self, blob: BlobId, destination: &Path) -> Option<(PathBuf, bool)> {
        let here = reach::answer(destination).await == Some(Found::Folder);
        let io_dir = match here {
            true => cache::usable_dir(destination).ok(),
            false => None,
        };
        let known = || {
            let folders = self.folders.lock().unwrap_or_else(PoisonError::into_inner);
            folders.get(destination).cloned()
        };
        let here = io_dir.is_some();
        Some((assembly(&io_dir.or_else(known)?, blob), here))
    }

    /// Nobody waits any more for `blob` in `destination`: a work on it stops
    /// by itself, and only whole parts stay.
    pub(crate) async fn give_up(&self, blob: BlobId, destination: &Path) {
        if let Some((rebuilt, _)) = self.rebuilt_in(blob, destination).await {
            self.disk.give_up(&rebuilt);
        }
    }

    /// `blob` is not to be written in `destination` any more, nor asked again:
    /// not even the whole parts stay. Not waited for.
    pub(crate) async fn abandon(&self, blob: BlobId, destination: &Path) {
        let Some((assembly, here)) = self.rebuilt_in(blob, destination).await else {
            return;
        };
        self.attempts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&assembly);
        if !self.disk.abandon(&assembly, assembly.clone()) {
            match here {
                // At once: the same file could be started again right away.
                true => drop(fs::remove_file(assembly)),
                false => self.disk.discard(assembly),
            }
        }
    }

    fn attempt<R>(&self, assembly: &Path, change: impl FnOnce(&mut Attempt) -> R) -> R {
        let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        change(attempts.entry(assembly.to_owned()).or_default())
    }

    /// One job of the "Download" queue, rebuilt in its destination under a
    /// name of its own, `.gramvault-<job>.part`, so it resumes after a
    /// restart. A name taken meanwhile leaves the rebuilt file for the
    /// queue to publish under another name.
    pub async fn export_queued(
        &self,
        job: &DownloadJob,
        transport: &impl DownloadTransport,
    ) -> Result<ExportOutcome, DownloadError> {
        let content = self.catalog.blob_content(self.vault, job.blob).await?;
        let target = job.target.as_ref().ok_or(CatalogError::InvalidOptions)?;
        let name = cache::validated_name(target)?.to_owned();
        let dir = queued_directory(&job.destination)?;
        self.check_key(&content).await?;
        let _flight = self.area.flight(content.blob_id).await;
        let assembly = queued_assembly(job, &dir).ok_or(CacheError::InvalidName)?;
        let rebuilt = self
            .rebuild(&content, Some(job), &assembly, transport)
            .await;
        let result = match rebuilt {
            Ok(verified) => {
                let destination = job.destination.clone();
                tokio::task::spawn_blocking(move || {
                    cache::place(
                        &assembly,
                        &destination,
                        &name,
                        Conflict::Skip,
                        &verified,
                        true,
                    )
                })
                .await
                .map_err(|_| CacheError::Worker)?
                .map_err(placed)
            }
            Err(error) => Err(error),
        };
        if result.is_err()
            && matches!(
                queued_directory(&job.destination),
                Err(DownloadError::DestinationUnavailable)
            )
        {
            return Err(DownloadError::DestinationUnavailable);
        }
        result
    }

    async fn check_key(&self, content: &ContentRef) -> Result<(), DownloadError> {
        if content.stored.is_some() || content.parts.iter().any(|part| part.stored.is_some()) {
            let key = self.key.as_ref().ok_or(CatalogError::Locked)?;
            let expected = self.catalog.vault(self.vault).await?.recipient_sha256;
            if expected != Some(key.recipient_sha256().into()) {
                return Err(CatalogError::WrongKey.into());
            }
        }
        Ok(())
    }

    /// Writes the whole content into `assembly` and reads it again.
    async fn rebuild(
        &self,
        content: &ContentRef,
        job: Option<&DownloadJob>,
        assembly: &Path,
        transport: &impl DownloadTransport,
    ) -> Result<fs::Metadata, DownloadError> {
        let rebuilt = self.go_on(content, job, assembly, transport).await;
        if !matches!(
            rebuilt,
            Err(DownloadError::InProgress | DownloadError::Offline)
        ) {
            let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
            attempts.remove(assembly);
        }
        rebuilt
    }

    async fn go_on(
        &self,
        content: &ContentRef,
        job: Option<&DownloadJob>,
        assembly: &Path,
        transport: &impl DownloadTransport,
    ) -> Result<fs::Metadata, DownloadError> {
        let mut earlier = self.ended(assembly).await?;
        // A drive that was away and is back: nobody saw it, and the copy of
        // the document is still there. Once for the part it was at, and once
        // for the reading of the whole.
        let again = self.attempt(assembly, |all| match &earlier {
            Some(Step::Appended(appended)) => {
                let failed =
                    matches!(&appended.result, Err(error) if *error != StagingError::SourceChanged);
                let before = std::mem::replace(&mut all.part_redone, failed);
                failed && !before
            }
            Some(Step::Verified { result, .. }) => {
                matches!(result, Err(CacheError::Io))
                    && !std::mem::replace(&mut all.reading_redone, true)
            }
            None => false,
        });
        if again {
            earlier = None;
        }
        let (copy, result) = match earlier {
            Some(Step::Verified { copy, result }) => (copy, result),
            earlier => {
                let earlier = match earlier {
                    Some(Step::Appended(appended)) => Some(appended),
                    _ => None,
                };
                let copy = self
                    .fill(content, job, assembly, transport, earlier)
                    .await?;
                let (path, expected) = (assembly.to_owned(), (content.size, content.sha256));
                // The parts are worth keeping whatever happens meanwhile.
                let leftover = content.parts.is_empty().then(|| assembly.to_owned());
                self.disk.start(assembly, leftover, move |stop| {
                    let result = cache::verify(&path, expected, stop);
                    Step::Verified { copy, result }
                });
                match self.ended(assembly).await? {
                    Some(Step::Verified { copy, result }) => (copy, result),
                    _ => return Err(CacheError::Worker.into()),
                }
            }
        };
        if let Some(copy) = copy {
            release(copy, assembly, transport).await;
        }
        result.map_err(placed)
    }

    /// What the work on `assembly` gave, if there was one; `InProgress` while
    /// it goes on.
    async fn ended(&self, assembly: &Path) -> Result<Option<Step>, DownloadError> {
        match self.disk.look(assembly).await {
            Look::Nothing => Ok(None),
            Look::Done(step) => Ok(Some(step)),
            Look::Working => Err(DownloadError::InProgress),
            Look::Lost => Err(CacheError::Worker.into()),
        }
    }

    /// Checks the document in `partial` and adds it to `assembly`.
    async fn append(
        &self,
        partial: PathBuf,
        assembly: &Path,
        expected: Expected,
    ) -> Result<Appended, DownloadError> {
        let (to, key) = (assembly.to_owned(), self.key.clone());
        // Of the first bytes nothing is worth keeping.
        let leftover = (expected.offset == 0).then(|| assembly.to_owned());
        self.disk.start(assembly, leftover, move |stop| {
            let sealed = key.as_deref().zip(expected.stored);
            let (offset, size) = (expected.offset, expected.size);
            let result = append_part(&partial, &to, offset, size, expected.sha256, sealed, stop);
            let _ = fs::remove_file(partial);
            Step::Appended(Appended {
                index: expected.index,
                locator: expected.locator,
                result,
            })
        });
        match self.ended(assembly).await? {
            Some(Step::Appended(appended)) => Ok(appended),
            _ => Err(CacheError::Worker.into()),
        }
    }

    /// Whether the document added is the expected one. If not, its copy goes.
    async fn settle(
        &self,
        appended: &Appended,
        assembly: &Path,
        transport: &impl DownloadTransport,
    ) -> Result<(), DownloadError> {
        let error = match appended.result {
            Ok(true) => {
                self.mark(appended.locator, RemoteAvailability::Available)
                    .await;
                return Ok(());
            }
            Ok(false) | Err(StagingError::SourceChanged) => {
                self.attempt(assembly, |all| all.refused.push(appended.locator));
                DownloadError::Corrupt
            }
            Err(_) => CacheError::Io.into(),
        };
        release(appended.locator, assembly, transport).await;
        Err(error)
    }

    /// Writes the whole content into `assembly`, verified part by part, going
    /// on from what was `earlier` added. Gives the document it came from, when
    /// it is one, whose copy is still to be released.
    async fn fill(
        &self,
        content: &ContentRef,
        job: Option<&DownloadJob>,
        assembly: &Path,
        transport: &impl DownloadTransport,
        earlier: Option<Appended>,
    ) -> Result<Option<RemoteLocator>, DownloadError> {
        if content.parts.is_empty() {
            return self
                .fill_whole(content, assembly, transport, earlier)
                .await
                .map(Some);
        }
        let result = self
            .fill_parts(content, job, assembly, transport, earlier)
            .await
            .map(|()| None);
        // While TDLib still downloads, the frame stays for the next call.
        if !matches!(result, Err(DownloadError::InProgress)) {
            transport.download_frame(None).await;
        }
        result
    }

    /// A file in one document: its copies are tried in turn until one has
    /// the expected bytes, which are decrypted when sealed.
    async fn fill_whole(
        &self,
        content: &ContentRef,
        assembly: &Path,
        transport: &impl DownloadTransport,
        earlier: Option<Appended>,
    ) -> Result<RemoteLocator, DownloadError> {
        let mut failure = DownloadError::NoCopy;
        if let Some(appended) = earlier {
            match self.settle(&appended, assembly, transport).await {
                Ok(()) => return Ok(appended.locator),
                Err(DownloadError::Corrupt) => {}
                Err(error) => return Err(error),
            }
        }
        for copy in &content.copies {
            // By its message: the order of the copies can change meanwhile.
            if self.attempt(assembly, |all| all.refused.contains(&copy.locator)) {
                failure = DownloadError::Corrupt;
                continue;
            }
            if matches!(
                copy.availability,
                RemoteAvailability::Missing | RemoteAvailability::Inaccessible
            ) {
                continue;
            }
            let partial = self.area.partial_path(content.blob_id);
            let bytes = content.stored.map_or(content.size, |stored| stored.0);
            match transport
                .download(copy.locator, bytes, partial.clone())
                .await
            {
                Ok(()) => {
                    let expected = Expected {
                        index: 0,
                        locator: copy.locator,
                        offset: 0,
                        size: content.size,
                        sha256: content.sha256,
                        stored: content.stored,
                    };
                    let appended = self.append(partial, assembly, expected).await?;
                    match self.settle(&appended, assembly, transport).await {
                        Ok(()) => return Ok(copy.locator),
                        // This copy's bytes differ; another copy may still be valid.
                        Err(DownloadError::Corrupt) => failure = DownloadError::Corrupt,
                        Err(error) => return Err(error),
                    }
                }
                Err(RemoteError::InProgress) => {
                    discard(partial).await;
                    return Err(DownloadError::InProgress);
                }
                Err(error) => {
                    discard(partial).await;
                    failure = match error {
                        RemoteError::Missing => {
                            self.mark(copy.locator, RemoteAvailability::Missing).await;
                            DownloadError::NoCopy
                        }
                        RemoteError::Denied => {
                            self.mark(copy.locator, RemoteAvailability::Inaccessible)
                                .await;
                            DownloadError::Denied
                        }
                        // Transient: the recorded availability is not changed.
                        RemoteError::Budget
                        | RemoteError::Unavailable
                        | RemoteError::InProgress => DownloadError::Offline,
                    };
                }
            }
        }
        Err(failure)
    }

    /// A file in parts (#87): each part is downloaded, checked against its
    /// SHA-256 and appended to the file being rebuilt. Appended parts stay
    /// between calls, so while TDLib downloads a part the next call resumes
    /// there; the whole file is verified when it takes its name.
    async fn fill_parts(
        &self,
        content: &ContentRef,
        job: Option<&DownloadJob>,
        assembly: &Path,
        transport: &impl DownloadTransport,
        earlier: Option<Appended>,
    ) -> Result<(), DownloadError> {
        let done = match earlier {
            Some(appended) => self.added(&appended, job, assembly, transport).await?,
            None => {
                let committed = job.map_or(content.parts.len(), |job| job.parts_done);
                let sizes: Vec<u64> = content
                    .parts
                    .iter()
                    .take(committed)
                    .map(|p| p.size)
                    .collect();
                let path = assembly.to_owned();
                let done = tokio::task::spawn_blocking(move || assembled(&path, &sizes))
                    .await
                    .map_err(|_| CacheError::Worker)?
                    .map_err(CacheError::from)?;
                if let Some(job) = job
                    && done != committed
                {
                    self.save_parts(job, done).await?;
                }
                done
            }
        };
        // A part known to be missing or refused: nothing is downloaded.
        for part in &content.parts[done..] {
            match part.availability {
                RemoteAvailability::Missing => return Err(DownloadError::NoCopy),
                RemoteAvailability::Inaccessible => return Err(DownloadError::Denied),
                _ => {}
            }
        }
        for (index, part) in content.parts.iter().enumerate().skip(done) {
            let partial = self.area.partial_path(content.blob_id);
            let offset = part.offset(&content.parts);
            transport
                .download_frame(Some(Frame {
                    before: offset,
                    part: part.size,
                    stored_part: part.stored.map(|stored| stored.0),
                    whole: content.size,
                }))
                .await;
            let bytes = part.stored.map_or(part.size, |stored| stored.0);
            match transport
                .download(part.locator, bytes, partial.clone())
                .await
            {
                Ok(()) => {
                    let expected = Expected {
                        index,
                        locator: part.locator,
                        offset,
                        size: part.size,
                        sha256: part.sha256,
                        stored: part.stored,
                    };
                    let appended = self.append(partial, assembly, expected).await?;
                    self.added(&appended, job, assembly, transport).await?;
                }
                Err(RemoteError::InProgress) => {
                    discard(partial).await;
                    return Err(DownloadError::InProgress);
                }
                Err(error) => {
                    discard(partial).await;
                    return Err(match error {
                        RemoteError::Missing => {
                            self.mark(part.locator, RemoteAvailability::Missing).await;
                            DownloadError::NoCopy
                        }
                        RemoteError::Denied => {
                            self.mark(part.locator, RemoteAvailability::Inaccessible)
                                .await;
                            DownloadError::Denied
                        }
                        RemoteError::Budget
                        | RemoteError::Unavailable
                        | RemoteError::InProgress => DownloadError::Offline,
                    });
                }
            }
        }
        Ok(())
    }

    /// A part added is recorded, and its copy goes. How many there are now.
    async fn added(
        &self,
        appended: &Appended,
        job: Option<&DownloadJob>,
        assembly: &Path,
        transport: &impl DownloadTransport,
    ) -> Result<usize, DownloadError> {
        self.settle(appended, assembly, transport).await?;
        let done = appended.index + 1;
        if let Some(job) = job {
            self.save_parts(job, done).await?;
        }
        transport.downloaded(appended.locator).await;
        Ok(done)
    }

    async fn save_parts(&self, job: &DownloadJob, count: usize) -> Result<(), DownloadError> {
        let changed = self
            .catalog
            .change_download(self.vault, DownloadChange::PartsDone(job.id, count))
            .await?;
        if changed != 1 {
            return Err(CatalogError::InvalidTransition.into());
        }
        Ok(())
    }

    async fn mark(&self, locator: RemoteLocator, state: RemoteAvailability) {
        if let Some(at) = Timestamp::from_system_time(SystemTime::now()) {
            // Availability is advisory; a failed update must not hide the result.
            let _ = self
                .catalog
                .mark_remote(self.vault, locator, state, at)
                .await;
        }
    }

    async fn name(&self, node: NodeId) -> Result<LogicalName, DownloadError> {
        let node = self
            .catalog
            .node(self.vault, node)
            .await?
            .ok_or(CatalogError::NotFound)?;
        Ok(node.name.ok_or(CatalogError::NotFound)?)
    }
}

pub(crate) fn queued_directory(path: &Path) -> Result<PathBuf, DownloadError> {
    fn directory_error(error: io::Error) -> DownloadError {
        match reach::away(&error) {
            true => DownloadError::DestinationUnavailable,
            false => CacheError::InvalidDestination.into(),
        }
    }

    reach::touch(path);
    let metadata = path.symlink_metadata().map_err(directory_error)?;
    if !path.is_absolute() || !metadata.is_dir() || crate::transfers::is_link(&metadata) {
        return Err(CacheError::InvalidDestination.into());
    }
    path.canonicalize().map_err(directory_error)
}

/// Deletes what there is of files rebuilt outside the queue, each in its
/// folder, that nobody wants any more.
pub(crate) fn discard_assemblies(files: Vec<(BlobId, PathBuf)>) {
    let mut last: Option<(PathBuf, Option<PathBuf>)> = None;
    for (blob, folder) in files {
        if last.as_ref().is_none_or(|(of, _)| *of != folder) {
            let io_dir = cache::usable_dir(&folder).ok();
            last = Some((folder, io_dir));
        }
        if let Some((_, Some(io_dir))) = &last {
            let _ = fs::remove_file(assembly(io_dir, blob));
        }
    }
}

/// Where a content is rebuilt outside the queue. A stable name: the parts
/// already appended survive while TDLib still downloads the next one, or the
/// connection comes back.
fn assembly(io_dir: &Path, blob: BlobId) -> PathBuf {
    io_dir.join(assembly_name(blob))
}

pub(crate) fn assembly_name(blob: BlobId) -> String {
    format!(".gramvault-{blob}.part")
}

/// The copy of a document whose work is over goes, unless the folder went away
/// meanwhile, as with a USB drive: it is started again once it is back.
async fn release(copy: RemoteLocator, assembly: &Path, transport: &impl DownloadTransport) {
    if assembly.parent().is_some_and(Path::is_dir) {
        transport.downloaded(copy).await;
    }
}

/// Stops the work on the file of a job that nobody waits for any more, then
/// deletes it. Not waited for: a network folder can take long.
pub(crate) fn abandon_queued_assembly(
    disk: &DiskWork<Step>,
    attempts: &Attempts,
    job: DownloadJob,
) {
    let name = queued_assembly_name(&job);
    attempts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|about, _| about.file_name().is_none_or(|found| found != name.as_str()));
    let working = disk.named(&name);
    if !working.is_some_and(|about| disk.abandon(&about, about.clone())) {
        drop(tokio::task::spawn_blocking(move || {
            discard_queued_assembly(&job);
        }));
    }
}

/// The folder of a job is away: what a work on its file gives says nothing any
/// more, and it is done again once the folder is back.
pub(crate) fn give_up_queued_assembly(disk: &DiskWork<Step>, job: &DownloadJob) {
    if let Some(about) = disk.named(&queued_assembly_name(job)) {
        disk.give_up(&about);
    }
}

fn queued_assembly_name(job: &DownloadJob) -> String {
    format!(".gramvault-{}.part", job.id)
}

fn queued_assembly(job: &DownloadJob, directory: &Path) -> Option<PathBuf> {
    let name = queued_assembly_name(job);
    let target = job.target.as_ref()?;
    // Keep this path distinct from the user-selected output, including on Windows.
    (!target.as_str().eq_ignore_ascii_case(&name)).then(|| directory.join(name))
}

pub(crate) fn discard_queued_assembly(job: &DownloadJob) {
    if let Ok(dir) = queued_directory(&job.destination)
        && let Some(path) = queued_assembly(job, &dir)
        && path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
    {
        let _ = fs::remove_file(path);
    }
}

async fn discard(partial: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(partial)).await;
}

/// How many parts are already in the file being rebuilt. The file is cut
/// back to the end of the last whole part, so an append interrupted by a
/// crash is done again.
pub(crate) fn assembled(path: &Path, sizes: &[u64]) -> std::io::Result<usize> {
    let file = match open_assembly(path, false) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let length = file.metadata()?.len();
    let (mut end, mut count) = (0_u64, 0);
    for &size in sizes {
        if end + size > length {
            break;
        }
        end += size;
        count += 1;
    }
    if end != length {
        file.set_len(end)?;
    }
    Ok(count)
}

fn open_assembly(path: &Path, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0).custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let single_link = {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() == 1
    };
    #[cfg(windows)]
    let single_link = {
        let info = winapi_util::file::information(&file)?;
        info.number_of_links() == 1 && info.file_attributes() & 0x400 == 0
    };
    if !metadata.is_file() || !single_link {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

/// Appends one downloaded part at `offset` of the file being rebuilt,
/// hashing it on the way. False, with the file cut back to `offset`, when
/// the part's bytes are not the expected ones, or `stop` was set.
pub(crate) fn append_part(
    part: &Path,
    assembly: &Path,
    offset: u64,
    size: u64,
    sha256: Hash256,
    sealed: Option<(&ArchiveKey, (u64, Hash256))>,
    stop: &Stop,
) -> Result<bool, StagingError> {
    use crate::transfers::stream_until;
    use std::io::{BufReader, Seek, SeekFrom};
    let (mut input, metadata) = crate::transfers::open_staged(part)?;
    let expected = sealed.map_or(size, |(_, (bytes, _))| bytes);
    if metadata.len() != expected {
        return Ok(false);
    }
    if let Some((_, (bytes, hash))) = sealed {
        if stream_until(&mut input, &mut std::io::sink(), bytes, stop)? != hash {
            return Ok(false);
        }
        input.rewind()?;
    }
    let mut output = open_assembly(assembly, true)?;
    output.set_len(offset)?;
    output.seek(SeekFrom::Start(offset))?;
    let hash = match sealed {
        Some((key, _)) => key
            .open_stream(BufReader::new(input))
            .map_err(|_| StagingError::SourceChanged)
            .and_then(|mut reader| stream_until(&mut reader, &mut output, size, stop)),
        None => stream_until(&mut input, &mut output, size, stop),
    };
    match hash {
        Ok(hash) if hash == sha256 => {
            output.sync_all()?;
            if offset == 0
                && let Some(parent) = assembly.parent()
            {
                cache::sync_dir(parent)?;
            }
            Ok(true)
        }
        other => {
            output.set_len(offset)?;
            other.map(|_| false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_hard_link_cannot_truncate_an_unrelated_file() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let partial = directory.path().join("partial");
        fs::write(&original, b"keep me").unwrap();
        fs::hard_link(&original, &partial).unwrap();
        assert_eq!(
            assembled(&partial, &[]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(fs::read(original).unwrap(), b"keep me");
    }

    #[test]
    fn complete_assembly_with_the_wrong_hash_is_not_published() {
        let directory = tempfile::tempdir().unwrap();
        let from = directory.path().join(".gramvault-job.part");
        fs::write(&from, b"bad").unwrap();
        let expected = (3, Hash256::from_bytes([0; 32]));
        let verified = cache::verify(&from, expected, &Stop::default());
        assert!(matches!(
            verified.map_err(super::placed),
            Err(DownloadError::Corrupt)
        ));
        assert!(!from.exists(), "bytes that differ are not kept");
    }

    /// A disk that cannot read what it wrote is not tried for ever.
    #[tokio::test]
    async fn a_reading_that_always_fails_ends_after_a_second_one() {
        use crate::transfers::disk::hold;
        use gramvault_catalog::content::RemoteCopy;
        use gramvault_protocol::scalars::{ChatId, MessageId};
        use sha2::{Digest, Sha256};

        struct Sound(Mutex<usize>);
        impl DownloadTransport for Sound {
            async fn download(
                &self,
                _: RemoteLocator,
                _: u64,
                staging: PathBuf,
            ) -> Result<(), RemoteError> {
                *self.0.lock().unwrap() += 1;
                fs::write(staging, b"hello").unwrap();
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let catalog = gramvault_catalog::Catalog::open_with_guard(
            gramvault_catalog::CatalogOptions::new(
                root.join("catalog.sqlite3"),
                root.join("backups"),
            ),
            gramvault_platform::lock::WriterLock::acquire(&root).unwrap(),
        )
        .unwrap();
        let area = DownloadArea::open(&root.join("area")).unwrap();
        let service = DownloadService::new(catalog.handle(), VaultId::new_random(), area)
            .with_works(
                DiskWork::default().waiting(false),
                Attempts::default(),
                ExportChecks::default(),
                Folders::default(),
            );
        let content = ContentRef {
            blob_id: BlobId::new_random(),
            size: 5,
            sha256: Hash256::from_bytes(Sha256::digest(b"hello").into()),
            stored: None,
            copies: vec![RemoteCopy {
                locator: RemoteLocator {
                    chat_id: ChatId::new(-100).unwrap(),
                    message_id: MessageId::new(1).unwrap(),
                },
                availability: RemoteAvailability::Unknown,
            }],
            parts: vec![],
        };
        let (drive, away) = (root.join("drive"), root.join("away"));
        fs::create_dir(&drive).unwrap();
        let assembly = drive.join("rebuilt");
        let transport = Sound(Mutex::default());
        let result = loop {
            // The writing succeeds at once; every reading finds no drive.
            hold::after(1);
            let result = service.rebuild(&content, None, &assembly, &transport).await;
            if !matches!(result, Err(DownloadError::InProgress)) {
                break result;
            }
            fs::rename(&drive, &away).unwrap();
            hold::set(false);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            fs::rename(&away, &drive).unwrap();
            assert!(*transport.0.lock().unwrap() <= 2, "tried again and again");
        };
        hold::set(false);
        assert!(matches!(result, Err(DownloadError::Cache(CacheError::Io))));
        catalog.close().unwrap();
    }

    /// A folder that does not answer is not looked at, and the same file being
    /// rebuilt in another one is left alone.
    #[tokio::test]
    async fn giving_up_in_a_silent_folder_leaves_the_others_alone() {
        use crate::transfers::reach::silent::silence;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let catalog = gramvault_catalog::Catalog::open_with_guard(
            gramvault_catalog::CatalogOptions::new(
                root.join("catalog.sqlite3"),
                root.join("backups"),
            ),
            gramvault_platform::lock::WriterLock::acquire(&root).unwrap(),
        )
        .unwrap();
        let (disk, folders) = (DiskWork::default().waiting(false), Folders::default());
        let area = DownloadArea::open(&root.join("area")).unwrap();
        let service = DownloadService::new(catalog.handle(), VaultId::new_random(), area)
            .with_works(
                disk.clone(),
                Attempts::default(),
                ExportChecks::default(),
                folders.clone(),
            );
        let blob = BlobId::new_random();
        let (away, here) = (root.join("away"), root.join("here"));
        for folder in [&away, &here] {
            fs::create_dir(folder).unwrap();
            fs::write(assembly(folder, blob), b"half").unwrap();
        }
        let (release, held) = std::sync::mpsc::channel::<()>();
        disk.start(&assembly(&here, blob), None, move |stop| {
            let _ = held.recv();
            assert!(!stop.is_set());
            Step::Verified {
                copy: None,
                result: Err(CacheError::Io),
            }
        });
        let silent = silence(&away);
        // Nothing is known of it: nothing is done.
        service.give_up(blob, &away).await;
        service.abandon(blob, &away).await;
        assert!(assembly(&away, blob).exists());
        (folders.lock().unwrap()).insert(away.clone(), away.clone());
        service.give_up(blob, &away).await;
        service.abandon(blob, &away).await;
        // Whoever asks for the same file again finds it gone.
        while matches!(disk.look(&assembly(&away, blob)).await, Look::Working) {}
        assert!(!assembly(&away, blob).exists());
        drop(silent);
        release.send(()).unwrap();
        let ended = loop {
            match disk.look(&assembly(&here, blob)).await {
                Look::Working => tokio::time::sleep(std::time::Duration::from_millis(1)).await,
                ended => break ended,
            }
        };
        assert!(matches!(ended, Look::Done(_)), "stopped with the other");
        assert!(assembly(&here, blob).exists());
        catalog.close().unwrap();
    }

    /// Copies are tried in turn between two calls, each once.
    #[tokio::test]
    async fn damaged_copies_are_not_asked_again_and_a_sound_one_is_found() {
        use crate::transfers::disk::hold;
        use gramvault_catalog::content::RemoteCopy;
        use gramvault_protocol::scalars::{ChatId, MessageId};
        use sha2::{Digest, Sha256};

        struct Copies(Vec<&'static [u8]>, Mutex<Vec<i64>>);
        impl DownloadTransport for Copies {
            async fn download(
                &self,
                locator: RemoteLocator,
                _: u64,
                staging: PathBuf,
            ) -> Result<(), RemoteError> {
                let id = locator.message_id.get();
                self.1.lock().unwrap().push(id);
                fs::write(staging, self.0[id as usize - 1]).unwrap();
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let catalog = gramvault_catalog::Catalog::open_with_guard(
            gramvault_catalog::CatalogOptions::new(
                root.join("catalog.sqlite3"),
                root.join("backups"),
            ),
            gramvault_platform::lock::WriterLock::acquire(&root).unwrap(),
        )
        .unwrap();
        let area = DownloadArea::open(&root.join("area")).unwrap();
        for (copies, sound) in [
            (vec![&b"HELLO"[..], b"hELLO"], false),
            (vec![b"HELLO", b"hELLO", b"hello"], true),
        ] {
            let content = ContentRef {
                blob_id: BlobId::new_random(),
                size: 5,
                sha256: Hash256::from_bytes(Sha256::digest(b"hello").into()),
                stored: None,
                copies: (1..=copies.len() as i64)
                    .map(|id| RemoteCopy {
                        locator: RemoteLocator {
                            chat_id: ChatId::new(-100).unwrap(),
                            message_id: MessageId::new(id).unwrap(),
                        },
                        availability: RemoteAvailability::Unknown,
                    })
                    .collect(),
                parts: vec![],
            };
            let transport = Copies(copies, Mutex::default());
            let service =
                DownloadService::new(catalog.handle(), VaultId::new_random(), area.clone())
                    .with_works(
                        DiskWork::default().waiting(false),
                        Attempts::default(),
                        ExportChecks::default(),
                        Folders::default(),
                    );
            let assembly = root.join("rebuilt");
            let result = loop {
                // Every work outlasts the call that started it.
                hold::set(true);
                let result = service.rebuild(&content, None, &assembly, &transport).await;
                hold::set(false);
                match result {
                    Err(DownloadError::InProgress) => {
                        assert!(transport.1.lock().unwrap().len() <= 3, "asked again");
                        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                    }
                    result => break result,
                }
            };
            assert_eq!(result.is_ok(), sound, "{result:?}");
            let asked: Vec<i64> = (1..=transport.0.len() as i64).collect();
            assert_eq!(*transport.1.lock().unwrap(), asked);
            assert!(service.attempts.lock().unwrap().is_empty());
        }
        catalog.close().unwrap();
    }
}
