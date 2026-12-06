//! Bootstrap and event documents of protocol v1, and of protocol v2 for
//! encrypted archives (#90): the same schemas, with `encryption` in the
//! bootstrap, `stored` in new blobs and their parts, and every event an age
//! file.
//!
//! Producers call `encode` (`seal` in v2) exactly once and store the
//! returned bytes before sending; retries reuse those bytes. Consumers call
//! `parse` (`open` in v2), which keeps the original bytes and hashes them as
//! received, never re-serialized. `parse` accepts only protocol 1, so a
//! reader that does not handle encrypted archives never takes one for v1.

use crate::crypto::{ArchiveKey, FORMAT, RECIPIENT_TYPE, SEAL_OVERHEAD};
use crate::scalars::{RemoteLocator, Timestamp, WireId, WireInt, WireName};
use crate::{
    Hash256, NORMALIZATION_VERSION, PROTOCOL_VERSION, PROTOCOL_VERSION_ENCRYPTED, ProtocolError,
    limits, sha256, strict,
};
use serde::{Deserialize, Serialize, Serializer, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeSet;

pub(crate) fn check_size(bytes: &[u8], limit: u64) -> Result<(), ProtocolError> {
    let actual = bytes.len() as u64;
    if actual > limit {
        return Err(ProtocolError::TooLarge { limit, actual });
    }
    Ok(())
}

/// Reads a version field before typed decoding, so a newer document is
/// reported as unsupported instead of as a schema error.
pub(crate) fn peek_version(value: &Value, field: &str) -> Option<u64> {
    value.get(field).and_then(Value::as_u64)
}

pub(crate) fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ProtocolError> {
    serde_json::from_value(value).map_err(ProtocolError::schema)
}

pub(crate) fn encode_json<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect("protocol types always serialize")
}

fn distinct(ids: &[WireId], what: &'static str) -> Result<(), ProtocolError> {
    let unique: BTreeSet<_> = ids.iter().collect();
    if unique.len() != ids.len() {
        return Err(ProtocolError::IdentityCollision { what });
    }
    Ok(())
}

fn positive(value: WireInt, field: &'static str) -> Result<(), ProtocolError> {
    if value.get() == 0 {
        return Err(ProtocolError::InvalidField {
            field,
            reason: "must be at least 1",
        });
    }
    Ok(())
}

fn exact_version(found: u64, field: &'static str) -> Result<(), ProtocolError> {
    if found != 1 {
        return Err(ProtocolError::InvalidField {
            field,
            reason: "must be 1",
        });
    }
    Ok(())
}

// ---------------------------------------------------------------- bootstrap

/// Replay policies fixed for the lifetime of the vault.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultPolicy {
    /// Root has depth 0; 1..=256.
    pub max_depth: WireInt,
    /// Original name length in UTF-8 bytes; 1..=255.
    pub max_name_utf8_bytes: WireInt,
}

impl Default for VaultPolicy {
    fn default() -> Self {
        Self {
            max_depth: WireInt::new(limits::MAX_DEPTH).expect("in range"),
            max_name_utf8_bytes: WireInt::new(limits::MAX_NAME_UTF8_BYTES).expect("in range"),
        }
    }
}

/// How an encrypted archive (protocol 2) is encrypted. Absent in protocol 1.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Encryption {
    /// `age-v1`.
    pub format: String,
    /// `mlkem768x25519`.
    pub recipient_type: String,
    /// SHA-256 of the archive recipient's text form (`age1pq1…`).
    pub recipient_sha256: Hash256,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bootstrap {
    pub protocol_version: u64,
    pub vault_id: WireId,
    pub root_node_id: WireId,
    pub writer_id: WireId,
    pub normalization_version: u64,
    pub created_at: Timestamp,
    pub policy: VaultPolicy,
    /// Protocol 2 only; not written at all in protocol 1, whose bytes stay
    /// as they were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption: Option<Encryption>,
}

/// Bootstrap with its exact bytes. `genesis_hash` is the head_hash at seq 0.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ValidatedBootstrap {
    pub bootstrap: Bootstrap,
    pub bytes: Vec<u8>,
    pub genesis_hash: Hash256,
}

impl Bootstrap {
    pub fn new(
        vault_id: WireId,
        root_node_id: WireId,
        writer_id: WireId,
        created_at: Timestamp,
    ) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            vault_id,
            root_node_id,
            writer_id,
            normalization_version: NORMALIZATION_VERSION,
            created_at,
            policy: VaultPolicy::default(),
            encryption: None,
        }
    }

    /// The bootstrap of a new encrypted archive (protocol 2), still in
    /// clear: it publishes only the fingerprint of the archive's recipient.
    pub fn new_encrypted(
        vault_id: WireId,
        root_node_id: WireId,
        writer_id: WireId,
        created_at: Timestamp,
        key: &ArchiveKey,
    ) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION_ENCRYPTED,
            encryption: Some(Encryption {
                format: FORMAT.to_owned(),
                recipient_type: RECIPIENT_TYPE.to_owned(),
                recipient_sha256: key.recipient_sha256(),
            }),
            ..Self::new(vault_id, root_node_id, writer_id, created_at)
        }
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        match (self.protocol_version, &self.encryption) {
            (PROTOCOL_VERSION, None) => {}
            (PROTOCOL_VERSION, Some(_)) => {
                return Err(ProtocolError::InvalidField {
                    field: "encryption",
                    reason: "only in protocol 2",
                });
            }
            (PROTOCOL_VERSION_ENCRYPTED, Some(encryption)) => {
                if encryption.format != FORMAT || encryption.recipient_type != RECIPIENT_TYPE {
                    return Err(ProtocolError::InvalidField {
                        field: "encryption",
                        reason: "must be age-v1 with an mlkem768x25519 recipient",
                    });
                }
            }
            (PROTOCOL_VERSION_ENCRYPTED, None) => {
                return Err(ProtocolError::InvalidField {
                    field: "encryption",
                    reason: "required in protocol 2",
                });
            }
            (found, _) => return Err(ProtocolError::UnknownProtocolVersion { found }),
        }
        if self.normalization_version != NORMALIZATION_VERSION {
            return Err(ProtocolError::UnknownNormalizationVersion {
                found: self.normalization_version,
            });
        }
        distinct(
            &[self.vault_id, self.root_node_id, self.writer_id],
            "vault_id, root_node_id and writer_id",
        )?;
        let depth = self.policy.max_depth.get();
        if !(1..=limits::MAX_DEPTH).contains(&depth) {
            return Err(ProtocolError::InvalidField {
                field: "policy.max_depth",
                reason: "must be between 1 and 256",
            });
        }
        let name = self.policy.max_name_utf8_bytes.get();
        if !(1..=limits::MAX_NAME_UTF8_BYTES).contains(&name) {
            return Err(ProtocolError::InvalidField {
                field: "policy.max_name_utf8_bytes",
                reason: "must be between 1 and 255",
            });
        }
        Ok(())
    }

    /// Produces the immutable bytes to store and then send.
    pub fn encode(&self) -> Result<ValidatedBootstrap, ProtocolError> {
        self.validate()?;
        ValidatedBootstrap::parse_any(&encode_json(self))
    }
}

impl ValidatedBootstrap {
    /// A protocol 1 bootstrap. An encrypted archive's (protocol 2) is
    /// reported as an unknown version, as by readers that predate it.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Self::parse_versions(bytes, &[PROTOCOL_VERSION])
    }

    /// A bootstrap of protocol 1 or 2 (#90), for readers that open
    /// encrypted archives too.
    pub fn parse_any(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Self::parse_versions(bytes, &[PROTOCOL_VERSION, PROTOCOL_VERSION_ENCRYPTED])
    }

    fn parse_versions(bytes: &[u8], accepted: &[u64]) -> Result<Self, ProtocolError> {
        check_size(bytes, limits::MAX_CONTROL_DOCUMENT_BYTES)?;
        let value = strict::parse(bytes, &limits::CONTROL_JSON)?;
        if let Some(found) = peek_version(&value, "protocol_version")
            && !accepted.contains(&found)
        {
            return Err(ProtocolError::UnknownProtocolVersion { found });
        }
        let bootstrap: Bootstrap = decode(value)?;
        bootstrap.validate()?;
        Ok(Self {
            bootstrap,
            bytes: bytes.to_vec(),
            genesis_hash: sha256(bytes),
        })
    }
}

// ------------------------------------------------------------------- events

/// How a file version refers to its content. Exactly one variant: a blob
/// already known to the vault, a new blob whose data document is already
/// confirmed remotely, or a new blob split into parts (#87), each its own
/// confirmed document.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum BlobRef {
    Existing { blob_id: WireId },
    New(NewBlob),
    NewParts(NewPartsBlob),
}

/// The encrypted form of a document in a v2 archive (#90): size and
/// SHA-256 of the age file as it is on the channel, the one document of a
/// whole blob or each part of a blob in parts, every part being an age file
/// of its own. The `size` and `sha256` next to it stay those of the
/// plaintext.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub size: WireInt,
    pub sha256: Hash256,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBlob {
    pub blob_id: WireId,
    pub size: WireInt,
    pub sha256: Hash256,
    /// Protocol 2 only; not written in protocol 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<Stored>,
    pub remote: RemoteLocator,
}

/// A file too large for one Telegram document (#87): `size` and `sha256`
/// are those of the whole file; `parts` lists its pieces in order, the
/// first being `.001`. Their plaintexts, joined in this order, are the
/// file. In protocol 2 each piece is sealed on its own (`stored` on the
/// part), so a part is staged, sent and resumed alone.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewPartsBlob {
    pub blob_id: WireId,
    pub size: WireInt,
    pub sha256: Hash256,
    pub parts: Vec<BlobPart>,
}

/// One piece of a file in parts: `size` and `sha256` of its plaintext and,
/// in protocol 2, `stored`, the age file of that piece on the channel.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobPart {
    pub size: WireInt,
    pub sha256: Hash256,
    /// Protocol 2 only; not written in protocol 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<Stored>,
    pub remote: RemoteLocator,
}

impl BlobRef {
    pub fn blob_id(&self) -> WireId {
        match self {
            Self::Existing { blob_id } => *blob_id,
            Self::New(blob) => blob.blob_id,
            Self::NewParts(blob) => blob.blob_id,
        }
    }

    /// A new blob split into parts: it travels under the `_parts` kinds.
    pub fn is_parts(&self) -> bool {
        matches!(self, Self::NewParts(_))
    }

    /// `stored`, in protocol 2 only: on a whole blob, or on every part.
    /// Parts: 2 to 999, none empty or larger than a Telegram document,
    /// sealed or not, with distinct documents, their plaintexts adding up
    /// to the whole size.
    fn validate(&self, version: u64) -> Result<(), ProtocolError> {
        let blob = match self {
            Self::Existing { .. } => return Ok(()),
            Self::New(blob) => {
                return check_stored(version, blob.size, blob.stored, "payload.blob.stored");
            }
            Self::NewParts(blob) => blob,
        };
        let count = blob.parts.len();
        if !(limits::MIN_BLOB_PARTS..=limits::MAX_BLOB_PARTS).contains(&count) {
            return Err(ProtocolError::InvalidField {
                field: "payload.blob.new_parts.parts",
                reason: "must list 2 to 999 parts",
            });
        }
        let mut total = 0u64;
        let mut remotes = BTreeSet::new();
        for part in &blob.parts {
            let size = part.size.get();
            if size == 0 || size > limits::MAX_BLOB_PART_BYTES {
                return Err(ProtocolError::InvalidField {
                    field: "payload.blob.new_parts.parts.size",
                    reason: "must be between 1 byte and 4000 MiB",
                });
            }
            check_stored(
                version,
                part.size,
                part.stored,
                "payload.blob.new_parts.parts.stored",
            )?;
            if part
                .stored
                .is_some_and(|stored| stored.size.get() > limits::MAX_BLOB_PART_BYTES)
            {
                return Err(ProtocolError::InvalidField {
                    field: "payload.blob.new_parts.parts.stored.size",
                    reason: "must be at most 4000 MiB",
                });
            }
            total = total.checked_add(size).ok_or(ProtocolError::InvalidField {
                field: "payload.blob.new_parts.size",
                reason: "parts add up to more than the largest size",
            })?;
            if !remotes.insert(part.remote) {
                return Err(ProtocolError::IdentityCollision {
                    what: "remote locators of the parts",
                });
            }
        }
        if total != blob.size.get() {
            return Err(ProtocolError::InvalidField {
                field: "payload.blob.new_parts.size",
                reason: "must equal the sum of the parts",
            });
        }
        Ok(())
    }
}

/// `stored` in protocol 2 only, and larger than the plaintext it seals, as
/// every age file is.
fn check_stored(
    version: u64,
    size: WireInt,
    stored: Option<Stored>,
    field: &'static str,
) -> Result<(), ProtocolError> {
    let reason = match (version, stored) {
        (PROTOCOL_VERSION, Some(_)) => "only in protocol 2",
        (PROTOCOL_VERSION_ENCRYPTED, None) => "required in protocol 2",
        (_, Some(stored)) if stored.size.get() <= size.get() => "must exceed the plaintext size",
        _ => return Ok(()),
    };
    Err(ProtocolError::InvalidField { field, reason })
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirCreate {
    pub node_id: WireId,
    pub parent_id: WireId,
    pub name: WireName,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileCreate {
    pub node_id: WireId,
    pub parent_id: WireId,
    pub name: WireName,
    pub version_id: WireId,
    pub blob: BlobRef,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeRename {
    pub node_id: WireId,
    pub expected_revision: WireInt,
    pub name: WireName,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeMove {
    pub node_id: WireId,
    pub expected_revision: WireInt,
    pub parent_id: WireId,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileVersionAdd {
    pub node_id: WireId,
    pub expected_revision: WireInt,
    pub version_id: WireId,
    pub blob: BlobRef,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeTrash {
    pub node_id: WireId,
    pub expected_revision: WireInt,
    pub deleted_at: Timestamp,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeRestore {
    pub node_id: WireId,
    pub expected_revision: WireInt,
    pub parent_id: WireId,
    pub name: WireName,
}

/// Removal of a node in the trash from the archive: the node and its
/// versions leave the catalog. With `delete_remote`, data documents no other
/// version uses are also deleted from the channel; without it they stay
/// there. A folder is purged only once it has no children.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodePurge {
    pub node_id: WireId,
    pub expected_revision: WireInt,
    /// Absent in the first purge events: read as false (data kept).
    #[serde(default)]
    pub delete_remote: bool,
}

/// The v1 mutations. Precondition checks against catalog state
/// (parent active, name free, cycle, depth, revision) are the reducer's.
///
/// A file in parts (#87) keeps the payload of `file_create` or
/// `file_version_add` but travels under its own kind, `file_create_parts` or
/// `file_version_add_parts`: a client from before parts then reports a
/// newer version of GramVault instead of an invalid event.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Mutation {
    DirCreate(DirCreate),
    FileCreate(FileCreate),
    NodeRename(NodeRename),
    NodeMove(NodeMove),
    FileVersionAdd(FileVersionAdd),
    NodeTrash(NodeTrash),
    NodeRestore(NodeRestore),
    NodePurge(NodePurge),
}

impl Mutation {
    pub const KINDS: [&'static str; 10] = [
        "dir_create",
        "file_create",
        "node_rename",
        "node_move",
        "file_version_add",
        "node_trash",
        "node_restore",
        "node_purge",
        "file_create_parts",
        "file_version_add_parts",
    ];

    pub fn kind(&self) -> &'static str {
        match self {
            Self::DirCreate(_) => "dir_create",
            Self::FileCreate(m) if m.blob.is_parts() => "file_create_parts",
            Self::FileCreate(_) => "file_create",
            Self::NodeRename(_) => "node_rename",
            Self::NodeMove(_) => "node_move",
            Self::FileVersionAdd(m) if m.blob.is_parts() => "file_version_add_parts",
            Self::FileVersionAdd(_) => "file_version_add",
            Self::NodeTrash(_) => "node_trash",
            Self::NodeRestore(_) => "node_restore",
            Self::NodePurge(_) => "node_purge",
        }
    }

    pub fn node_id(&self) -> WireId {
        match self {
            Self::DirCreate(m) => m.node_id,
            Self::FileCreate(m) => m.node_id,
            Self::NodeRename(m) => m.node_id,
            Self::NodeMove(m) => m.node_id,
            Self::FileVersionAdd(m) => m.node_id,
            Self::NodeTrash(m) => m.node_id,
            Self::NodeRestore(m) => m.node_id,
            Self::NodePurge(m) => m.node_id,
        }
    }

    fn decode(kind: &str, payload: Value) -> Result<Self, ProtocolError> {
        let mutation = match kind {
            "dir_create" => Self::DirCreate(decode(payload)?),
            "file_create" | "file_create_parts" => Self::FileCreate(decode(payload)?),
            "node_rename" => Self::NodeRename(decode(payload)?),
            "node_move" => Self::NodeMove(decode(payload)?),
            "file_version_add" | "file_version_add_parts" => Self::FileVersionAdd(decode(payload)?),
            "node_trash" => Self::NodeTrash(decode(payload)?),
            "node_restore" => Self::NodeRestore(decode(payload)?),
            "node_purge" => Self::NodePurge(decode(payload)?),
            other => {
                return Err(ProtocolError::UnknownEventKind {
                    kind: other.chars().take(64).collect(),
                });
            }
        };
        // `new_parts` goes with the `_parts` kinds, and only with them.
        if mutation.kind() != kind {
            return Err(ProtocolError::InvalidField {
                field: "payload.blob",
                reason: "new_parts requires a _parts kind, which requires new_parts",
            });
        }
        Ok(mutation)
    }

    /// Identifiers introduced by this mutation, which must not collide with
    /// each other nor with event/operation identity.
    fn new_ids(&self) -> Vec<WireId> {
        let new_blob = |blob: &BlobRef| match blob {
            BlobRef::New(blob) => Some(blob.blob_id),
            BlobRef::NewParts(blob) => Some(blob.blob_id),
            BlobRef::Existing { .. } => None,
        };
        match self {
            Self::DirCreate(m) => vec![m.node_id],
            Self::FileCreate(m) => [Some(m.node_id), Some(m.version_id), new_blob(&m.blob)]
                .into_iter()
                .flatten()
                .collect(),
            Self::FileVersionAdd(m) => [Some(m.version_id), new_blob(&m.blob)]
                .into_iter()
                .flatten()
                .collect(),
            _ => Vec::new(),
        }
    }

    fn validate(&self, version: u64) -> Result<(), ProtocolError> {
        let revision = match self {
            Self::DirCreate(_) | Self::FileCreate(_) => None,
            Self::NodeRename(m) => Some(m.expected_revision),
            Self::NodeMove(m) => Some(m.expected_revision),
            Self::FileVersionAdd(m) => Some(m.expected_revision),
            Self::NodeTrash(m) => Some(m.expected_revision),
            Self::NodeRestore(m) => Some(m.expected_revision),
            Self::NodePurge(m) => Some(m.expected_revision),
        };
        if let Some(revision) = revision {
            positive(revision, "payload.expected_revision")?;
        }
        let parent = match self {
            Self::DirCreate(m) => Some(m.parent_id),
            Self::FileCreate(m) => Some(m.parent_id),
            Self::NodeMove(m) => Some(m.parent_id),
            Self::NodeRestore(m) => Some(m.parent_id),
            _ => None,
        };
        if parent == Some(self.node_id()) {
            return Err(ProtocolError::IdentityCollision {
                what: "node_id and parent_id",
            });
        }
        match self {
            Self::FileCreate(m) => m.blob.validate(version),
            Self::FileVersionAdd(m) => m.blob.validate(version),
            _ => Ok(()),
        }
    }

    fn name(&self) -> Option<&WireName> {
        match self {
            Self::DirCreate(m) => Some(&m.name),
            Self::FileCreate(m) => Some(&m.name),
            Self::NodeRename(m) => Some(&m.name),
            Self::NodeRestore(m) => Some(&m.name),
            _ => None,
        }
    }
}

struct PayloadRef<'a>(&'a Mutation);

impl Serialize for PayloadRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Mutation::DirCreate(m) => m.serialize(serializer),
            Mutation::FileCreate(m) => m.serialize(serializer),
            Mutation::NodeRename(m) => m.serialize(serializer),
            Mutation::NodeMove(m) => m.serialize(serializer),
            Mutation::FileVersionAdd(m) => m.serialize(serializer),
            Mutation::NodeTrash(m) => m.serialize(serializer),
            Mutation::NodeRestore(m) => m.serialize(serializer),
            Mutation::NodePurge(m) => m.serialize(serializer),
        }
    }
}

/// Envelope of an event. There is no self-referential hash field:
/// `event_hash = SHA256(event_bytes)` lives in the registry and in the
/// next event's `prev_event_hash`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Event {
    pub vault_id: WireId,
    pub writer_id: WireId,
    pub seq: WireInt,
    pub event_id: WireId,
    pub operation_id: WireId,
    pub prev_event_hash: Hash256,
    pub created_at: Timestamp,
    pub mutation: Mutation,
}

#[derive(Serialize)]
struct EventOut<'a> {
    protocol_version: u64,
    vault_id: WireId,
    writer_id: WireId,
    seq: WireInt,
    event_id: WireId,
    operation_id: WireId,
    prev_event_hash: Hash256,
    created_at: &'a Timestamp,
    kind: &'static str,
    payload: PayloadRef<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventIn {
    protocol_version: u64,
    vault_id: WireId,
    writer_id: WireId,
    seq: WireInt,
    event_id: WireId,
    operation_id: WireId,
    prev_event_hash: Hash256,
    created_at: Timestamp,
    kind: String,
    payload: Value,
}

/// Event with its exact received/produced bytes and their hash.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ValidatedEvent {
    pub event: Event,
    pub bytes: Vec<u8>,
    pub event_hash: Hash256,
}

impl Event {
    fn validate(&self, version: u64) -> Result<(), ProtocolError> {
        positive(self.seq, "seq")?;
        self.mutation.validate(version)?;
        let mut ids = vec![self.event_id, self.operation_id];
        ids.extend(self.mutation.new_ids());
        distinct(&ids, "event_id, operation_id and new mutation identifiers")
    }

    fn plaintext(&self, version: u64) -> Vec<u8> {
        encode_json(&EventOut {
            protocol_version: version,
            vault_id: self.vault_id,
            writer_id: self.writer_id,
            seq: self.seq,
            event_id: self.event_id,
            operation_id: self.operation_id,
            prev_event_hash: self.prev_event_hash,
            created_at: &self.created_at,
            kind: self.mutation.kind(),
            payload: PayloadRef(&self.mutation),
        })
    }

    /// Produces the immutable bytes to store in the outbox before sending.
    pub fn encode(&self) -> Result<ValidatedEvent, ProtocolError> {
        self.validate(PROTOCOL_VERSION)?;
        ValidatedEvent::parse(&self.plaintext(PROTOCOL_VERSION))
    }

    /// The event of an encrypted archive (#90): the protocol 2 plaintext,
    /// sealed for the archive. Its hash, chained by the next event, is the
    /// hash of the sealed bytes, which are stored before sending and reused
    /// by every retry.
    pub fn seal(&self, key: &ArchiveKey) -> Result<ValidatedEvent, ProtocolError> {
        self.validate(PROTOCOL_VERSION_ENCRYPTED)?;
        let plaintext = self.plaintext(PROTOCOL_VERSION_ENCRYPTED);
        let event = parse_event(&plaintext, PROTOCOL_VERSION_ENCRYPTED)?;
        let bytes = key.seal(&plaintext);
        Ok(ValidatedEvent {
            event,
            event_hash: sha256(&bytes),
            bytes,
        })
    }
}

/// The plaintext of an event of `version`, validated on its own.
fn parse_event(bytes: &[u8], version: u64) -> Result<Event, ProtocolError> {
    check_size(bytes, limits::MAX_CONTROL_DOCUMENT_BYTES)?;
    let value = strict::parse(bytes, &limits::CONTROL_JSON)?;
    if let Some(found) = peek_version(&value, "protocol_version")
        && found != version
    {
        return Err(ProtocolError::UnknownProtocolVersion { found });
    }
    let wire: EventIn = decode(value)?;
    if version == PROTOCOL_VERSION {
        exact_version(wire.protocol_version, "protocol_version")?;
    }
    let event = Event {
        vault_id: wire.vault_id,
        writer_id: wire.writer_id,
        seq: wire.seq,
        event_id: wire.event_id,
        operation_id: wire.operation_id,
        prev_event_hash: wire.prev_event_hash,
        created_at: wire.created_at,
        mutation: Mutation::decode(&wire.kind, wire.payload)?,
    };
    event.validate(version)?;
    Ok(event)
}

impl ValidatedEvent {
    /// Self-contained validation of a protocol 1 event. Chain position
    /// (seq/prev hash vs head) and catalog preconditions are checked by the
    /// reducer.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Ok(Self {
            event: parse_event(bytes, PROTOCOL_VERSION)?,
            bytes: bytes.to_vec(),
            event_hash: sha256(bytes),
        })
    }

    /// An event of an encrypted archive (#90): opened with the archive key,
    /// then validated like `parse`. `bytes` and `event_hash` are those of
    /// the sealed document, as received.
    pub fn open(sealed: &[u8], key: &ArchiveKey) -> Result<Self, ProtocolError> {
        check_size(sealed, limits::MAX_CONTROL_DOCUMENT_BYTES + SEAL_OVERHEAD)?;
        let plaintext = key.open(sealed, limits::MAX_CONTROL_DOCUMENT_BYTES)?;
        Ok(Self {
            event: parse_event(&plaintext, PROTOCOL_VERSION_ENCRYPTED)?,
            bytes: sealed.to_vec(),
            event_hash: sha256(sealed),
        })
    }

    /// Binds the event to its vault: same vault and declared writer, names
    /// within the published policy.
    pub fn check_vault(&self, bootstrap: &Bootstrap) -> Result<(), ProtocolError> {
        if self.event.vault_id != bootstrap.vault_id {
            return Err(ProtocolError::ContextMismatch { what: "vault_id" });
        }
        if self.event.writer_id != bootstrap.writer_id {
            return Err(ProtocolError::ContextMismatch { what: "writer_id" });
        }
        if self.event.mutation.node_id() == bootstrap.root_node_id {
            return Err(ProtocolError::ContextMismatch {
                what: "mutations never target the root node",
            });
        }
        if let Some(name) = self.event.mutation.name()
            && !name.within(bootstrap.policy.max_name_utf8_bytes.get())
        {
            return Err(ProtocolError::ContextMismatch {
                what: "name longer than the vault policy",
            });
        }
        Ok(())
    }
}
