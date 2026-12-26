//! Checkpoint creation and clean restore (#21).
//!
//! Creation streams confirmed records into parts, publishes every part and
//! only then the root. Restore validates a root and all its parts with the
//! protocol assembler before writing anything, populates an empty catalog in
//! one transaction, then replays later events from the history. A candidate
//! that fails validation never replaces an older valid one; without any
//! valid checkpoint the restore starts from the bootstrap.
use super::history::{HistoryScanner, RecoveryError, ReplayReport, ScanProgress};
use crate::{
    committer::SendOutcome,
    rebuild_progress::{RebuildPhase, RebuildReporter},
    remote::{Document, DocumentSource, RemoteBackend, RemoteError},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle, VaultSeed,
    checkpoint::CheckpointRecord,
    history::{MarkerType, Validation},
};
use gramvault_domain::{CheckpointId, VaultId};
use gramvault_protocol::{
    CHECKPOINT_VERSION, NORMALIZATION_VERSION, PROTOCOL_VERSION, PROTOCOL_VERSION_ENCRYPTED,
    Sha256Stream,
    caption::Marker,
    checkpoint::{
        CheckpointAssembler, CheckpointRoot, PartHeader, PartReader, PartRef,
        ValidatedCheckpointRoot,
    },
    crypto::{ArchiveKey, SEAL_OVERHEAD},
    limits::{CheckpointBudget, MAX_CHECKPOINT_PART_BYTES, MAX_CONTROL_DOCUMENT_BYTES},
    scalars::{ChatId, MessageId, RemoteLocator, Timestamp, WireId, WireInt},
};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Debug, Clone)]
pub struct CheckpointOptions {
    /// Part size limit; 16 MiB in production, smaller only in tests.
    pub part_bytes: u64,
    pub budget: CheckpointBudget,
    /// The key of an encrypted archive (#90): root and parts are sealed
    /// with it. Without it such an archive makes no checkpoint.
    pub key: Option<Arc<ArchiveKey>>,
}

impl Default for CheckpointOptions {
    fn default() -> Self {
        Self {
            part_bytes: MAX_CHECKPOINT_PART_BYTES,
            budget: CheckpointBudget::default(),
            key: None,
        }
    }
}

/// Seals a written part into `<part>.age` (#90): its size and SHA-256 are
/// those the root names, the plaintext stays behind.
fn seal_part(
    key: &ArchiveKey,
    (path, _, _): (PathBuf, u64, gramvault_protocol::Hash256),
) -> Result<(PathBuf, u64, gramvault_protocol::Hash256), RecoveryError> {
    let sealed = path.with_extension("age");
    let output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&sealed)
        .map_err(|_| RecoveryError::Io)?;
    let mut writer = key.seal_stream(output).map_err(|_| RecoveryError::Io)?;
    std::io::copy(
        &mut File::open(&path).map_err(|_| RecoveryError::Io)?,
        &mut writer,
    )
    .map_err(|_| RecoveryError::Io)?;
    writer
        .finish()
        .and_then(|file| file.sync_all())
        .map_err(|_| RecoveryError::Io)?;
    let _ = fs::remove_file(&path);
    let bytes = fs::read(&sealed).map_err(|_| RecoveryError::Io)?;
    Ok((
        sealed,
        bytes.len() as u64,
        gramvault_protocol::sha256(&bytes),
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointReport {
    pub checkpoint_id: CheckpointId,
    pub root: RemoteLocator,
    pub seq: u64,
    pub parts: usize,
    pub bytes: u64,
}

struct PartFile {
    path: PathBuf,
    writer: BufWriter<File>,
    hasher: Sha256Stream,
}

impl PartFile {
    fn new(path: PathBuf, header: &PartHeader) -> Result<Self, RecoveryError> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| RecoveryError::Io)?;
        let mut part = Self {
            path,
            writer: BufWriter::new(file),
            hasher: Sha256Stream::new(),
        };
        part.push(&header.encode_line())?;
        Ok(part)
    }

    fn push(&mut self, line: &[u8]) -> Result<(), RecoveryError> {
        self.writer.write_all(line).map_err(|_| RecoveryError::Io)?;
        self.hasher.update(line);
        Ok(())
    }

    fn len(&self) -> u64 {
        self.hasher.len()
    }

    fn close(mut self) -> Result<(PathBuf, u64, gramvault_protocol::Hash256), RecoveryError> {
        self.writer.flush().map_err(|_| RecoveryError::Io)?;
        self.writer
            .get_ref()
            .sync_all()
            .map_err(|_| RecoveryError::Io)?;
        let (hash, len) = self.hasher.finish();
        Ok((self.path, len, hash))
    }
}

/// How often a pending or uncertain send is looked for in the history: a
/// number of looks, more for a larger document so that a slow uplink can
/// finish it (16 MiB gets about six minutes, some 45 KB/s).
const CONFIRM_LOOKS: u32 = 60;
const BYTES_PER_EXTRA_LOOK: u64 = 128 * 1024;
const CONFIRM_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// Pages of 50 messages read back by one look: other sends may land meanwhile.
const CONFIRM_PAGES: usize = 10;
const DEEP_LOOK_EVERY: u32 = 5;
/// A send that did not leave (network) is tried again this many times.
const SEND_RETRIES: u32 = 3;

fn now() -> Result<Timestamp, RecoveryError> {
    Timestamp::from_system_time(SystemTime::now()).ok_or(RecoveryError::Io)
}

/// Creates a checkpoint of the confirmed state on command.
pub async fn create_checkpoint(
    catalog: &CatalogHandle,
    vault: VaultId,
    backend: &impl RemoteBackend,
    work: &Path,
    options: &CheckpointOptions,
) -> Result<CheckpointReport, RecoveryError> {
    let mut job = CheckpointJob::prepare(catalog, vault, work, options).await?;
    loop {
        match job.step(catalog, backend).await? {
            CheckpointStep::Sent => {}
            CheckpointStep::Waiting => tokio::time::sleep(CONFIRM_INTERVAL).await,
            CheckpointStep::Done(report) => return Ok(report),
        }
    }
}

/// What one [`CheckpointJob::step`] left to do.
#[derive(Debug)]
pub enum CheckpointStep {
    /// A document was sent or confirmed: the next step can follow at once.
    Sent,
    /// The document sent is not confirmed yet: look again later.
    Waiting,
    Done(CheckpointReport),
}

/// A send not confirmed yet.
struct InFlight {
    caption: String,
    size: u64,
    looks: u32,
}

/// The directory of one checkpoint, removed with it.
struct WorkDir(PathBuf);

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A checkpoint being published, one send or one look at a time, so that its
/// owner can serve other requests in between. It describes the state read by
/// [`CheckpointJob::prepare`]: changes confirmed later are replayed on top of
/// it by a restore, as for any older checkpoint.
pub struct CheckpointJob {
    vault: VaultId,
    _dir: WorkDir,
    entry: CheckpointRecord,
    chat: ChatId,
    key: Option<Arc<ArchiveKey>>,
    /// The root without its parts, which are added as they are confirmed.
    root: CheckpointRoot,
    unsent: std::collections::VecDeque<(PathBuf, u64, gramvault_protocol::Hash256)>,
    in_flight: Option<InFlight>,
    /// The document in flight is the root.
    root_sent: bool,
    /// Encoded once: sealing again would give other bytes for the same file.
    root_bytes: Option<Vec<u8>>,
    refused: u32,
    total: u64,
}

impl CheckpointJob {
    /// Reads the confirmed state into parts on disk; sends nothing.
    pub async fn prepare(
        catalog: &CatalogHandle,
        vault: VaultId,
        work: &Path,
        options: &CheckpointOptions,
    ) -> Result<Self, RecoveryError> {
        if !work.is_absolute()
            || options.part_bytes == 0
            || options.part_bytes > MAX_CHECKPOINT_PART_BYTES
        {
            return Err(RecoveryError::Io);
        }
        let dir = WorkDir(work.join(format!("checkpoint-{}", uuid::Uuid::new_v4())));
        fs::create_dir_all(&dir.0).map_err(|_| RecoveryError::Io)?;
        // An encrypted archive (#90) seals root and parts, under GV2 captions.
        let record = catalog.vault(vault).await?;
        let key = match (record.recipient_sha256, options.key.as_ref()) {
            (None, _) => None,
            (Some(expected), Some(key)) if key.recipient_sha256() == expected.into() => {
                Some(Arc::clone(key))
            }
            (Some(_), Some(_)) => return Err(CatalogError::WrongKey.into()),
            (Some(_), None) => return Err(CatalogError::Locked.into()),
        };
        let records = dir.0.join("records.jsonl");
        let snapshot = catalog.checkpoint_records(vault, records.clone()).await?;
        let chat = ChatId::new(snapshot.chat_id).ok_or(CatalogError::Corrupt)?;
        let checkpoint_id = CheckpointId::new_random();
        let created_at = now()?;
        let entry = CheckpointRecord {
            checkpoint_id,
            seq: snapshot.seq,
            head_hash: snapshot.head_hash,
            root: None,
            state: "preparing".into(),
            created_at: created_at.clone(),
        };
        catalog.record_checkpoint(vault, entry.clone()).await?;
        let wire_vault: WireId = vault.into();
        let wire_checkpoint: WireId = checkpoint_id.as_uuid().into_wire()?;
        let header = |part: u64| -> Result<PartHeader, RecoveryError> {
            Ok(PartHeader {
                checkpoint_version: CHECKPOINT_VERSION,
                vault_id: wire_vault,
                checkpoint_id: wire_checkpoint,
                part: WireInt::new(part).ok_or(RecoveryError::Io)?,
            })
        };
        // Split records into parts no larger than the limit, header first.
        let mut closed = Vec::new();
        let mut current = PartFile::new(dir.0.join("part-0.jsonl"), &header(0)?)?;
        let mut has_records = false;
        let lines = BufReader::new(File::open(&records).map_err(|_| RecoveryError::Io)?);
        for line in lines.split(b'\n') {
            let mut line = line.map_err(|_| RecoveryError::Io)?;
            line.push(b'\n');
            if has_records && current.len() + line.len() as u64 > options.part_bytes {
                closed.push(current.close()?);
                let index = closed.len() as u64;
                current =
                    PartFile::new(dir.0.join(format!("part-{index}.jsonl")), &header(index)?)?;
            }
            current.push(&line)?;
            has_records = true;
        }
        closed.push(current.close()?);
        let _ = fs::remove_file(&records);
        if let Some(key) = &key {
            closed = closed
                .into_iter()
                .map(|part| seal_part(key, part))
                .collect::<Result<_, _>>()?;
        }
        let root = CheckpointRoot {
            protocol_version: if record.is_encrypted() {
                PROTOCOL_VERSION_ENCRYPTED
            } else {
                PROTOCOL_VERSION
            },
            checkpoint_version: CHECKPOINT_VERSION,
            normalization_version: NORMALIZATION_VERSION,
            vault_id: wire_vault,
            root_node_id: snapshot.root_id.into(),
            writer_id: snapshot.writer_id.into(),
            checkpoint_id: wire_checkpoint,
            created_at,
            seq: WireInt::new(snapshot.seq).ok_or(RecoveryError::Io)?,
            head_hash: snapshot.head_hash.into(),
            genesis_hash: snapshot.genesis_hash.into(),
            counts: snapshot.counts,
            parts: Vec::new(),
        };
        let mut job = Self {
            vault,
            _dir: dir,
            entry,
            chat,
            key,
            root,
            unsent: closed.into(),
            in_flight: None,
            root_sent: false,
            root_bytes: None,
            refused: 0,
            total: 0,
        };
        job.entry.state = "sending".into();
        catalog.record_checkpoint(vault, job.entry.clone()).await?;
        Ok(job)
    }

    /// Sends the next document, or looks once for the one sent. After an error
    /// the checkpoint is recorded as failed and the job is over.
    pub async fn step(
        &mut self,
        catalog: &CatalogHandle,
        backend: &impl RemoteBackend,
    ) -> Result<CheckpointStep, RecoveryError> {
        match self.advance(catalog, backend).await {
            Err(error) => {
                self.abandon(catalog).await;
                Err(error)
            }
            step => step,
        }
    }

    /// Records that this checkpoint will not be completed.
    pub async fn abandon(&mut self, catalog: &CatalogHandle) {
        self.entry.state = "failed".into();
        let _ = catalog
            .record_checkpoint(self.vault, self.entry.clone())
            .await;
    }

    async fn advance(
        &mut self,
        catalog: &CatalogHandle,
        backend: &impl RemoteBackend,
    ) -> Result<CheckpointStep, RecoveryError> {
        if self.in_flight.is_some() {
            return self.look(catalog, backend).await;
        }
        let encrypted = self.key.is_some();
        let (caption, size, source) = if let Some((path, size, _)) = self.unsent.front() {
            let caption = Marker::CheckpointPart {
                vault_id: self.root.vault_id,
                checkpoint_id: self.root.checkpoint_id,
                part: WireInt::new(self.root.parts.len() as u64).ok_or(RecoveryError::Io)?,
            }
            .caption(encrypted);
            (caption, *size, DocumentSource::StagedFile(path.clone()))
        } else {
            let bytes = match &self.root_bytes {
                Some(bytes) => bytes.clone(),
                None => {
                    let root = self.root.clone();
                    let root = match &self.key {
                        Some(key) => root.seal(key),
                        None => root.encode(),
                    }
                    .map_err(|_| CatalogError::Corrupt)?;
                    self.root_bytes = Some(root.bytes.clone());
                    root.bytes
                }
            };
            let caption = Marker::Checkpoint {
                vault_id: self.root.vault_id,
                checkpoint_id: self.root.checkpoint_id,
            }
            .caption(encrypted);
            self.root_sent = true;
            (caption, bytes.len() as u64, DocumentSource::Control(bytes))
        };
        let outcome = backend
            .send_document(Document {
                chat: self.chat,
                caption: caption.clone(),
                source,
                name: None,
                whole: None,
            })
            .await;
        self.in_flight = Some(InFlight {
            caption,
            size,
            looks: 0,
        });
        match outcome {
            SendOutcome::Confirmed(remote) if remote.chat_id == self.chat => {
                self.confirmed(catalog, remote).await
            }
            // A first look at once: a small document may be there already.
            SendOutcome::Pending { .. } | SendOutcome::Ambiguous => {
                self.look(catalog, backend).await
            }
            // Known not sent: sending it again cannot make a second one.
            SendOutcome::KnownFailure { .. } if self.refused < SEND_RETRIES => {
                self.refused += 1;
                self.in_flight = None;
                Ok(CheckpointStep::Waiting)
            }
            _ => Err(RecoveryError::Unavailable),
        }
    }

    /// Looks for the document in flight among the newest messages, further
    /// back every few looks. A history not read now (connection, authority)
    /// is only a look lost: the parts already sent are not thrown away.
    async fn look(
        &mut self,
        catalog: &CatalogHandle,
        backend: &impl RemoteBackend,
    ) -> Result<CheckpointStep, RecoveryError> {
        let Some(sent) = &mut self.in_flight else {
            return Ok(CheckpointStep::Sent);
        };
        let pages = if sent.looks % DEEP_LOOK_EVERY == DEEP_LOOK_EVERY - 1 {
            CONFIRM_PAGES
        } else {
            1
        };
        let mut from = None;
        for _ in 0..pages {
            let page = match backend.history_page(self.chat, from, 50).await {
                Ok(page) => page,
                Err(RemoteError::Denied | RemoteError::Unavailable) => break,
                Err(error) => return Err(error.into()),
            };
            if let Some(message) = page
                .iter()
                .find(|message| message.caption == sent.caption && message.size == sent.size)
            {
                let remote = message.locator;
                return self.confirmed(catalog, remote).await;
            }
            // TDLib may give the cursor's own message again: stop when a
            // page goes no further back.
            let oldest = page.last().map(|message| message.locator.message_id);
            if oldest.is_none()
                || from.is_some_and(|f: MessageId| oldest.is_some_and(|o| o.get() >= f.get()))
            {
                break;
            }
            from = oldest;
        }
        sent.looks += 1;
        let extra = u32::try_from(sent.size / BYTES_PER_EXTRA_LOOK).unwrap_or(u32::MAX);
        if sent.looks >= CONFIRM_LOOKS.saturating_add(extra) {
            return Err(RecoveryError::Unavailable);
        }
        Ok(CheckpointStep::Waiting)
    }

    /// The document in flight is on the channel: a part joins the root, the
    /// root completes the checkpoint.
    async fn confirmed(
        &mut self,
        catalog: &CatalogHandle,
        remote: RemoteLocator,
    ) -> Result<CheckpointStep, RecoveryError> {
        self.in_flight = None;
        if !self.root_sent {
            let (_, size, sha256) = self.unsent.pop_front().ok_or(RecoveryError::Io)?;
            self.total += size;
            self.root.parts.push(PartRef {
                index: WireInt::new(self.root.parts.len() as u64).ok_or(RecoveryError::Io)?,
                size: WireInt::new(size).ok_or(RecoveryError::Io)?,
                sha256,
                remote,
            });
            return Ok(CheckpointStep::Sent);
        }
        self.entry.state = "complete".into();
        self.entry.root = Some(remote.message_id);
        catalog
            .record_checkpoint(self.vault, self.entry.clone())
            .await?;
        Ok(CheckpointStep::Done(CheckpointReport {
            checkpoint_id: self.entry.checkpoint_id,
            root: remote,
            seq: self.entry.seq,
            parts: self.root.parts.len(),
            bytes: self.total,
        }))
    }
}

trait IntoWire {
    fn into_wire(self) -> Result<WireId, RecoveryError>;
}

impl IntoWire for uuid::Uuid {
    fn into_wire(self) -> Result<WireId, RecoveryError> {
        WireId::from_uuid(self).ok_or(RecoveryError::Io)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreSource {
    Checkpoint {
        root: RemoteLocator,
        seq: u64,
    },
    /// No valid checkpoint: replay from the bootstrap.
    Bootstrap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub source: RestoreSource,
    /// Candidates refused, with a stable reason; never used partially.
    pub rejected: Vec<(RemoteLocator, &'static str)>,
    pub scan: ScanProgress,
    pub replay: ReplayReport,
    /// Head of the restored metadata (coherent, verified chain).
    pub head_seq: u64,
    /// Events observed beyond the head that could not be applied (gap).
    pub unresolved_events: u64,
    /// Metadata only: remote documents are re-checked lazily, and contents
    /// are verified when read. Writing stays disabled until the operator
    /// confirms the previous writer is stopped.
    pub writable: bool,
}

/// Restores into `target`, a freshly created catalog with no vault. `seed`
/// is the identity verified from the bootstrap; `candidates` are checkpoint
/// roots, newest first (from observations or a saved reference). An
/// encrypted archive (#90) needs `key`, checked against the seed and given
/// to the catalog to open its sealed checkpoint and events.
pub async fn restore(
    target: &CatalogHandle,
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    candidates: &[RemoteLocator],
    work: &Path,
    budget: &CheckpointBudget,
    key: Option<Arc<ArchiveKey>>,
) -> Result<RestoreReport, RecoveryError> {
    restore_with_progress(
        target,
        seed,
        backend,
        candidates,
        work,
        budget,
        key,
        &RebuildReporter::default(),
    )
    .await
}

/// `restore`, reporting its phases (UI-03): checkpoint bytes, history read,
/// changes downloaded.
#[allow(clippy::too_many_arguments)]
pub async fn restore_with_progress(
    target: &CatalogHandle,
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    candidates: &[RemoteLocator],
    work: &Path,
    budget: &CheckpointBudget,
    key: Option<Arc<ArchiveKey>>,
    progress: &RebuildReporter,
) -> Result<RestoreReport, RecoveryError> {
    if !work.is_absolute() {
        return Err(RecoveryError::Io);
    }
    let key = match (seed.recipient_sha256, key) {
        (None, _) => None,
        (Some(expected), Some(key))
            if gramvault_domain::Hash256::from(key.recipient_sha256()) == expected =>
        {
            Some(key)
        }
        (Some(_), Some(_)) => return Err(CatalogError::WrongKey.into()),
        (Some(_), None) => return Err(CatalogError::Locked.into()),
    };
    fs::create_dir_all(work).map_err(|_| RecoveryError::Io)?;
    let chat = ChatId::new(seed.chat_id).ok_or(CatalogError::InvalidOptions)?;
    let mut rejected = Vec::new();
    let mut source = RestoreSource::Bootstrap;
    for candidate in candidates {
        let dir = work.join(format!("restore-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).map_err(|_| RecoveryError::Io)?;
        let attempt = try_checkpoint(
            target,
            seed,
            backend,
            *candidate,
            &dir,
            budget,
            key.as_deref(),
            progress,
        )
        .await;
        let _ = fs::remove_dir_all(&dir);
        match attempt {
            Ok(seq) => {
                source = RestoreSource::Checkpoint {
                    root: *candidate,
                    seq,
                };
                break;
            }
            Err(Rejected::Denied) => return Err(RecoveryError::Denied),
            Err(Rejected::Reason(reason)) => rejected.push((*candidate, reason)),
        }
    }
    if source == RestoreSource::Bootstrap {
        target.create_local_vault(seed.clone()).await?;
    }
    // Later events are sealed too: the catalog opens them with the key.
    if let Some(key) = key {
        target.unlock(seed.vault_id, key).await?;
    }
    let scanner =
        HistoryScanner::new(target.clone(), seed.vault_id, chat).with_progress(progress.clone());
    let mut scan = scanner.scan(backend, u64::MAX).await?;
    if let ScanProgress::NoProgress { .. } = scan {
        // Reported as is: the replay below uses what was observed.
    } else {
        scan = match scan {
            ScanProgress::Partial { .. } => scanner.scan(backend, u64::MAX).await?,
            other => other,
        };
    }
    let replay = scanner.replay(backend, &work.join("events")).await?;
    // STORAGE-03: a checkpoint made on the branch that lost a fork shows up
    // here, when the earlier sibling of one of its events arrives. The
    // caller restores again in a new catalog, without it.
    if let RestoreSource::Checkpoint { root, .. } = source
        && target.fork_lost(seed.vault_id).await?
    {
        return Err(RecoveryError::LosingCheckpoint(root));
    }
    let record = target.vault(seed.vault_id).await?;
    let mut unresolved = 0;
    let mut after = 0;
    loop {
        let batch = target
            .observations(
                seed.vault_id,
                MarkerType::Event,
                Some(Validation::Unvalidated),
                after,
                1000,
            )
            .await?;
        let Some(last) = batch.last() else {
            break;
        };
        after = last.locator.message_id.get();
        unresolved += batch.len() as u64;
    }
    unresolved += replay.waiting;
    Ok(RestoreReport {
        source,
        rejected,
        scan,
        replay,
        head_seq: record.head_seq,
        unresolved_events: unresolved,
        writable: false,
    })
}

enum Rejected {
    Denied,
    Reason(&'static str),
}

fn download(path: &Path) -> impl Fn(std::io::Error) -> Rejected + '_ {
    move |_| {
        let _ = fs::remove_file(path);
        Rejected::Reason("io")
    }
}

async fn fetch(
    backend: &impl RemoteBackend,
    locator: RemoteLocator,
    path: &Path,
    limit: u64,
) -> Result<(), Rejected> {
    match backend
        .download_document(locator, path.to_owned(), limit)
        .await
    {
        Ok(()) => Ok(()),
        Err(crate::remote::RemoteError::Denied) => Err(Rejected::Denied),
        Err(crate::remote::RemoteError::Missing) => Err(Rejected::Reason("missing_document")),
        Err(crate::remote::RemoteError::Budget) => Err(Rejected::Reason("over_budget")),
        Err(crate::remote::RemoteError::Unavailable | crate::remote::RemoteError::InProgress) => {
            Err(Rejected::Reason("unavailable"))
        }
    }
}

/// Copies the records of one part to `out`, each observed by the assembler,
/// then closes the part against its root reference.
fn read_part<R: BufRead>(
    assembler: &mut CheckpointAssembler,
    mut reader: PartReader<R>,
    out: &mut impl Write,
) -> Result<(), Rejected> {
    while let Some(record) = reader
        .next_record()
        .map_err(|_| Rejected::Reason("invalid_part"))?
    {
        assembler
            .observe(&record)
            .map_err(|_| Rejected::Reason("invalid_records"))?;
        out.write_all(&record.encode_line())
            .map_err(|_| Rejected::Reason("io"))?;
    }
    assembler
        .end_part(reader)
        .map_err(|_| Rejected::Reason("part_hash_mismatch"))
}

/// Downloads a checkpoint root to `path` and validates it against the
/// vault: format, identity and chat of every part. With `key` (#90) the
/// root is sealed and opened here.
async fn read_root(
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    locator: RemoteLocator,
    path: &Path,
    key: Option<&ArchiveKey>,
) -> Result<ValidatedCheckpointRoot, Rejected> {
    if locator.chat_id.get() != seed.chat_id {
        return Err(Rejected::Reason("foreign_chat"));
    }
    let overhead = if key.is_some() { SEAL_OVERHEAD } else { 0 };
    fetch(
        backend,
        locator,
        path,
        MAX_CONTROL_DOCUMENT_BYTES + overhead,
    )
    .await?;
    let bytes = fs::read(path).map_err(download(path))?;
    let _ = fs::remove_file(path);
    let root = match key {
        Some(key) => ValidatedCheckpointRoot::open(&bytes, key),
        None => ValidatedCheckpointRoot::parse(&bytes),
    }
    .map_err(|_| Rejected::Reason("invalid_root"))?;
    let r = &root.root;
    let identity = r.vault_id == seed.vault_id.into()
        && r.root_node_id == seed.root_id.into()
        && r.writer_id == seed.writer_id.into()
        && gramvault_domain::Hash256::from(r.genesis_hash) == seed.genesis_hash;
    if !identity {
        return Err(Rejected::Reason("identity_mismatch"));
    }
    if r.parts
        .iter()
        .any(|p| p.remote.chat_id.get() != seed.chat_id)
    {
        return Err(Rejected::Reason("foreign_chat"));
    }
    Ok(root)
}

/// Whether a root is the one of the checkpoint recorded locally.
fn same_checkpoint(root: &ValidatedCheckpointRoot, record: &CheckpointRecord) -> bool {
    root.root.checkpoint_id.as_uuid().as_bytes() == record.checkpoint_id.as_bytes()
}

/// Complete checkpoints the cleanup keeps on the channel (#65): the newest
/// and one in reserve, so a broken newest one still falls back to a
/// checkpoint and not to the whole history.
pub const KEEP_CHECKPOINTS: usize = 2;

/// What [`prune_checkpoints`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PruneReport {
    /// Heads of the checkpoints kept, newest first.
    pub kept: Vec<u64>,
    /// Heads of the checkpoints deleted from the channel and forgotten.
    pub pruned: Vec<u64>,
    /// Documents deleted (roots and parts).
    pub documents: u64,
    /// Bytes of the parts deleted, as their roots give them.
    pub bytes: u64,
    /// Heads of superseded checkpoints left alone: root not valid for this
    /// vault, or a document that was not the one expected.
    pub left: Vec<u64>,
    /// Why nothing was deleted, when a checkpoint to keep is not whole on
    /// the channel.
    pub blocked: Option<&'static str>,
}

/// Deletes superseded checkpoints from the channel (#65). The
/// [`KEEP_CHECKPOINTS`] newest complete ones are checked first: root valid
/// and every part present with its size. If one is not, nothing is
/// deleted. Each older checkpoint loses its parts first and its root last,
/// so an interrupted cleanup leaves the root and can be repeated; a
/// document is deleted only when its marker is the expected one. A
/// checkpoint whose root is already gone is only forgotten. Transient
/// errors stop the cleanup and leave the rest for the next one.
pub async fn prune_checkpoints(
    catalog: &CatalogHandle,
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    dir: &Path,
    key: Option<&ArchiveKey>,
) -> Result<PruneReport, RecoveryError> {
    fs::create_dir_all(dir).map_err(|_| RecoveryError::Io)?;
    let chat = ChatId::new(seed.chat_id).ok_or(RecoveryError::Io)?;
    let mut complete: Vec<CheckpointRecord> = catalog
        .checkpoints(seed.vault_id)
        .await?
        .into_iter()
        .filter(|c| c.state == "complete" && c.root.is_some())
        .collect();
    complete.sort_by(|a, b| (b.seq, b.created_at.as_str()).cmp(&(a.seq, a.created_at.as_str())));
    let mut report = PruneReport::default();
    let older = complete.split_off(complete.len().min(KEEP_CHECKPOINTS));
    let path = dir.join("prune-root.json");
    let locate = |record: &CheckpointRecord| RemoteLocator {
        chat_id: chat,
        message_id: record.root.expect("filtered"),
    };
    for record in &complete {
        report.kept.push(record.seq);
        let root = match read_root(seed, backend, locate(record), &path, key).await {
            Ok(root) => root,
            Err(Rejected::Denied) => return Err(RecoveryError::Denied),
            Err(Rejected::Reason("unavailable")) => return Err(RecoveryError::Unavailable),
            Err(Rejected::Reason(reason)) => {
                report.blocked = Some(reason);
                return Ok(report);
            }
        };
        if !same_checkpoint(&root, record) {
            report.blocked = Some("identity_mismatch");
            return Ok(report);
        }
        for part in &root.root.parts {
            match backend.fetch_message(part.remote).await {
                Ok(message) if message.size == part.size.get() => {}
                Ok(_) => {
                    report.blocked = Some("part_size_mismatch");
                    return Ok(report);
                }
                Err(crate::remote::RemoteError::Missing) => {
                    report.blocked = Some("missing_document");
                    return Ok(report);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
    for record in &older {
        let root = match read_root(seed, backend, locate(record), &path, key).await {
            Ok(root) if same_checkpoint(&root, record) => root,
            Ok(_) => {
                report.left.push(record.seq);
                continue;
            }
            Err(Rejected::Denied) => return Err(RecoveryError::Denied),
            Err(Rejected::Reason("unavailable")) => return Err(RecoveryError::Unavailable),
            // Already deleted: its parts cannot be found any more.
            Err(Rejected::Reason("missing_document")) => {
                catalog
                    .forget_checkpoint(seed.vault_id, record.checkpoint_id)
                    .await?;
                report.pruned.push(record.seq);
                continue;
            }
            Err(Rejected::Reason(_)) => {
                report.left.push(record.seq);
                continue;
            }
        };
        let id = root.root.checkpoint_id;
        let mut whole = true;
        for part in &root.root.parts {
            let deleted = backend
                .delete_checkpoint_document(part.remote, id, Some(part.index.get()))
                .await?;
            if deleted {
                report.documents += 1;
                report.bytes += part.size.get();
            } else if backend.fetch_message(part.remote).await.is_ok() {
                // Still there but not the expected part: leave it all.
                whole = false;
            }
        }
        if !whole {
            report.left.push(record.seq);
            continue;
        }
        if backend
            .delete_checkpoint_document(locate(record), id, None)
            .await?
        {
            report.documents += 1;
        }
        catalog
            .forget_checkpoint(seed.vault_id, record.checkpoint_id)
            .await?;
        report.pruned.push(record.seq);
    }
    Ok(report)
}

/// Validates one candidate completely, then restores its records. With
/// `key` (#90) root and parts are sealed: each part's size and SHA-256 are
/// checked on the sealed bytes, then it is opened.
#[allow(clippy::too_many_arguments)]
async fn try_checkpoint(
    target: &CatalogHandle,
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    locator: RemoteLocator,
    dir: &Path,
    budget: &CheckpointBudget,
    key: Option<&ArchiveKey>,
    progress: &RebuildReporter,
) -> Result<u64, Rejected> {
    let overhead = if key.is_some() { SEAL_OVERHEAD } else { 0 };
    let root = read_root(seed, backend, locator, &dir.join("root.json"), key).await?;
    let r = &root.root;
    let mut assembler =
        CheckpointAssembler::new(&root, budget).map_err(|_| Rejected::Reason("over_budget"))?;
    let records = dir.join("records.jsonl");
    let mut out = BufWriter::new(
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&records)
            .map_err(|_| Rejected::Reason("io"))?,
    );
    // Bytes of the parts as the root names them; the bytes of the part being
    // downloaded come from the transfer progress.
    let total: u64 = r.parts.iter().map(|part| part.size.get()).sum();
    let mut fetched = 0;
    progress.report(RebuildPhase::Checkpoint, fetched, total);
    for part in &r.parts {
        let part_path = dir.join(format!("part-{}.jsonl", part.index.get()));
        fetch(
            backend,
            part.remote,
            &part_path,
            MAX_CHECKPOINT_PART_BYTES + overhead,
        )
        .await?;
        match key {
            Some(key) => {
                let sealed = fs::read(&part_path).map_err(|_| Rejected::Reason("io"))?;
                let reader = assembler
                    .begin_sealed_part(&sealed, key)
                    .map_err(|_| Rejected::Reason("invalid_part"))?;
                read_part(&mut assembler, reader, &mut out)?;
            }
            None => {
                let file = File::open(&part_path).map_err(|_| Rejected::Reason("io"))?;
                let reader = assembler
                    .begin_part(BufReader::new(file))
                    .map_err(|_| Rejected::Reason("invalid_part"))?;
                read_part(&mut assembler, reader, &mut out)?;
            }
        }
        let _ = fs::remove_file(&part_path);
        fetched += part.size.get();
        progress.report(RebuildPhase::Checkpoint, fetched, total);
    }
    assembler
        .finish()
        .map_err(|_| Rejected::Reason("incomplete_checkpoint"))?;
    out.flush().map_err(|_| Rejected::Reason("io"))?;
    drop(out);
    // Only now, with every part verified, is anything written.
    target
        .restore_checkpoint(seed.clone(), r.seq.get(), r.head_hash.into(), records)
        .await
        .map_err(|_| Rejected::Reason("invalid_tree"))?;
    // The catalog starts from this checkpoint: it records it, so a later
    // rebuild can start from it again and the history check finds where the
    // events begin. A checkpoint of a branch set aside goes with the catalog
    // the caller throws away.
    target
        .record_checkpoint(
            seed.vault_id,
            gramvault_catalog::checkpoint::CheckpointRecord {
                checkpoint_id: gramvault_domain::CheckpointId::from_uuid(
                    *r.checkpoint_id.as_uuid(),
                )
                .map_err(|_| Rejected::Reason("invalid_root"))?,
                seq: r.seq.get(),
                head_hash: r.head_hash.into(),
                root: Some(locator.message_id),
                state: "complete".to_owned(),
                created_at: r.created_at.clone(),
            },
        )
        .await
        .map_err(|_| Rejected::Reason("io"))?;
    Ok(r.seq.get())
}
