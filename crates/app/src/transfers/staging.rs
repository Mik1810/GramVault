use super::disk::Stop;
use gramvault_domain::{BlobId, Hash256, OperationId};
use gramvault_protocol::{
    Sha256Stream,
    crypto::{ArchiveKey, SEAL_OVERHEAD},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

const BUFFER_BYTES: usize = 1024 * 1024;
/// Attempts in a row that may leave a sent part on disk before its space is
/// no longer expected back.
const HELD_ATTEMPTS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StagingError {
    #[error("source or staging entry is not a regular file")]
    InvalidSource,
    #[error("source changed while preparing the upload")]
    SourceChanged,
    #[error("the file exceeds the available staging or upload budget")]
    Budget,
    /// No room right now: other staged files are in the way.
    #[error("no room in staging until other uploads free it")]
    Full,
    #[error("staging I/O failed; close applications using the source file and try again")]
    Io,
}

impl From<io::Error> for StagingError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::StorageFull {
            Self::Budget
        } else {
            Self::Io
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: Hash256,
    pub stored: Option<(u64, Hash256)>,
}

/// A file larger than one document (#87), read once: the size and SHA-256
/// of the whole file and of each part, in order. Nothing is copied yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartedFile {
    pub size: u64,
    pub sha256: Hash256,
    pub parts: Vec<(u64, Hash256)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prepared {
    Whole(StagedFile),
    Parts(PartedFile),
}

/// Staged bytes by owner and free disk space, read together.
pub(super) struct Snapshot {
    pub used: HashMap<Option<OperationId>, u64>,
    free: u64,
}

/// What every stager of one staging folder shares, however it was built.
#[derive(Default)]
struct Folder {
    /// Covers quota checks and file publication, including two simultaneous
    /// preparations of the same job, and keeps a cleanup away from a copy
    /// that is still being written.
    gate: Mutex<()>,
    /// Operations whose copies a cleanup could not remove.
    stuck: Mutex<HashSet<OperationId>>,
    /// Grows whenever staged bytes are removed or a part is confirmed.
    released: AtomicU64,
    /// Consecutive attempts that left a sent part on disk, by operation.
    held_parts: Mutex<HashMap<OperationId, u32>>,
}

fn folder(root: &Path) -> Arc<Folder> {
    static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Folder>>>> = LazyLock::new(Mutex::default);
    FOLDERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(root.to_path_buf())
        .or_default()
        .clone()
}

/// The operation a staged entry belongs to, only for the exact names
/// GramVault writes: the files `<id>.ready`, `<id>.part`, `<id>.pNNN.ready`,
/// `<id>.pNNN.part` and `event-<id>.json` or `.age`, the folders
/// `<id>.sealed` and `<id>.named`. Anything else belongs to nobody.
fn owner(name: &str, is_dir: bool) -> Option<OperationId> {
    if let Some(event) = name.strip_prefix("event-") {
        let id = event
            .strip_suffix(".json")
            .or_else(|| event.strip_suffix(".age"))?;
        return (!is_dir).then(|| id.parse().ok()).flatten();
    }
    let (id, rest) = name.split_once('.')?;
    let known = if is_dir {
        rest == "sealed" || rest == "named"
    } else {
        rest == "ready" || rest == "part" || is_part_name(rest)
    };
    known.then(|| id.parse().ok()).flatten()
}

/// `pNNN.ready` or `pNNN.part`, what follows the ID of a part.
fn is_part_name(rest: &str) -> bool {
    rest.strip_prefix('p')
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(index, kind)| {
            index.len() == 3
                && index.bytes().all(|b| b.is_ascii_digit())
                // Parts are numbered from 1.
                && index != "000"
                && (kind == "ready" || kind == "part")
        })
}

/// A stager of one staging folder; all of them share its `Folder`.
#[derive(Clone)]
pub struct Stager {
    root: PathBuf,
    budget: u64,
    reserve: u64,
    upload_limit: u64,
    /// Size of each part of a file over `upload_limit` (#87); 0 refuses
    /// such a file as before.
    part_bytes: u64,
    key: Option<Arc<ArchiveKey>>,
    sealed_blob: Option<BlobId>,
    shared: Arc<Folder>,
}

impl Stager {
    pub(crate) fn limited_to(&self, upload_limit: u64) -> Result<Self, StagingError> {
        if upload_limit == 0 {
            return Err(StagingError::Budget);
        }
        let stager = Self {
            upload_limit: self.upload_limit.min(upload_limit),
            ..self.clone()
        };
        Ok(stager.with_part_size(self.part_bytes))
    }

    /// Splits a file over the upload limit into parts of `part_bytes`,
    /// smaller than the limit so such a file always has at least two.
    pub fn with_part_size(mut self, part_bytes: u64) -> Self {
        self.part_bytes = part_bytes.min(self.plain_limit().saturating_sub(1));
        self
    }

    pub fn with_archive_key(mut self, key: Arc<ArchiveKey>) -> Self {
        self.key = Some(key);
        let part_bytes = self.part_bytes;
        self.with_part_size(part_bytes)
    }

    pub(super) fn archive_key(&self) -> Option<&ArchiveKey> {
        self.key.as_deref()
    }

    pub(super) fn for_blob(mut self, blob: BlobId) -> Self {
        self.sealed_blob = self.key.as_ref().map(|_| blob);
        self
    }

    fn document_bytes(&self, plain: u64) -> u64 {
        if self.key.is_some() {
            // Room for the age header, nonce, and an authentication tag
            // per 64 KiB chunk even when one document approaches 4 GiB.
            plain.saturating_add(SEAL_OVERHEAD + 16 * plain.div_ceil(65_536))
        } else {
            plain
        }
    }

    fn plain_limit(&self) -> u64 {
        self.upload_limit
            .saturating_sub(self.document_bytes(self.upload_limit) - self.upload_limit)
    }

    /// The largest file accepted: one document, or 999 parts.
    pub fn max_file_bytes(&self) -> u64 {
        if self.part_bytes == 0 {
            self.plain_limit()
        } else {
            self.part_bytes
                .saturating_mul(gramvault_protocol::limits::MAX_BLOB_PARTS as u64)
        }
    }

    fn splits(&self, size: u64) -> bool {
        self.part_bytes > 0 && size > self.plain_limit()
    }

    pub fn new(
        root: PathBuf,
        budget: u64,
        reserve: u64,
        upload_limit: u64,
    ) -> Result<Self, StagingError> {
        if !root.is_absolute() || budget == 0 || upload_limit == 0 {
            return Err(StagingError::InvalidSource);
        }
        let root = root.canonicalize()?;
        if !fs::metadata(&root)?.is_dir() {
            return Err(StagingError::InvalidSource);
        }
        let shared = folder(&root);
        Ok(Self {
            root,
            budget,
            reserve,
            upload_limit: upload_limit.min(i64::MAX as u64),
            part_bytes: 0,
            key: None,
            sealed_blob: None,
            shared,
        })
    }

    pub fn preflight(&self, source: &Path) -> Result<(), StagingError> {
        let _guard = self.lock();
        let (_, metadata) = open_regular(source)?;
        // Only what could never be staged is refused here: what is staged
        // now will be gone by the time this file's turn comes.
        let bytes = self.document_bytes(self.staged_at_once(metadata.len())?);
        self.check_limits(bytes)?;
        let used: u64 = self.usage()?.values().sum();
        if bytes.saturating_add(self.reserve)
            > fs2::available_space(&self.root)?.saturating_add(used)
        {
            return Err(StagingError::Budget);
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.shared
            .gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn check_limits(&self, bytes: u64) -> Result<(), StagingError> {
        if bytes > self.upload_limit || bytes > self.budget {
            return Err(StagingError::Budget);
        }
        Ok(())
    }

    /// Bytes staged at the same time for a file of `size`: all of it, or
    /// one part of a file in parts.
    fn staged_at_once(&self, size: u64) -> Result<u64, StagingError> {
        if !self.splits(size) {
            return Ok(size);
        }
        if size > self.max_file_bytes() {
            return Err(StagingError::Budget);
        }
        Ok(self.part_bytes)
    }

    /// Staged bytes by the operation that owns them; None for what belongs
    /// to no operation.
    pub(super) fn usage(&self) -> Result<HashMap<Option<OperationId>, u64>, StagingError> {
        let mut used = HashMap::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            // An entry renamed or removed while listing is simply gone.
            let Some(metadata) = present(fs::symlink_metadata(entry.path()))? else {
                continue;
            };
            if is_link(&metadata) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_str().unwrap_or_default();
            let owner = owner(name, metadata.is_dir());
            if metadata.is_file() {
                *used.entry(owner).or_insert(0) += metadata.len();
            } else if metadata.is_dir() && name.ends_with(".sealed") {
                let total = used.entry(owner).or_insert(0);
                let Some(files) = present(fs::read_dir(entry.path()))? else {
                    continue;
                };
                for file in files {
                    let file = file?.path();
                    if let Some(metadata) = present(fs::symlink_metadata(file))?
                        && metadata.is_file()
                        && !is_link(&metadata)
                    {
                        *total += metadata.len();
                    }
                }
            } else if metadata.is_dir() && owner.is_some() {
                // Named copies: hard links, their bytes are counted above.
                used.entry(owner).or_insert(0);
            }
        }
        Ok(used)
    }

    fn check_budget(&self, bytes: u64) -> Result<(), StagingError> {
        self.check_limits(bytes)?;
        let used: u64 = self.usage()?.values().sum();
        if used.saturating_add(bytes) > self.budget
            || bytes.saturating_add(self.reserve) > fs2::available_space(&self.root)?
        {
            return Err(StagingError::Full);
        }
        Ok(())
    }

    /// The usage and the free disk space as of one moment: no copy is being
    /// published or removed by a stager of this folder while they are read.
    /// Blocks while one is.
    pub(super) fn snapshot(&self) -> Result<Snapshot, StagingError> {
        let _guard = self.lock();
        Ok(Snapshot {
            used: self.usage()?,
            free: fs2::available_space(&self.root)?,
        })
    }

    /// Whether `bytes` would have fitted at that moment, once
    /// `reclaimable` of the staged bytes are gone.
    pub(super) fn could_fit(&self, bytes: u64, at: &Snapshot, reclaimable: u64) -> bool {
        let used: u64 = at.used.values().sum();
        self.check_limits(bytes).is_ok()
            && used.saturating_sub(reclaimable).saturating_add(bytes) <= self.budget
            && bytes.saturating_add(self.reserve) <= at.free.saturating_add(reclaimable)
    }

    /// Whether the sent parts of this operation have been held too long to
    /// be waited for, by it or by anyone else.
    pub(super) fn parts_given_up(&self, operation: OperationId) -> bool {
        self.shared
            .held_parts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&operation)
            .is_some_and(|attempts| *attempts > HELD_ATTEMPTS)
    }

    /// Records whether sent parts of an operation stayed on disk, and says
    /// if they can still be expected to go: a file held for a moment does,
    /// one held attempt after attempt is not waited for.
    pub(super) fn parts_may_go(&self, operation: OperationId, held: bool) -> bool {
        let mut parts = self
            .shared
            .held_parts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !held {
            parts.remove(&operation);
            return true;
        }
        let attempts = parts.entry(operation).or_insert(0);
        *attempts = attempts.saturating_add(1);
        *attempts <= HELD_ATTEMPTS
    }

    /// Whether named copies of this operation are still on disk.
    pub(super) fn has_named_copies(&self, operation: OperationId) -> bool {
        fs::symlink_metadata(super::tdlib::named_dir(&self.root, operation)).is_ok()
    }

    /// The staging space a whole copy of `source` needs.
    pub(super) fn room_for(&self, source: &Path) -> Result<u64, StagingError> {
        let (_, metadata) = open_regular(source)?;
        Ok(self.document_bytes(self.staged_at_once(metadata.len())?))
    }

    /// The staging space a part of `size` bytes needs.
    pub(super) fn room_for_part(&self, size: u64) -> u64 {
        self.document_bytes(size)
    }

    /// The bytes of a sent part still on disk.
    pub(super) fn part_bytes_on_disk(&self, operation: OperationId, index: u16) -> u64 {
        fs::symlink_metadata(self.part_path(operation, index))
            .map(|metadata| metadata.len())
            .unwrap_or(0)
    }

    /// Whether a whole copy of this operation was already published.
    pub(super) fn has_copy(&self, operation: OperationId) -> bool {
        fs::symlink_metadata(self.root.join(format!("{operation}.ready"))).is_ok()
            || fs::symlink_metadata(sealed_dir(&self.root, operation)).is_ok()
    }

    pub(super) fn is_stuck(&self, operation: OperationId) -> bool {
        self.stuck().contains(&operation)
    }

    pub(super) fn set_stuck(&self, operation: OperationId, stuck: bool) {
        if stuck {
            self.stuck().insert(operation);
        } else {
            self.stuck().remove(&operation);
        }
    }

    fn stuck(&self) -> MutexGuard<'_, HashSet<OperationId>> {
        self.shared
            .stuck
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts up whenever staged space is given back.
    pub(crate) fn released(&self) -> u64 {
        self.shared.released.load(Ordering::Relaxed)
    }

    pub(super) fn note_released(&self) {
        self.shared.released.fetch_add(1, Ordering::Relaxed);
    }

    /// Removes the unpublished copies an interrupted run left: under the
    /// gate none of them is being written.
    pub(super) fn remove_partial_copies(&self) -> Result<(), StagingError> {
        let _guard = self.lock();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(name) = name.to_str()
                && name.ends_with(".part")
                && entry.file_type()?.is_file()
                && owner(name, false).is_some()
                && fs::remove_file(entry.path()).is_ok()
            {
                self.note_released();
            }
        }
        Ok(())
    }

    /// Removes the events of an operation that has no data.
    pub(super) fn remove_event_files(&self, operation: OperationId) -> Result<(), StagingError> {
        let _guard = self.lock();
        remove_events(&self.root, operation)
    }

    /// Removes all of a closed operation that was never sent: the whole
    /// copy, the parts, the event and the named copies.
    pub(super) fn remove_all(&self, operation: OperationId) -> Result<(), StagingError> {
        {
            let _guard = self.lock();
            remove_regular(&self.root.join(format!("{operation}.ready")))?;
            remove_regular(&self.root.join(format!("{operation}.part")))?;
        }
        self.remove_parts(operation)
    }

    /// Call only for a durable Preparing job. A published file wins over the
    /// original source on recovery. A leftover partial copy has no receipt.
    pub fn prepare(
        &self,
        operation: OperationId,
        source: &Path,
    ) -> Result<StagedFile, StagingError> {
        let _guard = self.lock();
        let ready = self.ready_path(operation);
        match fs::symlink_metadata(&ready) {
            Ok(_) => return self.inspect(&ready),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let part = self.root.join(format!("{operation}.part"));
        match fs::symlink_metadata(&part) {
            Ok(metadata) if metadata.is_file() && !is_link(&metadata) => fs::remove_file(&part)?,
            Ok(_) => return Err(StagingError::InvalidSource),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let (mut input, snapshot) = open_regular(source)?;
        self.check_budget(self.document_bytes(snapshot.len()))?;
        let result = self
            .copy(&mut input, &part, snapshot.len())
            .and_then(|sha256| {
                check_snapshot(source, &input, &snapshot)?;
                Ok(sha256)
            });
        let sha256 = match result {
            Ok(hash) => hash,
            Err(error) => {
                let _ = fs::remove_file(&part);
                return Err(error);
            }
        };
        self.publish(&part, ready, snapshot.len(), sha256)
    }

    fn ready_path(&self, operation: OperationId) -> PathBuf {
        match self.sealed_blob {
            Some(blob) => sealed_path(&self.root, operation, blob, None),
            None => self.root.join(format!("{operation}.ready")),
        }
    }

    /// A whole copy as before, or (#87) the plan of a file over the upload
    /// limit. A whole copy already staged wins on recovery.
    pub fn prepare_any(
        &self,
        operation: OperationId,
        source: &Path,
    ) -> Result<Prepared, StagingError> {
        if self.part_bytes > 0 && fs::symlink_metadata(self.ready_path(operation)).is_err() {
            let (_, metadata) = open_regular(source)?;
            if self.splits(metadata.len()) {
                return self.plan_parts(source).map(Prepared::Parts);
            }
        }
        self.prepare(operation, source).map(Prepared::Whole)
    }

    /// Reads the source once, hashing the whole file and each part.
    fn plan_parts(&self, source: &Path) -> Result<PartedFile, StagingError> {
        let (mut input, snapshot) = open_regular(source)?;
        let size = snapshot.len();
        // Nothing is staged here: only the limits count.
        self.check_limits(self.document_bytes(self.staged_at_once(size)?))?;
        let mut whole = Sha256::new();
        let mut buffer = vec![0; BUFFER_BYTES];
        let mut parts = Vec::new();
        let mut remaining = size;
        while remaining > 0 {
            let part = remaining.min(self.part_bytes);
            let mut digest = Sha256::new();
            let mut left = part;
            while left > 0 {
                let want = left.min(BUFFER_BYTES as u64) as usize;
                let count = input.read(&mut buffer[..want])?;
                if count == 0 {
                    return Err(StagingError::SourceChanged);
                }
                digest.update(&buffer[..count]);
                whole.update(&buffer[..count]);
                left -= count as u64;
            }
            parts.push((part, Hash256::from_bytes(digest.finalize().into())));
            remaining -= part;
        }
        if input.read(&mut buffer[..1])? != 0 {
            return Err(StagingError::SourceChanged);
        }
        check_snapshot(source, &input, &snapshot)?;
        Ok(PartedFile {
            size,
            sha256: Hash256::from_bytes(whole.finalize().into()),
            parts,
        })
    }

    /// Where the catalog records the parts of an upload: nothing is stored
    /// at this path itself, each part is staged next to it in turn.
    pub fn parts_path(&self, operation: OperationId) -> PathBuf {
        self.root.join(format!("{operation}.parts"))
    }

    pub fn part_path(&self, operation: OperationId, index: u16) -> PathBuf {
        match self.sealed_blob {
            Some(blob) => sealed_path(&self.root, operation, blob, Some(index)),
            None => self.root.join(format!("{operation}.p{index:03}.ready")),
        }
    }

    /// Copies one part of the source into staging, `size` bytes from
    /// `offset`, and checks its SHA-256 against the plan: a source changed
    /// since it was read fails here, before anything is sent.
    pub fn stage_part(
        &self,
        operation: OperationId,
        source: &Path,
        index: u16,
        offset: u64,
        size: u64,
        sha256: Hash256,
    ) -> Result<StagedFile, StagingError> {
        let _guard = self.lock();
        let ready = self.part_path(operation, index);
        match fs::symlink_metadata(&ready) {
            Ok(_) => {
                let staged = self.inspect(&ready)?;
                if staged.size == size && staged.sha256 == sha256 {
                    return Ok(staged);
                }
                remove_regular(&ready)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let temp = self.root.join(format!("{operation}.p{index:03}.part"));
        remove_regular(&temp)?;
        let (mut input, snapshot) = open_regular(source)?;
        if offset
            .checked_add(size)
            .is_none_or(|end| end > snapshot.len())
        {
            return Err(StagingError::SourceChanged);
        }
        self.check_budget(self.document_bytes(size))?;
        input.seek(SeekFrom::Start(offset))?;
        let copied = self.copy(&mut (&mut input).take(size), &temp, size);
        let result = copied.and_then(|hash| {
            if hash != sha256 {
                return Err(StagingError::SourceChanged);
            }
            check_snapshot(source, &input, &snapshot)?;
            Ok(())
        });
        if let Err(error) = result {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        self.publish(&temp, ready, size, sha256)
    }

    fn copy(&self, input: &mut impl Read, path: &Path, size: u64) -> Result<Hash256, StagingError> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        let (file, hash) = if let Some(key) = &self.key {
            let mut writer = key.seal_stream(file)?;
            let hash = stream(input, &mut writer, size)?;
            (writer.finish()?, hash)
        } else {
            let hash = stream(input, &mut file, size)?;
            (file, hash)
        };
        file.sync_all()?;
        Ok(hash)
    }

    fn publish(
        &self,
        temp: &Path,
        ready: PathBuf,
        size: u64,
        sha256: Hash256,
    ) -> Result<StagedFile, StagingError> {
        let stored = if self.key.is_some() {
            let folder = ready.parent().ok_or(StagingError::InvalidSource)?;
            match fs::create_dir(folder) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(folder)?;
                    if !metadata.is_dir() || is_link(&metadata) {
                        return Err(StagingError::InvalidSource);
                    }
                }
                Err(error) => return Err(error.into()),
            }
            Some(self.inspect_document(temp)?)
        } else {
            None
        };
        fs::rename(temp, &ready)?;
        #[cfg(unix)]
        {
            if let Some(parent) = ready.parent().filter(|parent| *parent != self.root) {
                File::open(parent)?.sync_all()?;
            }
            File::open(&self.root)?.sync_all()?;
        }
        Ok(StagedFile {
            path: ready,
            size,
            sha256,
            stored,
        })
    }

    /// Drops one sent part: confirmed on the channel, it is not needed here.
    /// Parts are sent one at a time, so the folder of named copies holds
    /// only this part's hard link, which would otherwise keep its space.
    pub fn remove_part(&self, operation: OperationId, index: u16) -> Result<(), StagingError> {
        let _guard = self.lock();
        let path = self.part_path(operation, index);
        if self.sealed_blob.is_some() {
            match fs::symlink_metadata(sealed_dir(&self.root, operation)) {
                Ok(meta) if !meta.is_dir() || is_link(&meta) => {
                    return Err(StagingError::InvalidSource);
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        remove_regular(&path)?;
        remove_regular(&self.root.join(format!("{operation}.p{index:03}.part")))?;
        if self.sealed_blob.is_some() {
            let _ = fs::remove_dir(sealed_dir(&self.root, operation));
            Ok(())
        } else {
            remove_named(&super::tdlib::named_dir(&self.root, operation))
        }
    }

    /// Removes everything staged for a file in parts: parts, event and the
    /// folder of named copies.
    pub(super) fn remove_parts(&self, operation: OperationId) -> Result<(), StagingError> {
        let _guard = self.lock();
        let prefix = format!("{operation}.");
        for entry in fs::read_dir(&self.root)? {
            let name = entry?.file_name();
            if let Some(name) = name.to_str()
                && name.strip_prefix(&prefix).is_some_and(is_part_name)
            {
                remove_regular(&self.root.join(name))?;
            }
        }
        remove_named(&sealed_dir(&self.root, operation))?;
        remove_events(&self.root, operation)?;
        remove_named(&super::tdlib::named_dir(&self.root, operation))
    }

    fn inspect_document(&self, path: &Path) -> Result<(u64, Hash256), StagingError> {
        let (mut file, snapshot) = open_regular(path)?;
        if snapshot.len() > self.upload_limit || snapshot.len() > self.budget {
            return Err(StagingError::Budget);
        }
        let sha256 = stream(&mut file, &mut io::sink(), snapshot.len())?;
        check_snapshot(path, &file, &snapshot)?;
        Ok((snapshot.len(), sha256))
    }

    fn inspect(&self, path: &Path) -> Result<StagedFile, StagingError> {
        let document = self.inspect_document(path)?;
        let (size, sha256, stored) = if let Some(key) = &self.key {
            let (file, snapshot) = open_regular(path)?;
            let mut plain = key
                .open_stream(BufReader::new(&file))
                .map_err(|_| StagingError::SourceChanged)?;
            let mut digest = Sha256Stream::new();
            let mut buffer = vec![0; BUFFER_BYTES];
            loop {
                let count = plain
                    .read(&mut buffer)
                    .map_err(|_| StagingError::SourceChanged)?;
                if count == 0 {
                    break;
                }
                digest.update(&buffer[..count]);
                if digest.len() > document.0 {
                    return Err(StagingError::SourceChanged);
                }
            }
            check_snapshot(path, &file, &snapshot)?;
            let (hash, size) = digest.finish();
            (size, hash.into(), Some(document))
        } else {
            (document.0, document.1, None)
        };
        Ok(StagedFile {
            path: path.to_owned(),
            size,
            sha256,
            stored,
        })
    }

    pub fn verify(&self, operation: OperationId, staged: &StagedFile) -> Result<(), StagingError> {
        let expected_path = self.ready_path(operation);
        if staged.path != expected_path
            || self.inspect_document(&expected_path)?
                != staged.stored.unwrap_or((staged.size, staged.sha256))
        {
            return Err(StagingError::SourceChanged);
        }
        Ok(())
    }

    pub(super) fn remove_completed(
        &self,
        operation: OperationId,
        path: &Path,
    ) -> Result<(), StagingError> {
        let _guard = self.lock();
        if self.ready_path(operation) != path {
            return Err(StagingError::InvalidSource);
        }
        if self.sealed_blob.is_some() {
            remove_named(&sealed_dir(&self.root, operation))?;
        } else {
            remove_regular(path)?;
        }
        remove_events(&self.root, operation)?;
        // The same bytes under the original name, used only for the send.
        remove_named(&super::tdlib::named_dir(&self.root, operation))
    }
}

pub(super) fn sealed_dir(root: &Path, operation: OperationId) -> PathBuf {
    root.join(format!("{operation}.sealed"))
}

pub(super) fn sealed_path(
    root: &Path,
    operation: OperationId,
    blob: BlobId,
    index: Option<u16>,
) -> PathBuf {
    let filename = match index {
        Some(index) => format!("{blob}.{index:03}.age"),
        None => format!("{blob}.age"),
    };
    sealed_dir(root, operation).join(filename)
}

fn remove_named(named: &Path) -> Result<(), StagingError> {
    match fs::symlink_metadata(named) {
        Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => Ok(fs::remove_dir_all(named)?),
        Ok(_) => Err(StagingError::InvalidSource),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The staged event of an operation, in clear or sealed (#90).
fn remove_events(root: &Path, operation: OperationId) -> Result<(), StagingError> {
    for encrypted in [false, true] {
        remove_regular(&root.join(super::tdlib::control_name(
            "event",
            &operation.to_string(),
            encrypted,
        )))?;
    }
    Ok(())
}

/// None for what is not there.
fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn remove_regular(path: &Path) -> Result<(), StagingError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !is_link(&metadata) => Ok(fs::remove_file(path)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(StagingError::InvalidSource),
    }
}

/// A symbolic link or, on Windows, a junction: an entry that leads somewhere
/// else. Other Windows reparse points hold their own data and are regular
/// files or folders here, such as the File Explorer folders' placeholders
/// (#52) or OneDrive's files: std reports a link only for a name-surrogate
/// reparse tag.
pub(crate) fn is_link(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// A Windows reparse point that is not a link (see `is_link`).
#[cfg(windows)]
fn is_data_reparse_point(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0 && !is_link(metadata)
}

pub(crate) fn open_regular(path: &Path) -> Result<(File, Metadata), StagingError> {
    open_sharing(path, false)
}

/// Like [`open_regular`], for a file of our own that can be a second name of
/// one of TDLib: on Windows neither name could be deleted while it is open.
pub(crate) fn open_staged(path: &Path) -> Result<(File, Metadata), StagingError> {
    open_sharing(path, true)
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn open_sharing(path: &Path, deletion: bool) -> Result<(File, Metadata), StagingError> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(StagingError::InvalidSource);
    }
    super::reach::touch(path);
    for ancestor in path.ancestors().skip(1).filter(|p| p.has_root()) {
        let metadata = fs::symlink_metadata(ancestor)?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(StagingError::InvalidSource);
        }
    }
    let before = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            StagingError::InvalidSource
        } else {
            error.into()
        }
    })?;
    if !before.is_file() || is_link(&before) {
        return Err(StagingError::InvalidSource);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ, and FILE_SHARE_DELETE if asked.
        options.share_mode(if deletion { 5 } else { 1 });
        // FILE_FLAG_OPEN_REPARSE_POINT: a link swapped in after the check is
        // opened as itself, never followed. Not for a placeholder (cloud
        // file): opened normally so its owner provides the real bytes.
        if !is_data_reparse_point(&before) {
            options.custom_flags(0x0020_0000);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    check_snapshot(path, &file, &before)?;
    Ok((file, before))
}

pub(crate) fn same_snapshot(before: &Metadata, after: &Metadata) -> bool {
    if !after.is_file()
        || is_link(after)
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (
            before.dev(),
            before.ino(),
            before.ctime(),
            before.ctime_nsec(),
        ) == (after.dev(), after.ino(), after.ctime(), after.ctime_nsec())
    }
    #[cfg(not(unix))]
    {
        before.created().ok() == after.created().ok()
    }
}

fn check_snapshot(path: &Path, file: &File, before: &Metadata) -> Result<(), StagingError> {
    let after = fs::symlink_metadata(path).map_err(|_| StagingError::SourceChanged)?;
    if !same_snapshot(before, &after) || !same_snapshot(before, &file.metadata()?) {
        return Err(StagingError::SourceChanged);
    }
    Ok(())
}

pub(crate) fn stream(
    input: &mut impl Read,
    output: &mut impl Write,
    expected: u64,
) -> Result<Hash256, StagingError> {
    stream_until(input, output, expected, &Stop::default())
}

/// Like [`stream`], but ends with an error once `stop` is set.
pub(crate) fn stream_until(
    input: &mut impl Read,
    output: &mut impl Write,
    expected: u64,
    stop: &Stop,
) -> Result<Hash256, StagingError> {
    let mut buffer = vec![0; BUFFER_BYTES];
    let mut digest = Sha256::new();
    let mut size = 0_u64;
    loop {
        if stop.is_set() {
            return Err(StagingError::Io);
        }
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .ok_or(StagingError::SourceChanged)?;
        if size > expected {
            return Err(StagingError::SourceChanged);
        }
        digest.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    if size != expected {
        return Err(StagingError::SourceChanged);
    }
    output.flush()?;
    Ok(Hash256::from_bytes(digest.finalize().into()))
}

pub(crate) fn verify_download(
    path: &Path,
    expected: u64,
    hash: Hash256,
) -> Result<(), StagingError> {
    verify_until(path, expected, hash, &Stop::default()).map(drop)
}

/// Like [`verify_download`], but ends with an error once `stop` is set; also
/// what the file looked like, to tell later that it is still the same.
pub(crate) fn verify_until(
    path: &Path,
    expected: u64,
    hash: Hash256,
    stop: &Stop,
) -> Result<Metadata, StagingError> {
    let (mut file, metadata) = open_regular(path)?;
    if metadata.len() != expected
        || stream_until(&mut file, &mut io::sink(), expected, stop)? != hash
    {
        return Err(StagingError::SourceChanged);
    }
    check_snapshot(path, &file, &metadata)?;
    Ok(metadata)
}

/// Whether the file at `path`, whole at `size` bytes, has the expected
/// SHA-256. One cut short, replaced or changed while it was read says nothing:
/// that is an error.
pub(crate) fn same_content(path: &Path, size: u64, hash: Hash256) -> Result<bool, StagingError> {
    let (mut file, metadata) = open_regular(path)?;
    if metadata.len() != size {
        return Err(StagingError::SourceChanged);
    }
    let found = stream(&mut file, &mut io::sink(), size)?;
    check_snapshot(path, &file, &metadata)?;
    Ok(found == hash)
}

pub(crate) fn read_stable(path: &Path, limit: u64) -> Result<Vec<u8>, StagingError> {
    let (mut file, before) = open_regular(path)?;
    if before.len() > limit {
        return Err(StagingError::Budget);
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != before.len() {
        return Err(StagingError::SourceChanged);
    }
    check_snapshot(path, &file, &before)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
