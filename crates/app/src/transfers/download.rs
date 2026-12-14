//! Download, open and export of catalog files (#17). Every download is
//! rebuilt in the folder the user chose and takes its name only once its
//! size and SHA-256 match the catalog; GramVault keeps no other copy.
use crate::{
    cache::{self, CacheError, Conflict, DownloadArea, ExportOutcome},
    remote::{RemoteBackend, RemoteError},
    transfer_progress::Frame,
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
    fs::{self, File, OpenOptions},
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::Arc,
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

#[derive(Clone)]
pub struct DownloadService {
    catalog: CatalogHandle,
    vault: VaultId,
    area: DownloadArea,
    key: Option<Arc<ArchiveKey>>,
}

impl DownloadService {
    pub fn new(catalog: CatalogHandle, vault: VaultId, area: DownloadArea) -> Self {
        Self {
            catalog,
            vault,
            area,
            key: None,
        }
    }

    pub fn with_archive_key(mut self, key: Arc<ArchiveKey>) -> Self {
        self.key = Some(key);
        self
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
        self.check_key(content).await?;
        let _flight = self.area.flight(content.blob_id).await;
        if conflict == Conflict::Skip && fs::symlink_metadata(io_dir.join(&name)).is_ok() {
            return Ok(ExportOutcome::Skipped(destination.join(&name)));
        }
        // A stable name: the parts already appended survive while TDLib
        // still downloads the next one, or the connection comes back.
        let rebuilt = format!(".gramvault-{}.part", content.blob_id);
        if rebuilt.eq_ignore_ascii_case(&name) {
            return Err(CacheError::InvalidName.into());
        }
        let assembly = io_dir.join(rebuilt);
        match self.fill(content, None, &assembly, transport).await {
            Ok(()) => {}
            Err(error @ (DownloadError::InProgress | DownloadError::Offline)) => {
                return Err(error);
            }
            // A missing or refused copy, or bytes that differ, end it: the
            // file, possibly several GB, is not kept.
            Err(error) => {
                discard(assembly).await;
                return Err(error);
            }
        }
        let dir = destination.to_owned();
        let expected = (content.size, content.sha256);
        tokio::task::spawn_blocking(move || {
            cache::place(&assembly, &dir, &name, conflict, expected, false)
        })
        .await
        .map_err(|_| CacheError::Worker)?
        .map_err(placed)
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
        let result = match self.fill(&content, Some(job), &assembly, transport).await {
            Ok(()) => {
                let destination = job.destination.clone();
                let expected = (content.size, content.sha256);
                tokio::task::spawn_blocking(move || {
                    cache::place(
                        &assembly,
                        &destination,
                        &name,
                        Conflict::Skip,
                        expected,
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

    /// Writes the whole content into `assembly`, verified part by part.
    async fn fill(
        &self,
        content: &ContentRef,
        job: Option<&DownloadJob>,
        assembly: &Path,
        transport: &impl DownloadTransport,
    ) -> Result<(), DownloadError> {
        if content.parts.is_empty() {
            return self.fill_whole(content, assembly, transport).await;
        }
        let result = self.fill_parts(content, job, assembly, transport).await;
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
    ) -> Result<(), DownloadError> {
        let mut failure = DownloadError::NoCopy;
        for copy in &content.copies {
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
                    let (from, to) = (partial.clone(), assembly.to_owned());
                    let (size, hash, stored) = (content.size, content.sha256, content.stored);
                    let key = self.key.clone();
                    let appended = tokio::task::spawn_blocking(move || {
                        append_part(&from, &to, 0, size, hash, key.as_deref().zip(stored))
                    })
                    .await
                    .map_err(|_| CacheError::Worker)?;
                    discard(partial).await;
                    match appended {
                        Ok(true) => {
                            self.mark(copy.locator, RemoteAvailability::Available).await;
                            return Ok(());
                        }
                        // This copy's bytes differ; another copy may still be valid.
                        Ok(false) | Err(crate::transfers::StagingError::SourceChanged) => {
                            failure = DownloadError::Corrupt;
                        }
                        Err(_) => return Err(CacheError::Io.into()),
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
    ) -> Result<(), DownloadError> {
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
                    let (from, to, size, hash) =
                        (partial.clone(), assembly.to_owned(), part.size, part.sha256);
                    let stored = part.stored;
                    let key = self.key.clone();
                    let appended = tokio::task::spawn_blocking(move || {
                        append_part(&from, &to, offset, size, hash, key.as_deref().zip(stored))
                    })
                    .await
                    .map_err(|_| CacheError::Worker)?;
                    discard(partial).await;
                    match appended {
                        Ok(true) => {
                            if let Some(job) = job {
                                self.save_parts(job, index + 1).await?;
                            }
                            self.mark(part.locator, RemoteAvailability::Available).await;
                        }
                        Ok(false) | Err(crate::transfers::StagingError::SourceChanged) => {
                            return Err(DownloadError::Corrupt);
                        }
                        Err(_) => return Err(CacheError::Io.into()),
                    }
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
        match error.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::NotConnected
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable => DownloadError::DestinationUnavailable,
            _ => CacheError::InvalidDestination.into(),
        }
    }

    let metadata = path.symlink_metadata().map_err(directory_error)?;
    if !path.is_absolute() || !metadata.is_dir() || crate::transfers::is_link(&metadata) {
        return Err(CacheError::InvalidDestination.into());
    }
    path.canonicalize().map_err(directory_error)
}

fn queued_assembly(job: &DownloadJob, directory: &Path) -> Option<PathBuf> {
    let name = format!(".gramvault-{}.part", job.id);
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
/// the part's bytes are not the expected ones.
pub(crate) fn append_part(
    part: &Path,
    assembly: &Path,
    offset: u64,
    size: u64,
    sha256: Hash256,
    sealed: Option<(&ArchiveKey, (u64, Hash256))>,
) -> Result<bool, crate::transfers::StagingError> {
    use crate::transfers::{StagingError, stream};
    use std::io::{BufReader, Seek, SeekFrom};
    let (mut input, metadata) = crate::transfers::open_regular(part)?;
    let expected = sealed.map_or(size, |(_, (bytes, _))| bytes);
    if metadata.len() != expected {
        return Ok(false);
    }
    if let Some((_, (bytes, hash))) = sealed {
        if stream(&mut input, &mut std::io::sink(), bytes)? != hash {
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
            .and_then(|mut reader| stream(&mut reader, &mut output, size)),
        None => stream(&mut input, &mut output, size),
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
        let to = directory.path().join("final");
        fs::write(&from, b"bad").unwrap();
        let placed = cache::place(
            &from,
            directory.path(),
            "final",
            Conflict::Skip,
            (3, Hash256::from_bytes([0; 32])),
            true,
        );
        assert!(matches!(
            placed.map_err(super::placed),
            Err(DownloadError::Corrupt)
        ));
        assert!(!to.exists());
        assert!(!from.exists(), "bytes that differ are not kept");
    }
}
