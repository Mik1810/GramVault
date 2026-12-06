//! Checkpoint v1: a root JSON document referencing ordered JSONL parts.
//! In an encrypted archive (protocol 2, #90) root and parts are age files
//! of the same plaintexts, and the root's part references are those of the
//! sealed part documents.
//!
//! Parts are read record by record. Records yielded before
//! [`CheckpointAssembler::end_part`] and [`CheckpointAssembler::finish`] are
//! provisional: a restore must write them to a temporary database only and
//! discard it unless both calls succeed.

use crate::crypto::{ArchiveKey, SEAL_OVERHEAD};
use crate::limits::{self, CheckpointBudget};
use crate::scalars::{RemoteLocator, Timestamp, WireId, WireInt, WireName, required_nullable};
use crate::wire::{check_size, decode, encode_json, peek_version};
use crate::{
    CHECKPOINT_VERSION, Hash256, NORMALIZATION_VERSION, PROTOCOL_VERSION,
    PROTOCOL_VERSION_ENCRYPTED, ProtocolError, Sha256Stream, sha256, strict,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{BufRead, Cursor, Read};

// --------------------------------------------------------------------- root

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub nodes: WireInt,
    pub blobs: WireInt,
    pub versions: WireInt,
    pub remote_objects: WireInt,
    /// Parts of files in parts (#87). Written only when there are some, so
    /// earlier checkpoints keep their exact bytes; absent means 0.
    #[serde(default = "no_parts", skip_serializing_if = "is_zero")]
    pub blob_parts: WireInt,
    pub applied_events: WireInt,
}

fn no_parts() -> WireInt {
    WireInt::ZERO
}

fn is_zero(count: &WireInt) -> bool {
    count.get() == 0
}

impl Counts {
    fn total(&self) -> Option<u64> {
        [
            self.nodes,
            self.blobs,
            self.versions,
            self.remote_objects,
            self.blob_parts,
            self.applied_events,
        ]
        .iter()
        .try_fold(0u64, |acc, count| acc.checked_add(count.get()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartRef {
    pub index: WireInt,
    pub size: WireInt,
    pub sha256: Hash256,
    pub remote: RemoteLocator,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointRoot {
    pub protocol_version: u64,
    pub checkpoint_version: u64,
    pub normalization_version: u64,
    pub vault_id: WireId,
    pub root_node_id: WireId,
    pub writer_id: WireId,
    pub checkpoint_id: WireId,
    pub created_at: Timestamp,
    /// Head covered by the snapshot; 0 means only the bootstrap.
    pub seq: WireInt,
    pub head_hash: Hash256,
    pub genesis_hash: Hash256,
    pub counts: Counts,
    pub parts: Vec<PartRef>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ValidatedCheckpointRoot {
    pub root: CheckpointRoot,
    pub bytes: Vec<u8>,
    pub root_hash: Hash256,
}

fn invalid(field: &'static str, reason: &'static str) -> ProtocolError {
    ProtocolError::InvalidField { field, reason }
}

impl CheckpointRoot {
    fn validate(&self) -> Result<(), ProtocolError> {
        if ![PROTOCOL_VERSION, PROTOCOL_VERSION_ENCRYPTED].contains(&self.protocol_version) {
            return Err(ProtocolError::UnknownProtocolVersion {
                found: self.protocol_version,
            });
        }
        if self.checkpoint_version != CHECKPOINT_VERSION {
            return Err(ProtocolError::UnknownCheckpointVersion {
                found: self.checkpoint_version,
            });
        }
        if self.normalization_version != NORMALIZATION_VERSION {
            return Err(ProtocolError::UnknownNormalizationVersion {
                found: self.normalization_version,
            });
        }
        let ids = [
            self.vault_id,
            self.root_node_id,
            self.writer_id,
            self.checkpoint_id,
        ];
        if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(ProtocolError::IdentityCollision {
                what: "vault_id, root_node_id, writer_id and checkpoint_id",
            });
        }
        if self.seq.get() == 0 && self.head_hash != self.genesis_hash {
            return Err(invalid("head_hash", "must equal genesis_hash at seq 0"));
        }
        if self.counts.applied_events != self.seq {
            return Err(invalid(
                "counts.applied_events",
                "must equal seq: one registry entry per applied event",
            ));
        }
        if self.counts.nodes.get() == 0 {
            return Err(invalid("counts.nodes", "must include the root"));
        }
        if self.counts.total().and_then(WireInt::new).is_none() {
            return Err(invalid("counts", "total exceeds the integer range"));
        }
        if self.parts.is_empty() {
            return Err(invalid("parts", "at least one part is required"));
        }
        // A sealed part (protocol 2) is its plaintext plus age's overhead.
        let max_part = if self.protocol_version == PROTOCOL_VERSION_ENCRYPTED {
            limits::MAX_CHECKPOINT_PART_BYTES + SEAL_OVERHEAD
        } else {
            limits::MAX_CHECKPOINT_PART_BYTES
        };
        let mut locators = BTreeSet::new();
        for (expected, part) in self.parts.iter().enumerate() {
            if part.index.get() != expected as u64 {
                return Err(invalid("parts.index", "must be 0, 1, 2, ... in order"));
            }
            if part.size.get() == 0 || part.size.get() > max_part {
                return Err(invalid("parts.size", "must be between 1 byte and 16 MiB"));
            }
            if !locators.insert(part.remote) {
                return Err(ProtocolError::IdentityCollision {
                    what: "two parts share a remote locator",
                });
            }
        }
        Ok(())
    }

    /// Produces the immutable root bytes; publish only after every part
    /// is remotely confirmed.
    pub fn encode(&self) -> Result<ValidatedCheckpointRoot, ProtocolError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnknownProtocolVersion {
                found: self.protocol_version,
            });
        }
        self.validate()?;
        ValidatedCheckpointRoot::parse(&encode_json(self))
    }

    /// The root of an encrypted archive's checkpoint (#90), sealed for the
    /// archive; `parts` must reference the sealed part documents.
    pub fn seal(&self, key: &ArchiveKey) -> Result<ValidatedCheckpointRoot, ProtocolError> {
        if self.protocol_version != PROTOCOL_VERSION_ENCRYPTED {
            return Err(ProtocolError::UnknownProtocolVersion {
                found: self.protocol_version,
            });
        }
        self.validate()?;
        let plaintext = encode_json(self);
        let root = ValidatedCheckpointRoot::parse_root(&plaintext, PROTOCOL_VERSION_ENCRYPTED)?;
        let bytes = key.seal(&plaintext);
        Ok(ValidatedCheckpointRoot {
            root,
            root_hash: sha256(&bytes),
            bytes,
        })
    }
}

impl ValidatedCheckpointRoot {
    /// A protocol 1 root.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Ok(Self {
            root: Self::parse_root(bytes, PROTOCOL_VERSION)?,
            bytes: bytes.to_vec(),
            root_hash: sha256(bytes),
        })
    }

    /// The sealed root of an encrypted archive's checkpoint (#90). `bytes`
    /// and `root_hash` are those of the sealed document.
    pub fn open(sealed: &[u8], key: &ArchiveKey) -> Result<Self, ProtocolError> {
        check_size(sealed, limits::MAX_CONTROL_DOCUMENT_BYTES + SEAL_OVERHEAD)?;
        let plaintext = key.open(sealed, limits::MAX_CONTROL_DOCUMENT_BYTES)?;
        Ok(Self {
            root: Self::parse_root(&plaintext, PROTOCOL_VERSION_ENCRYPTED)?,
            bytes: sealed.to_vec(),
            root_hash: sha256(sealed),
        })
    }

    fn parse_root(bytes: &[u8], version: u64) -> Result<CheckpointRoot, ProtocolError> {
        check_size(bytes, limits::MAX_CONTROL_DOCUMENT_BYTES)?;
        let value = strict::parse(bytes, &limits::CHECKPOINT_ROOT_JSON)?;
        if let Some(found) = peek_version(&value, "protocol_version")
            && found != version
        {
            return Err(ProtocolError::UnknownProtocolVersion { found });
        }
        if let Some(found) = peek_version(&value, "checkpoint_version")
            && found != CHECKPOINT_VERSION
        {
            return Err(ProtocolError::UnknownCheckpointVersion { found });
        }
        let root: CheckpointRoot = decode(value)?;
        root.validate()?;
        Ok(root)
    }

    /// Aggregate limits chosen by the restoring client.
    pub fn check_budget(&self, budget: &CheckpointBudget) -> Result<(), ProtocolError> {
        if self.root.parts.len() > budget.max_parts {
            return Err(ProtocolError::BudgetExceeded { what: "parts" });
        }
        let bytes = self
            .root
            .parts
            .iter()
            .try_fold(0u64, |acc, part| acc.checked_add(part.size.get()));
        if bytes.is_none_or(|bytes| bytes > budget.max_total_bytes) {
            return Err(ProtocolError::BudgetExceeded {
                what: "total bytes",
            });
        }
        if self
            .root
            .counts
            .total()
            .is_none_or(|records| records > budget.max_records)
        {
            return Err(ProtocolError::BudgetExceeded { what: "records" });
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ records

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Dir,
    File,
}

/// First line of every part, binding it to its checkpoint.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartHeader {
    pub checkpoint_version: u64,
    pub vault_id: WireId,
    pub checkpoint_id: WireId,
    pub part: WireInt,
}

/// Confirmed node, trashed ones included. The root alone has `parent_id`
/// and `name` null.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeRecord {
    pub node_id: WireId,
    #[serde(deserialize_with = "required_nullable")]
    pub parent_id: Option<WireId>,
    pub kind: NodeKind,
    #[serde(deserialize_with = "required_nullable")]
    pub name: Option<WireName>,
    pub revision: WireInt,
    #[serde(deserialize_with = "required_nullable")]
    pub current_version_id: Option<WireId>,
    #[serde(deserialize_with = "required_nullable")]
    pub deleted_at: Option<Timestamp>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobRecord {
    pub blob_id: WireId,
    pub size: WireInt,
    pub sha256: Hash256,
    /// The sealed (age) form in an encrypted archive (#90): size and
    /// SHA-256 of the document on the channel. Not written in protocol 1,
    /// nor for a blob in parts, whose parts are sealed one by one and
    /// carry their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_size: Option<WireInt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_sha256: Option<Hash256>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionRecord {
    pub version_id: WireId,
    pub node_id: WireId,
    pub blob_id: WireId,
    pub created_at: Timestamp,
}

/// Confirmed data document of a blob. Availability is an observation and is
/// re-checked after restore, so it is not part of the snapshot.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteObjectRecord {
    pub blob_id: WireId,
    pub remote: RemoteLocator,
}

/// One part of a file in parts (#87): its position (1 for `.001`), size,
/// SHA-256 of its plaintext and document. Like copies, availability is not
/// snapshotted.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobPartRecord {
    pub blob_id: WireId,
    pub index: WireInt,
    pub size: WireInt,
    pub sha256: Hash256,
    /// The part's own age file in an encrypted archive (#90). Protocol 2
    /// only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_size: Option<WireInt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_sha256: Option<Hash256>,
    pub remote: RemoteLocator,
}

/// Replay registry entry, needed to recognise duplicates and forks of
/// events older than the checkpoint.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedEventRecord {
    pub seq: WireInt,
    pub event_id: WireId,
    pub operation_id: WireId,
    pub event_hash: Hash256,
    pub prev_event_hash: Hash256,
    pub remote: RemoteLocator,
}

/// Snapshot records, in their mandatory stream order. Each section is
/// strictly increasing by its key, which also proves key uniqueness.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Record {
    Node(NodeRecord),
    Blob(BlobRecord),
    Version(VersionRecord),
    RemoteObject(RemoteObjectRecord),
    BlobPart(BlobPartRecord),
    AppliedEvent(AppliedEventRecord),
}

const RECORD_TYPES: [&str; 7] = [
    "header",
    "node",
    "blob",
    "version",
    "remote_object",
    "blob_part",
    "applied_event",
];

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum LineOut<'a> {
    Header(&'a PartHeader),
    #[serde(untagged)]
    Record(&'a Record),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum LineIn {
    Header(PartHeader),
    Node(NodeRecord),
    Blob(BlobRecord),
    Version(VersionRecord),
    RemoteObject(RemoteObjectRecord),
    BlobPart(BlobPartRecord),
    AppliedEvent(AppliedEventRecord),
}

fn line(value: &LineOut<'_>) -> Vec<u8> {
    let mut bytes = encode_json(value);
    bytes.push(b'\n');
    bytes
}

impl PartHeader {
    pub fn encode_line(&self) -> Vec<u8> {
        line(&LineOut::Header(self))
    }
}

impl Record {
    /// One JSONL line, newline included.
    pub fn encode_line(&self) -> Vec<u8> {
        line(&LineOut::Record(self))
    }

    fn section(&self) -> u8 {
        match self {
            Self::Node(_) => 1,
            Self::Blob(_) => 2,
            Self::Version(_) => 3,
            Self::RemoteObject(_) => 4,
            Self::BlobPart(_) => 5,
            Self::AppliedEvent(_) => 6,
        }
    }

    /// Sort key inside its section.
    fn key(&self) -> (u8, [u8; 16], i64, u64) {
        let id = |id: &WireId| *id.as_uuid().as_bytes();
        match self {
            Self::Node(r) => (1, id(&r.node_id), 0, 0),
            Self::Blob(r) => (2, id(&r.blob_id), 0, 0),
            Self::Version(r) => (3, id(&r.version_id), 0, 0),
            Self::RemoteObject(r) => (4, id(&r.blob_id), r.remote.message_id.get(), 0),
            Self::BlobPart(r) => (5, id(&r.blob_id), 0, r.index.get()),
            Self::AppliedEvent(r) => (6, [0; 16], 0, r.seq.get()),
        }
    }
}

fn parse_line(bytes: &[u8]) -> Result<LineIn, ProtocolError> {
    let value = strict::parse(bytes, &limits::CHECKPOINT_RECORD_JSON)?;
    let known = value
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.keys().next())
        .is_some_and(|key| RECORD_TYPES.contains(&key.as_str()));
    if !known {
        return Err(ProtocolError::UnknownRecordType);
    }
    decode(value)
}

fn check_record(record: &Record, root: &CheckpointRoot) -> Result<(), ProtocolError> {
    match record {
        Record::Node(node) => {
            if node.revision.get() == 0 {
                return Err(invalid("node.revision", "must be at least 1"));
            }
            let is_root = node.node_id == root.root_node_id;
            if is_root != node.parent_id.is_none() || is_root != node.name.is_none() {
                return Err(invalid(
                    "node.parent_id",
                    "only the root has null parent and name",
                ));
            }
            if is_root
                && (node.kind != NodeKind::Dir
                    || node.revision != WireInt::ONE
                    || node.deleted_at.is_some())
            {
                return Err(invalid("node", "root is an active directory at revision 1"));
            }
            if node.parent_id == Some(node.node_id) {
                return Err(ProtocolError::IdentityCollision {
                    what: "node_id and parent_id",
                });
            }
            if (node.kind == NodeKind::File) != node.current_version_id.is_some() {
                return Err(invalid(
                    "node.current_version_id",
                    "files have a current version, directories none",
                ));
            }
        }
        Record::BlobPart(part) => {
            if !(1..=limits::MAX_BLOB_PARTS as u64).contains(&part.index.get()) {
                return Err(invalid("blob_part.index", "must be between 1 and 999"));
            }
            if part.size.get() == 0 || part.size.get() > limits::MAX_BLOB_PART_BYTES {
                return Err(invalid(
                    "blob_part.size",
                    "must be between 1 byte and 4000 MiB",
                ));
            }
            match (root.protocol_version, part.stored_size, part.stored_sha256) {
                (PROTOCOL_VERSION, None, None) => {}
                (PROTOCOL_VERSION_ENCRYPTED, Some(size), Some(_))
                    if size.get() > part.size.get()
                        && size.get() <= limits::MAX_BLOB_PART_BYTES => {}
                (PROTOCOL_VERSION_ENCRYPTED, ..) => {
                    return Err(invalid(
                        "blob_part.stored_size",
                        "required in protocol 2, larger than the plaintext and at most 4000 MiB",
                    ));
                }
                _ => return Err(invalid("blob_part.stored_size", "only in protocol 2")),
            }
        }
        Record::Blob(blob) => {
            // In protocol 2 a whole blob has its sealed document here; a
            // blob in parts has none, its parts carry theirs.
            match (root.protocol_version, blob.stored_size, blob.stored_sha256) {
                (PROTOCOL_VERSION, None, None) | (PROTOCOL_VERSION_ENCRYPTED, None, None) => {}
                (PROTOCOL_VERSION_ENCRYPTED, Some(size), Some(_))
                    if size.get() > blob.size.get() => {}
                (PROTOCOL_VERSION_ENCRYPTED, ..) => {
                    return Err(invalid(
                        "blob.stored_size",
                        "both or neither in protocol 2, larger than the plaintext",
                    ));
                }
                _ => return Err(invalid("blob.stored_size", "only in protocol 2")),
            }
        }
        Record::AppliedEvent(event) if event.event_id == event.operation_id => {
            return Err(ProtocolError::IdentityCollision {
                what: "event_id and operation_id",
            });
        }
        _ => {}
    }
    Ok(())
}

// ------------------------------------------------------------- part reader

/// Streams one part: framing, header, size and SHA-256 against its root
/// reference. Records are provisional until [`CheckpointAssembler::end_part`].
pub struct PartReader<R> {
    reader: R,
    part: PartRef,
    vault_id: WireId,
    checkpoint_id: WireId,
    hasher: Sha256Stream,
    header_seen: bool,
    buffer: Vec<u8>,
}

impl<R: BufRead> PartReader<R> {
    fn read_line(&mut self) -> Result<Option<&[u8]>, ProtocolError> {
        self.buffer.clear();
        let limit = limits::MAX_CHECKPOINT_RECORD_BYTES;
        (&mut self.reader)
            .take(limit + 1)
            .read_until(b'\n', &mut self.buffer)
            .map_err(|error| ProtocolError::Io(error.kind().to_string()))?;
        if self.buffer.is_empty() {
            return Ok(None);
        }
        self.hasher.update(&self.buffer);
        if self.hasher.len() > self.part.size.get() {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "part is longer than its declared size",
            });
        }
        if self.buffer.len() as u64 > limit {
            return Err(ProtocolError::PartFormat {
                reason: "record line exceeds 16 KiB",
            });
        }
        let Some(body) = self.buffer.strip_suffix(b"\n") else {
            return Err(ProtocolError::PartFormat {
                reason: "last record is not terminated by LF",
            });
        };
        if body.is_empty() || body.ends_with(b"\r") {
            return Err(ProtocolError::PartFormat {
                reason: "empty line or CRLF line ending",
            });
        }
        Ok(Some(body))
    }

    /// Next snapshot record, or `None` at the end of the part.
    pub fn next_record(&mut self) -> Result<Option<Record>, ProtocolError> {
        let Some(body) = self.read_line()? else {
            return Ok(None);
        };
        let parsed = parse_line(body)?;
        if !self.header_seen {
            let LineIn::Header(header) = parsed else {
                return Err(ProtocolError::PartFormat {
                    reason: "first line must be the part header",
                });
            };
            if header.checkpoint_version != CHECKPOINT_VERSION {
                return Err(ProtocolError::UnknownCheckpointVersion {
                    found: header.checkpoint_version,
                });
            }
            if header.vault_id != self.vault_id
                || header.checkpoint_id != self.checkpoint_id
                || header.part != self.part.index
            {
                return Err(ProtocolError::CheckpointMismatch {
                    reason: "part header names another vault, checkpoint or index",
                });
            }
            self.header_seen = true;
            return self.next_record();
        }
        Ok(Some(match parsed {
            LineIn::Header(_) => {
                return Err(ProtocolError::PartFormat {
                    reason: "header repeated inside the part",
                });
            }
            LineIn::Node(r) => Record::Node(r),
            LineIn::Blob(r) => Record::Blob(r),
            LineIn::Version(r) => Record::Version(r),
            LineIn::RemoteObject(r) => Record::RemoteObject(r),
            LineIn::BlobPart(r) => Record::BlobPart(r),
            LineIn::AppliedEvent(r) => Record::AppliedEvent(r),
        }))
    }

    fn finish(mut self) -> Result<(), ProtocolError> {
        if self.read_line()?.is_some() {
            return Err(ProtocolError::PartFormat {
                reason: "part closed before its last record",
            });
        }
        if !self.header_seen {
            return Err(ProtocolError::PartFormat {
                reason: "part has no header",
            });
        }
        let (hash, len) = self.hasher.finish();
        if len != self.part.size.get() || hash != self.part.sha256 {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "part size or sha256 differs from the root",
            });
        }
        Ok(())
    }
}

// --------------------------------------------------------------- assembler

/// Validates a whole checkpoint across its parts: order and uniqueness of
/// records, counts against the root and continuity of the applied-event
/// chain from genesis to head. Foreign keys and tree invariants are checked
/// by the restore on the temporary database.
pub struct CheckpointAssembler {
    root: CheckpointRoot,
    next_part: usize,
    last_key: Option<(u8, [u8; 16], i64, u64)>,
    root_seen: bool,
    seen: [u64; 7],
    chain_head: Hash256,
    chain_seq: u64,
}

impl CheckpointAssembler {
    pub fn new(
        root: &ValidatedCheckpointRoot,
        budget: &CheckpointBudget,
    ) -> Result<Self, ProtocolError> {
        root.check_budget(budget)?;
        Ok(Self {
            root: root.root.clone(),
            next_part: 0,
            last_key: None,
            root_seen: false,
            seen: [0; 7],
            chain_head: root.root.genesis_hash,
            chain_seq: 0,
        })
    }

    /// Opens the next part in root order.
    pub fn begin_part<R: BufRead>(&self, reader: R) -> Result<PartReader<R>, ProtocolError> {
        let part =
            *self
                .root
                .parts
                .get(self.next_part)
                .ok_or(ProtocolError::CheckpointMismatch {
                    reason: "more parts than the root declares",
                })?;
        Ok(PartReader {
            reader,
            part,
            vault_id: self.root.vault_id,
            checkpoint_id: self.root.checkpoint_id,
            hasher: Sha256Stream::new(),
            header_seen: false,
            buffer: Vec::new(),
        })
    }

    /// Opens the next part of an encrypted archive's checkpoint (#90): the
    /// sealed document is checked against the root's reference (size and
    /// SHA-256 of what is on the channel) before it is decrypted; then its
    /// plaintext is read like a protocol 1 part.
    pub fn begin_sealed_part(
        &self,
        sealed: &[u8],
        key: &ArchiveKey,
    ) -> Result<PartReader<Cursor<Vec<u8>>>, ProtocolError> {
        if self.root.protocol_version != PROTOCOL_VERSION_ENCRYPTED {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "sealed part in a protocol 1 checkpoint",
            });
        }
        let reference =
            *self
                .root
                .parts
                .get(self.next_part)
                .ok_or(ProtocolError::CheckpointMismatch {
                    reason: "more parts than the root declares",
                })?;
        if sealed.len() as u64 != reference.size.get() || sha256(sealed) != reference.sha256 {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "part size or sha256 differs from the root",
            });
        }
        let plaintext = key.open(sealed, limits::MAX_CHECKPOINT_PART_BYTES)?;
        // The sealed bytes were checked: the reader checks the plaintext.
        let part = PartRef {
            size: WireInt::new(plaintext.len() as u64).ok_or(
                ProtocolError::CheckpointMismatch {
                    reason: "part too large",
                },
            )?,
            sha256: sha256(&plaintext),
            ..reference
        };
        Ok(PartReader {
            reader: Cursor::new(plaintext),
            part,
            vault_id: self.root.vault_id,
            checkpoint_id: self.root.checkpoint_id,
            hasher: Sha256Stream::new(),
            header_seen: false,
            buffer: Vec::new(),
        })
    }

    /// Validates a record read from the current part, before using it.
    pub fn observe(&mut self, record: &Record) -> Result<(), ProtocolError> {
        check_record(record, &self.root)?;
        let key = record.key();
        if self.last_key.is_some_and(|last| key <= last) {
            return Err(ProtocolError::PartFormat {
                reason: "records out of section order or duplicated",
            });
        }
        self.last_key = Some(key);
        let section = usize::from(record.section());
        self.seen[section] += 1;
        let declared = match record {
            Record::Node(_) => self.root.counts.nodes,
            Record::Blob(_) => self.root.counts.blobs,
            Record::Version(_) => self.root.counts.versions,
            Record::RemoteObject(_) => self.root.counts.remote_objects,
            Record::BlobPart(_) => self.root.counts.blob_parts,
            Record::AppliedEvent(_) => self.root.counts.applied_events,
        };
        if self.seen[section] > declared.get() {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "more records than the root counts",
            });
        }
        match record {
            Record::Node(node) if node.parent_id.is_none() => self.root_seen = true,
            Record::AppliedEvent(event) => {
                if event.seq.get() != self.chain_seq + 1 || event.prev_event_hash != self.chain_head
                {
                    return Err(ProtocolError::CheckpointMismatch {
                        reason: "applied events do not form a chain from genesis",
                    });
                }
                self.chain_seq = event.seq.get();
                self.chain_head = event.event_hash;
            }
            _ => {}
        }
        Ok(())
    }

    /// Closes the current part, verifying its size and hash.
    pub fn end_part<R: BufRead>(&mut self, reader: PartReader<R>) -> Result<(), ProtocolError> {
        if reader.part.index.get() != self.next_part as u64 {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "parts closed out of order",
            });
        }
        reader.finish()?;
        self.next_part += 1;
        Ok(())
    }

    /// Final check: every part read, counts exact, chain ends at the head.
    pub fn finish(self) -> Result<(), ProtocolError> {
        let counts = &self.root.counts;
        let declared = [
            counts.nodes,
            counts.blobs,
            counts.versions,
            counts.remote_objects,
            counts.blob_parts,
            counts.applied_events,
        ];
        if self.next_part != self.root.parts.len() {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "not every part was read",
            });
        }
        if declared
            .iter()
            .zip(&self.seen[1..])
            .any(|(declared, seen)| declared.get() != *seen)
        {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "record counts differ from the root",
            });
        }
        if !self.root_seen {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "root node missing",
            });
        }
        if self.chain_seq != self.root.seq.get() || self.chain_head != self.root.head_hash {
            return Err(ProtocolError::CheckpointMismatch {
                reason: "applied-event chain does not end at the root head",
            });
        }
        Ok(())
    }
}
