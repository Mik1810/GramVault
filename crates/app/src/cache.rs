//! Download work area of one vault, and the last step of every download.
//!
//! GramVault keeps no copy of the files it downloads (11 December 2026): each
//! download is rebuilt in the folder the user chose, checked against its size
//! and SHA-256, and only then given its name. `partial/` under the vault cache
//! root holds just the document copied from TDLib until its bytes are
//! appended there. Earlier versions kept verified copies in `blobs/` and
//! mismatched bytes in `quarantine/`: opening the archive deletes both, with
//! anything a crash left in `partial/`.
use crate::transfers::{StagingError, disk::Stop, is_link, same_snapshot, verify_until};
use gramvault_catalog::CatalogError;
use gramvault_domain::{BlobId, ExportPath, Hash256, LogicalName};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, Weak},
};
use tokio::sync::OwnedMutexGuard;

/// Errors of the local files a download reads and writes.
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("downloaded bytes do not match the expected size and SHA-256")]
    Corrupt,
    #[error("the name cannot be used for a file on Windows")]
    InvalidName,
    #[error("the destination is not a usable directory")]
    InvalidDestination,
    #[error("file I/O failed; close applications using the file and try again")]
    Io,
    #[error("local file worker stopped")]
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
            StagingError::Budget | StagingError::Full | StagingError::Io => Self::Io,
        }
    }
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

struct Inner {
    root: PathBuf,
    flights: Mutex<HashMap<BlobId, Weak<tokio::sync::Mutex<()>>>>,
}

/// Cheap to clone; one per writer-owned vault.
#[derive(Clone)]
pub struct DownloadArea {
    inner: Arc<Inner>,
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
    fs::File::open(path)?.sync_all()?;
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

pub(crate) fn validated_name(name: &LogicalName) -> Result<&str, CacheError> {
    ExportPath::new(vec![name.clone()]).map_err(|_| CacheError::InvalidName)?;
    Ok(name.as_str())
}

/// `dir` as a download destination: an absolute directory, never a link.
/// Returns the form every file API accepts at any length.
pub(crate) fn usable_dir(dir: &Path) -> Result<PathBuf, CacheError> {
    crate::transfers::reach::touch(dir);
    let metadata = fs::symlink_metadata(dir).map_err(|_| CacheError::InvalidDestination)?;
    if !dir.is_absolute() || !metadata.is_dir() || is_link(&metadata) {
        return Err(CacheError::InvalidDestination);
    }
    Ok(extended(dir)?)
}

impl DownloadArea {
    pub fn open(root: &Path) -> Result<Self, CacheError> {
        let root = regular_dir(root)?;
        regular_dir(&root.join("partial"))?;
        Ok(Self {
            inner: Arc::new(Inner {
                root,
                flights: Mutex::default(),
            }),
        })
    }

    /// Exclusive per-blob section: two downloads of the same content never
    /// write the same file being rebuilt at once.
    pub async fn flight(&self, blob: BlobId) -> OwnedMutexGuard<()> {
        let gate = {
            let mut flights = self
                .inner
                .flights
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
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

    /// A fresh target for one document; the transport creates it exclusively.
    pub fn partial_path(&self, blob: BlobId) -> PathBuf {
        self.inner
            .root
            .join("partial")
            .join(format!("{blob}-{}.part", uuid::Uuid::new_v4()))
    }

    /// Deletes what a crash left in `partial/` and the copies that earlier
    /// versions kept. Only while no download runs: when the archive opens.
    /// Returns how many files were deleted.
    pub fn clear(&self) -> io::Result<usize> {
        let mut removed = 0;
        for entry in fs::read_dir(self.inner.root.join("partial"))? {
            if remove_file(&entry?.path()).unwrap_or(false) {
                removed += 1;
            }
        }
        for retired in ["blobs", "quarantine"] {
            let dir = self.inner.root.join(retired);
            if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !is_link(&m)) {
                removed += fs::read_dir(&dir)?.count();
                fs::remove_dir_all(&dir)?;
            }
        }
        Ok(removed)
    }
}

/// The last step of a download. `assembly`, the file rebuilt in `dir` and
/// checked by [`verify`], takes `name` as `conflict` says:
/// `Skip` never touches an existing file, `Rename` picks `name (n).ext`,
/// `Replace` replaces it atomically. The assembly is deleted when it cannot take its name, unless `keep` (the download queue
/// then publishes the same bytes under another name). A failed replacement
/// leaves the existing destination untouched.
///
/// `verified` is what the file looked like when [`verify`] read it: one
/// changed since is refused.
pub(crate) fn place(
    assembly: &Path,
    dir: &Path,
    name: &str,
    conflict: Conflict,
    verified: &fs::Metadata,
    keep: bool,
) -> Result<ExportOutcome, CacheError> {
    // Disk operations use `io_dir` (on Windows the extended `\\?\` form, so
    // the final rename also works beyond 260 characters); the outcome keeps
    // the path as the user gave it.
    let io_dir = usable_dir(dir)?;
    if !same_snapshot(verified, &fs::symlink_metadata(assembly)?) {
        let _ = remove_file(assembly);
        return Err(CacheError::Corrupt);
    }
    let mut temp = tempfile::TempPath::try_from_path(assembly)?;
    temp.disable_cleanup(keep);
    let target = dir.join(name);
    let outcome = match conflict {
        Conflict::Replace => {
            temp.persist(io_dir.join(name))
                .map_err(|_| CacheError::Io)?;
            ExportOutcome::Written(target)
        }
        Conflict::Skip => match temp.persist_noclobber(io_dir.join(name)) {
            Ok(()) => ExportOutcome::Written(target),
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
                    Ok(()) => break ExportOutcome::Written(dir.join(&candidate)),
                    Err(error)
                        if error.error.kind() == io::ErrorKind::AlreadyExists && n < 10_000 =>
                    {
                        temp = error.path;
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

/// Reads the rebuilt file again before it takes its name. One that differs is
/// deleted; when it could not be read, or was only stopped, it is left to the
/// caller.
pub(crate) fn verify(
    assembly: &Path,
    (size, sha256): (u64, Hash256),
    stop: &Stop,
) -> Result<fs::Metadata, CacheError> {
    verify_until(assembly, size, sha256, stop).map_err(|error| {
        let error = CacheError::from(error);
        if matches!(error, CacheError::Corrupt) && !stop.is_set() {
            let _ = remove_file(assembly);
        }
        error
    })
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
