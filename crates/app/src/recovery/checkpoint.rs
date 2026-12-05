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
    remote::{Document, DocumentSource, RemoteBackend},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle, VaultSeed,
    checkpoint::CheckpointRecord,
    history::{MarkerType, Validation},
};
use gramvault_domain::{CheckpointId, VaultId};
use gramvault_protocol::{
    CHECKPOINT_VERSION, NORMALIZATION_VERSION, PROTOCOL_VERSION, Sha256Stream,
    caption::Marker,
    checkpoint::{
        CheckpointAssembler, CheckpointRoot, PartHeader, PartRef, ValidatedCheckpointRoot,
    },
    limits::{CheckpointBudget, MAX_CHECKPOINT_PART_BYTES, MAX_CONTROL_DOCUMENT_BYTES},
    scalars::{ChatId, RemoteLocator, Timestamp, WireId, WireInt},
};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Debug, Clone)]
pub struct CheckpointOptions {
    /// Part size limit; 16 MiB in production, smaller only in tests.
    pub part_bytes: u64,
    pub budget: CheckpointBudget,
}

impl Default for CheckpointOptions {
    fn default() -> Self {
        Self {
            part_bytes: MAX_CHECKPOINT_PART_BYTES,
            budget: CheckpointBudget::default(),
        }
    }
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

/// How long a pending or uncertain send is looked for in the history.
const CONFIRM_ATTEMPTS: u32 = 60;
const CONFIRM_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// A real client usually answers a send as pending and confirms it later:
/// look for the confirmed document (same caption and size) among the newest
/// messages. The restore verifies every part hash, so caption and size are
/// enough to reference it here. A send never found leaves an orphan
/// document; the checkpoint is not published and can be created again.
async fn confirmed(
    backend: &impl RemoteBackend,
    outcome: SendOutcome,
    chat: ChatId,
    caption: &str,
    size: u64,
) -> Result<RemoteLocator, RecoveryError> {
    match outcome {
        SendOutcome::Confirmed(locator) if locator.chat_id == chat => Ok(locator),
        SendOutcome::Pending { .. } | SendOutcome::Ambiguous => {
            for attempt in 0..CONFIRM_ATTEMPTS {
                if attempt > 0 {
                    tokio::time::sleep(CONFIRM_INTERVAL).await;
                }
                let page = backend.history_page(chat, None, 50).await?;
                if let Some(message) = page
                    .iter()
                    .find(|message| message.caption == caption && message.size == size)
                {
                    return Ok(message.locator);
                }
            }
            Err(RecoveryError::Unavailable)
        }
        _ => Err(RecoveryError::Unavailable),
    }
}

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
    if !work.is_absolute()
        || options.part_bytes == 0
        || options.part_bytes > MAX_CHECKPOINT_PART_BYTES
    {
        return Err(RecoveryError::Io);
    }
    let dir = work.join(format!("checkpoint-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).map_err(|_| RecoveryError::Io)?;
    let result = create_in(catalog, vault, backend, &dir, options).await;
    let _ = fs::remove_dir_all(&dir);
    result
}

async fn create_in(
    catalog: &CatalogHandle,
    vault: VaultId,
    backend: &impl RemoteBackend,
    dir: &Path,
    options: &CheckpointOptions,
) -> Result<CheckpointReport, RecoveryError> {
    let records = dir.join("records.jsonl");
    let snapshot = catalog.checkpoint_records(vault, records.clone()).await?;
    let chat = ChatId::new(snapshot.chat_id).ok_or(CatalogError::Corrupt)?;
    let checkpoint_id = CheckpointId::new_random();
    let created_at = now()?;
    let mut entry = CheckpointRecord {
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
    let mut current = PartFile::new(dir.join("part-0.jsonl"), &header(0)?)?;
    let mut has_records = false;
    for line in BufReader::new(File::open(&records).map_err(|_| RecoveryError::Io)?).split(b'\n') {
        let mut line = line.map_err(|_| RecoveryError::Io)?;
        line.push(b'\n');
        if has_records && current.len() + line.len() as u64 > options.part_bytes {
            closed.push(current.close()?);
            let index = closed.len() as u64;
            current = PartFile::new(dir.join(format!("part-{index}.jsonl")), &header(index)?)?;
        }
        current.push(&line)?;
        has_records = true;
    }
    closed.push(current.close()?);
    entry.state = "sending".into();
    catalog.record_checkpoint(vault, entry.clone()).await?;
    let mut parts = Vec::new();
    let mut total = 0;
    for (index, (path, size, sha256)) in closed.into_iter().enumerate() {
        let caption = Marker::CheckpointPart {
            vault_id: wire_vault,
            checkpoint_id: wire_checkpoint,
            part: WireInt::new(index as u64).ok_or(RecoveryError::Io)?,
        }
        .to_string();
        let outcome = backend
            .send_document(Document {
                chat,
                caption: caption.clone(),
                source: DocumentSource::StagedFile(path),
                name: None,
            })
            .await;
        let remote = match confirmed(backend, outcome, chat, &caption, size).await {
            Ok(remote) => remote,
            Err(error) => {
                entry.state = "failed".into();
                catalog.record_checkpoint(vault, entry).await?;
                return Err(error);
            }
        };
        total += size;
        parts.push(PartRef {
            index: WireInt::new(index as u64).ok_or(RecoveryError::Io)?,
            size: WireInt::new(size).ok_or(RecoveryError::Io)?,
            sha256,
            remote,
        });
    }
    let root = CheckpointRoot {
        protocol_version: PROTOCOL_VERSION,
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
        parts,
    }
    .encode()
    .map_err(|_| CatalogError::Corrupt)?;
    let caption = Marker::Checkpoint {
        vault_id: wire_vault,
        checkpoint_id: wire_checkpoint,
    }
    .to_string();
    let outcome = backend
        .send_document(Document {
            chat,
            caption: caption.clone(),
            source: DocumentSource::Control(root.bytes.clone()),
            name: None,
        })
        .await;
    let root_size = root.bytes.len() as u64;
    let remote = match confirmed(backend, outcome, chat, &caption, root_size).await {
        Ok(remote) => remote,
        Err(error) => {
            entry.state = "failed".into();
            catalog.record_checkpoint(vault, entry).await?;
            return Err(error);
        }
    };
    entry.state = "complete".into();
    entry.root = Some(remote.message_id);
    catalog.record_checkpoint(vault, entry).await?;
    Ok(CheckpointReport {
        checkpoint_id,
        root: remote,
        seq: snapshot.seq,
        parts: root.root.parts.len(),
        bytes: total,
    })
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
/// roots, newest first (from observations or a saved reference).
pub async fn restore(
    target: &CatalogHandle,
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    candidates: &[RemoteLocator],
    work: &Path,
    budget: &CheckpointBudget,
) -> Result<RestoreReport, RecoveryError> {
    restore_reporting(
        target,
        seed,
        backend,
        candidates,
        work,
        budget,
        &super::no_report,
    )
    .await
}

/// Like `restore`, reporting the progress of each phase as it goes.
pub async fn restore_reporting(
    target: &CatalogHandle,
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    candidates: &[RemoteLocator],
    work: &Path,
    budget: &CheckpointBudget,
    report: &(dyn Fn(super::RestoreProgress) + Sync),
) -> Result<RestoreReport, RecoveryError> {
    if !work.is_absolute() {
        return Err(RecoveryError::Io);
    }
    fs::create_dir_all(work).map_err(|_| RecoveryError::Io)?;
    let chat = ChatId::new(seed.chat_id).ok_or(CatalogError::InvalidOptions)?;
    let mut rejected = Vec::new();
    let mut source = RestoreSource::Bootstrap;
    for candidate in candidates {
        let dir = work.join(format!("restore-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).map_err(|_| RecoveryError::Io)?;
        let attempt = try_checkpoint(target, seed, backend, *candidate, &dir, budget, report).await;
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
    let scanner = HistoryScanner::new(target.clone(), seed.vault_id, chat);
    let mut scan = scanner.scan_reporting(backend, u64::MAX, report).await?;
    if let ScanProgress::NoProgress { .. } = scan {
        // Reported as is: the replay below uses what was observed.
    } else {
        scan = match scan {
            ScanProgress::Partial { .. } => {
                scanner.scan_reporting(backend, u64::MAX, report).await?
            }
            other => other,
        };
    }
    let replay = scanner
        .replay_reporting(backend, &work.join("events"), report)
        .await?;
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

/// Validates one candidate completely, then restores its records.
async fn try_checkpoint(
    target: &CatalogHandle,
    seed: &VaultSeed,
    backend: &impl RemoteBackend,
    locator: RemoteLocator,
    dir: &Path,
    budget: &CheckpointBudget,
    report: &(dyn Fn(super::RestoreProgress) + Sync),
) -> Result<u64, Rejected> {
    if locator.chat_id.get() != seed.chat_id {
        return Err(Rejected::Reason("foreign_chat"));
    }
    let root_path = dir.join("root.json");
    fetch(backend, locator, &root_path, MAX_CONTROL_DOCUMENT_BYTES).await?;
    let bytes = fs::read(&root_path).map_err(download(&root_path))?;
    let root =
        ValidatedCheckpointRoot::parse(&bytes).map_err(|_| Rejected::Reason("invalid_root"))?;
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
    let parts = r.parts.len() as u64;
    for (done, part) in r.parts.iter().enumerate() {
        report(super::RestoreProgress::Checkpoint {
            done: done as u64,
            total: parts,
        });
        let part_path = dir.join(format!("part-{}.jsonl", part.index.get()));
        fetch(backend, part.remote, &part_path, MAX_CHECKPOINT_PART_BYTES).await?;
        let file = File::open(&part_path).map_err(|_| Rejected::Reason("io"))?;
        let mut reader = assembler
            .begin_part(BufReader::new(file))
            .map_err(|_| Rejected::Reason("invalid_part"))?;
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
            .map_err(|_| Rejected::Reason("part_hash_mismatch"))?;
        let _ = fs::remove_file(&part_path);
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
    Ok(r.seq.get())
}
