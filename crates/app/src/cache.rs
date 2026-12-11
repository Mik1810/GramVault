//! Verified blob cache of one vault (#17).
//!
//! Layout under the vault cache root: `blobs/<blob_id>` holds verified bytes,
//! `partial/` receives downloads, `quarantine/` keeps mismatched bytes for
//! diagnosis. Names shown to the user are used only for open copies and
//! exports, never as authoritative cache paths.
use crate::transfers::{StagingError, is_link, open_regular, stream, verify_download};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    content::{CacheEntry, CacheState, ContentRef},
};
use gramvault_domain::{BlobId, ExportPath, Hash256, LogicalName, VaultId};
use gramvault_protocol::scalars::Timestamp;
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::SystemTime,
};
use tokio::sync::OwnedMutexGuard;

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("downloaded bytes do not match the expected size and SHA-256; kept in quarantine")]
    Corrupt,
    #[error("the name cannot be used for a file on Windows")]
    InvalidName,
    #[error("the destination is not a usable directory")]
    InvalidDestination,
    #[error("cache I/O failed; close applications using the file and try again")]
    Io,
    #[error("local cache worker stopped")]
    Worker,
}

impl From<io::Error> for CacheError {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}

impl From<StagingError> for CacheError {
    fn from(error: StagingError) -> Self {
        match error {
            StagingError::SourceChanged | StagingError::InvalidSource => Self::Corrupt,
            StagingError::Budget | StagingError::Io => Self::Io,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Vault cache directory (`AppPaths::cache`).
    pub root: PathBuf,
    /// LRU budget for verified blobs, in bytes.
    pub budget_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Skip,
    Rename,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportOutcome {
    Written(PathBuf),
    Skipped(PathBuf),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CacheUsage {
    pub blobs: u64,
    pub partial: u64,
    pub quarantine: u64,
}

impl CacheUsage {
    pub fn total(&self) -> u64 {
        self.blobs
            .saturating_add(self.partial)
            .saturating_add(self.quarantine)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileReport {
    pub removed_entries: usize,
    pub removed_files: usize,
}

struct Inner {
    catalog: CatalogHandle,
    vault: VaultId,
    root: PathBuf,
    budget: u64,
    leases: Mutex<HashMap<BlobId, usize>>,
    flights: Mutex<HashMap<BlobId, Weak<tokio::sync::Mutex<()>>>>,
    touched: Mutex<HashMap<BlobId, Timestamp>>,
}

/// Cheap to clone; one per writer-owned vault.
#[derive(Clone)]
pub struct BlobCache {
    inner: Arc<Inner>,
}

/// Keeps a verified blob from eviction while a transfer, export or open copy
/// reads it.
pub struct Lease {
    cache: BlobCache,
    blob: BlobId,
    path: PathBuf,
    size: u64,
    sha256: Hash256,
}

impl Lease {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn blob_id(&self) -> BlobId {
        self.blob
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn sha256(&self) -> Hash256 {
        self.sha256
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut leases = lock(&self.cache.inner.leases);
        if let Some(count) = leases.get_mut(&self.blob) {
            *count -= 1;
            if *count == 0 {
                leases.remove(&self.blob);
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> Result<Timestamp, CacheError> {
    Timestamp::from_system_time(SystemTime::now()).ok_or(CacheError::Io)
}

fn regular_dir(path: &Path) -> Result<PathBuf, CacheError> {
    if !path.is_absolute() {
        return Err(CacheError::InvalidDestination);
    }
    fs::create_dir_all(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(CacheError::InvalidDestination);
    }
    Ok(path.canonicalize()?)
}

pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn remove_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() || is_link(&metadata) => {
            fs::remove_file(path)?;
            Ok(true)
        }
        Ok(_) => Err(io::ErrorKind::InvalidInput.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn dir_bytes(path: &Path) -> io::Result<u64> {
    let mut total = 0_u64;
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let metadata = fs::symlink_metadata(entry?.path())?;
        if is_link(&metadata) {
            continue;
        }
        total = total.saturating_add(if metadata.is_dir() { 0 } else { metadata.len() });
    }
    Ok(total)
}

/// Copies verified bytes into a new exclusive file, re-checking size and hash
/// while copying. Never follows a link and never truncates an existing file.
fn copy_verified(
    source: &Path,
    size: u64,
    sha256: Hash256,
    output: &mut File,
) -> Result<(), CacheError> {
    let (mut input, _) = open_regular(source)?;
    if stream(&mut input, output, size)? != sha256 {
        return Err(CacheError::Corrupt);
    }
    output.sync_all()?;
    Ok(())
}

pub(crate) fn validated_name(name: &LogicalName) -> Result<&str, CacheError> {
    ExportPath::new(vec![name.clone()]).map_err(|_| CacheError::InvalidName)?;
    Ok(name.as_str())
}

impl BlobCache {
    pub fn open(
        catalog: CatalogHandle,
        vault: VaultId,
        config: CacheConfig,
    ) -> Result<Self, CacheError> {
        let root = regular_dir(&config.root)?;
        for sub in ["blobs", "partial", "quarantine"] {
            regular_dir(&root.join(sub))?;
        }
        Ok(Self {
            inner: Arc::new(Inner {
                catalog,
                vault,
                root,
                budget: config.budget_bytes,
                leases: Mutex::default(),
                flights: Mutex::default(),
                touched: Mutex::default(),
            }),
        })
    }

    fn relative(blob: BlobId) -> String {
        format!("blobs/{blob}")
    }

    fn blob_path(&self, blob: BlobId) -> PathBuf {
        self.inner.root.join("blobs").join(blob.to_string())
    }

    /// Exclusive per-blob section: concurrent readers of one blob share a
    /// single download instead of fetching it twice.
    pub async fn flight(&self, blob: BlobId) -> OwnedMutexGuard<()> {
        let gate = {
            let mut flights = lock(&self.inner.flights);
            flights.retain(|_, weak| weak.strong_count() > 0);
            match flights.get(&blob).and_then(Weak::upgrade) {
                Some(gate) => gate,
                None => {
                    let gate = Arc::new(tokio::sync::Mutex::new(()));
                    flights.insert(blob, Arc::downgrade(&gate));
                    gate
                }
            }
        };
        gate.lock_owned().await
    }

    /// A fresh download target; the transport creates it exclusively.
    pub fn partial_path(&self, blob: BlobId) -> PathBuf {
        self.inner
            .root
            .join("partial")
            .join(format!("{blob}-{}.part", uuid::Uuid::new_v4()))
    }

    /// Where a file in parts is rebuilt (#87): a stable name, so the parts
    /// already appended survive between the steps of one download. Like
    /// every partial file, it is removed by `reconcile` after a restart.
    pub fn assembly_path(&self, blob: BlobId) -> PathBuf {
        self.inner
            .root
            .join("partial")
            .join(format!("{blob}.parts"))
    }

    pub fn queued_assembly_path(&self, job: gramvault_domain::JobId) -> PathBuf {
        self.inner
            .root
            .join("partial")
            .join(format!("{job}.download"))
    }

    fn lease(&self, content: &ContentRef) -> Lease {
        *lock(&self.inner.leases).entry(content.blob_id).or_insert(0) += 1;
        Lease {
            cache: self.clone(),
            blob: content.blob_id,
            path: self.blob_path(content.blob_id),
            size: content.size,
            sha256: content.sha256,
        }
    }

    pub fn is_leased(&self, blob: BlobId) -> bool {
        lock(&self.inner.leases).contains_key(&blob)
    }

    fn quarantine(&self, path: &Path, blob: BlobId) -> io::Result<()> {
        let target = self
            .inner
            .root
            .join("quarantine")
            .join(format!("{blob}-{}", uuid::Uuid::new_v4()));
        match fs::rename(path, target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    /// Returns a lease only for bytes that hash correctly right now. A
    /// corrupted entry is quarantined and reported as absent.
    pub async fn lookup(&self, content: &ContentRef) -> Result<Option<Lease>, CacheError> {
        let catalog = &self.inner.catalog;
        let Some(mut entry) = catalog.cache_get(self.inner.vault, content.blob_id).await? else {
            return Ok(None);
        };
        if entry.state != CacheState::Verified {
            return Ok(None);
        }
        let path = self.blob_path(content.blob_id);
        let (check, size, hash) = (path.clone(), content.size, content.sha256);
        let verified = tokio::task::spawn_blocking(move || verify_download(&check, size, hash))
            .await
            .map_err(|_| CacheError::Worker)?;
        if verified.is_err() {
            let (bad, blob) = (path, content.blob_id);
            let cache = self.clone();
            tokio::task::spawn_blocking(move || cache.quarantine(&bad, blob))
                .await
                .map_err(|_| CacheError::Worker)??;
            entry.state = CacheState::Missing;
            catalog.cache_put(self.inner.vault, entry).await?;
            return Ok(None);
        }
        lock(&self.inner.touched).insert(content.blob_id, now()?);
        Ok(Some(self.lease(content)))
    }

    /// Verifies a completed download and publishes it under its internal
    /// name. Mismatched bytes go to quarantine and never become a cache hit.
    pub async fn publish(
        &self,
        content: &ContentRef,
        partial: PathBuf,
    ) -> Result<Lease, CacheError> {
        let target = self.blob_path(content.blob_id);
        let cache = self.clone();
        let (size, hash, blob) = (content.size, content.sha256, content.blob_id);
        let root = self.inner.root.join("blobs");
        tokio::task::spawn_blocking(move || -> Result<(), CacheError> {
            if verify_download(&partial, size, hash).is_err() {
                cache.quarantine(&partial, blob)?;
                return Err(CacheError::Corrupt);
            }
            // Windows flushes only through a handle opened for writing.
            fs::OpenOptions::new()
                .write(true)
                .open(&partial)?
                .sync_all()?;
            fs::rename(&partial, &target)?;
            sync_dir(&root)?;
            Ok(())
        })
        .await
        .map_err(|_| CacheError::Worker)??;
        let at = now()?;
        self.inner
            .catalog
            .cache_put(
                self.inner.vault,
                CacheEntry {
                    blob_id: content.blob_id,
                    path: Self::relative(content.blob_id),
                    size: content.size,
                    verified_at: Some(at.clone()),
                    last_access: at,
                    pinned: false,
                    state: CacheState::Verified,
                },
            )
            .await?;
        let lease = self.lease(content);
        self.evict().await?;
        Ok(lease)
    }

    /// Writes batched access times.
    pub async fn flush_access(&self) -> Result<(), CacheError> {
        let batch: Vec<_> = lock(&self.inner.touched).drain().collect();
        if !batch.is_empty() {
            self.inner
                .catalog
                .cache_touch(self.inner.vault, batch)
                .await?;
        }
        Ok(())
    }

    /// LRU eviction in bytes. Pinned and leased blobs are never removed.
    pub async fn evict(&self) -> Result<u64, CacheError> {
        self.flush_access().await?;
        let catalog = &self.inner.catalog;
        let entries = catalog.cache_list(self.inner.vault).await?;
        let mut total: u64 = entries
            .iter()
            .filter(|e| e.state == CacheState::Verified)
            .map(|e| e.size)
            .sum();
        let mut freed = 0;
        for mut entry in entries {
            if total <= self.inner.budget {
                break;
            }
            if entry.state != CacheState::Verified || entry.pinned || self.is_leased(entry.blob_id)
            {
                continue;
            }
            entry.state = CacheState::Evicting;
            let (blob, size) = (entry.blob_id, entry.size);
            catalog.cache_put(self.inner.vault, entry).await?;
            let path = self.blob_path(blob);
            tokio::task::spawn_blocking(move || remove_file(&path))
                .await
                .map_err(|_| CacheError::Worker)??;
            catalog.cache_remove(self.inner.vault, blob).await?;
            total -= size;
            freed += size;
        }
        Ok(freed)
    }

    /// Removes the local copy of a blob that left the catalog (purged
    /// content). A copy still leased by a reader stays until a later pass.
    pub fn discard(&self, blob: BlobId) -> Result<bool, CacheError> {
        if self.is_leased(blob) {
            return Ok(false);
        }
        Ok(remove_file(&self.blob_path(blob))?)
    }

    /// Repairs differences between the catalog and the disk after a crash.
    pub async fn reconcile(&self) -> Result<ReconcileReport, CacheError> {
        let catalog = &self.inner.catalog;
        let mut report = ReconcileReport::default();
        let mut keep = std::collections::HashSet::new();
        for entry in catalog.cache_list(self.inner.vault).await? {
            let path = self.blob_path(entry.blob_id);
            let present = fs::symlink_metadata(&path)
                .is_ok_and(|m| m.is_file() && !is_link(&m) && m.len() == entry.size);
            if entry.state == CacheState::Verified && present {
                keep.insert(entry.blob_id.to_string());
                continue;
            }
            if self.is_leased(entry.blob_id) {
                keep.insert(entry.blob_id.to_string());
                continue;
            }
            if remove_file(&path)? {
                report.removed_files += 1;
            }
            catalog
                .cache_remove(self.inner.vault, entry.blob_id)
                .await?;
            report.removed_entries += 1;
        }
        let resumable = catalog
            .downloads(self.inner.vault, true, 1)
            .await?
            .into_iter()
            .find(|job| job.state == "running")
            .map(|job| self.queued_assembly_path(job.id));
        let root = self.inner.root.clone();
        let removed = tokio::task::spawn_blocking(move || -> io::Result<usize> {
            let mut removed = 0;
            for entry in fs::read_dir(root.join("partial"))? {
                let path = entry?.path();
                if resumable.as_ref() != Some(&path) && remove_file(&path)? {
                    removed += 1;
                }
            }
            for entry in fs::read_dir(root.join("blobs"))? {
                let entry = entry?;
                let known = entry.file_name().to_str().is_some_and(|n| keep.contains(n));
                if !known && remove_file(&entry.path())? {
                    removed += 1;
                }
            }
            Ok(removed)
        })
        .await
        .map_err(|_| CacheError::Worker)??;
        report.removed_files += removed;
        Ok(report)
    }

    pub fn usage(&self) -> io::Result<CacheUsage> {
        Ok(CacheUsage {
            blobs: dir_bytes(&self.inner.root.join("blobs"))?,
            partial: dir_bytes(&self.inner.root.join("partial"))?,
            quarantine: dir_bytes(&self.inner.root.join("quarantine"))?,
        })
    }

    /// Exports verified bytes: exclusive temporary file in the destination
    /// directory, flush, then an atomic rename chosen by the conflict policy.
    /// A failed replacement leaves the existing destination untouched.
    pub async fn export(
        &self,
        lease: &Lease,
        destination: &Path,
        name: &LogicalName,
        conflict: Conflict,
    ) -> Result<ExportOutcome, CacheError> {
        let name = validated_name(name)?.to_owned();
        let dir = destination.to_owned();
        let (source, size, hash) = (lease.path.clone(), lease.size, lease.sha256);
        tokio::task::spawn_blocking(move || {
            export_blocking(&source, size, hash, &dir, &name, conflict)
        })
        .await
        .map_err(|_| CacheError::Worker)?
    }
}

fn export_blocking(
    source: &Path,
    size: u64,
    sha256: Hash256,
    dir: &Path,
    name: &str,
    conflict: Conflict,
) -> Result<ExportOutcome, CacheError> {
    let metadata = fs::symlink_metadata(dir).map_err(|_| CacheError::InvalidDestination)?;
    if !dir.is_absolute() || !metadata.is_dir() || is_link(&metadata) {
        return Err(CacheError::InvalidDestination);
    }
    // Disk operations use `io_dir` (on Windows the extended `\\?\` form, so
    // the final rename also works beyond 260 characters); the outcome keeps
    // the path as the user gave it.
    let io_dir = extended(dir)?;
    let target = dir.join(name);
    if conflict == Conflict::Skip && fs::symlink_metadata(io_dir.join(name)).is_ok() {
        return Ok(ExportOutcome::Skipped(target));
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".gramvault-")
        .suffix(".part")
        .tempfile_in(&io_dir)?;
    copy_verified(source, size, sha256, temp.as_file_mut())?;
    let outcome = match conflict {
        Conflict::Replace => {
            temp.persist(io_dir.join(name))
                .map_err(|_| CacheError::Io)?;
            ExportOutcome::Written(target)
        }
        Conflict::Skip => match temp.persist_noclobber(io_dir.join(name)) {
            Ok(_) => ExportOutcome::Written(target),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                ExportOutcome::Skipped(target)
            }
            Err(_) => return Err(CacheError::Io),
        },
        Conflict::Rename => {
            let mut candidate = name.to_owned();
            let mut n = 1;
            loop {
                match temp.persist_noclobber(io_dir.join(&candidate)) {
                    Ok(_) => break ExportOutcome::Written(dir.join(&candidate)),
                    Err(error)
                        if error.error.kind() == io::ErrorKind::AlreadyExists && n < 10_000 =>
                    {
                        temp = error.file;
                        candidate = crate::folders::paths::numbered(name, n);
                        n += 1;
                    }
                    Err(_) => return Err(CacheError::Io),
                }
            }
        }
    };
    sync_dir(&io_dir)?;
    Ok(outcome)
}

/// The directory in the form every file API accepts at any length: on
/// Windows the canonical `\\?\` path (the destination itself was already
/// checked not to be a link); elsewhere unchanged.
pub(crate) fn extended(dir: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        dir.canonicalize()
    }
    #[cfg(not(windows))]
    {
        Ok(dir.to_path_buf())
    }
}

#[cfg(test)]
mod tests;
