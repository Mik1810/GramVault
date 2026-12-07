use gramvault_domain::{BlobId, Hash256, OperationId};
use gramvault_protocol::{
    Sha256Stream,
    crypto::{ArchiveKey, SEAL_OVERHEAD},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const BUFFER_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StagingError {
    #[error("source or staging entry is not a regular file")]
    InvalidSource,
    #[error("source changed while preparing the upload")]
    SourceChanged,
    #[error("the file exceeds the available staging or upload budget")]
    Budget,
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

/// One shared stager per writer-owned vault. The lock covers quota checks and
/// file publication, including two simultaneous preparations of the same job.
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
    gate: Arc<Mutex<()>>,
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
        Ok(Self {
            root,
            budget,
            reserve,
            upload_limit: upload_limit.min(i64::MAX as u64),
            part_bytes: 0,
            key: None,
            sealed_blob: None,
            gate: Arc::default(),
        })
    }

    pub fn preflight(&self, source: &Path) -> Result<(), StagingError> {
        let _guard = self.gate.lock().map_err(|_| StagingError::Io)?;
        let (_, metadata) = open_regular(source)?;
        self.check_budget(self.document_bytes(self.staged_at_once(metadata.len())?))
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

    fn check_budget(&self, bytes: u64) -> Result<(), StagingError> {
        let mut used = 0_u64;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.is_file() && !is_link(&metadata) {
                used = used
                    .checked_add(metadata.len())
                    .ok_or(StagingError::Budget)?;
            } else if metadata.is_dir()
                && !is_link(&metadata)
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".sealed"))
            {
                for file in fs::read_dir(entry.path())? {
                    let metadata = fs::symlink_metadata(file?.path())?;
                    if metadata.is_file() && !is_link(&metadata) {
                        used = used
                            .checked_add(metadata.len())
                            .ok_or(StagingError::Budget)?;
                    }
                }
            }
        }
        if bytes > self.upload_limit
            || used
                .checked_add(bytes)
                .is_none_or(|total| total > self.budget)
            || bytes
                .checked_add(self.reserve)
                .ok_or(StagingError::Budget)?
                > fs2::available_space(&self.root)?
        {
            return Err(StagingError::Budget);
        }
        Ok(())
    }

    /// Call only for a durable Preparing job. A published file wins over the
    /// original source on recovery. A leftover partial copy has no receipt.
    pub fn prepare(
        &self,
        operation: OperationId,
        source: &Path,
    ) -> Result<StagedFile, StagingError> {
        let _guard = self.gate.lock().map_err(|_| StagingError::Io)?;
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
        {
            let _guard = self.gate.lock().map_err(|_| StagingError::Io)?;
            self.check_budget(self.document_bytes(self.staged_at_once(size)?))?;
        }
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
        let _guard = self.gate.lock().map_err(|_| StagingError::Io)?;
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
        let _guard = self.gate.lock().map_err(|_| StagingError::Io)?;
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
        let _guard = self.gate.lock().map_err(|_| StagingError::Io)?;
        let prefix = format!("{operation}.p");
        for entry in fs::read_dir(&self.root)? {
            let name = entry?.file_name();
            if let Some(name) = name.to_str()
                && name.starts_with(&prefix)
                && (name.ends_with(".ready") || name.ends_with(".part"))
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
        let _guard = self.gate.lock().map_err(|_| StagingError::Io)?;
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
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(StagingError::InvalidSource);
    }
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
        // FILE_SHARE_READ only.
        options.share_mode(1);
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

fn same_snapshot(before: &Metadata, after: &Metadata) -> bool {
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
    let mut buffer = vec![0; BUFFER_BYTES];
    let mut digest = Sha256::new();
    let mut size = 0_u64;
    loop {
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
    let (mut file, metadata) = open_regular(path)?;
    if metadata.len() != expected || stream(&mut file, &mut io::sink(), expected)? != hash {
        return Err(StagingError::SourceChanged);
    }
    check_snapshot(path, &file, &metadata)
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
