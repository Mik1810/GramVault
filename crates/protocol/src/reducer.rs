//! Pure replay decisions over validated wire events and the persisted registry.
use crate::scalars::{Timestamp, WireId};
use crate::{Hash256, ProtocolError, limits, strict, wire};
use gramvault_domain::{DomainError, commands::Action};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub seq: u64,
    pub event_id: WireId,
    pub operation_id: WireId,
    pub hash: Hash256,
    pub previous: Hash256,
}

impl From<&wire::ValidatedEvent> for Identity {
    fn from(event: &wire::ValidatedEvent) -> Self {
        Self {
            seq: event.event.seq.get(),
            event_id: event.event.event_id,
            operation_id: event.event.operation_id,
            hash: event.event_hash,
            previous: event.event.prev_event_hash,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replay {
    Apply,
    AlreadyApplied,
    Gap { expected: u64 },
    Conflict,
}

/// Registry input consists only of rows matched by sequence, identity or locator.
pub fn decide(head_seq: u64, head_hash: Hash256, incoming: Identity, known: &[Identity]) -> Replay {
    if !known.is_empty() {
        return if incoming.seq <= head_seq && known.iter().all(|row| *row == incoming) {
            Replay::AlreadyApplied
        } else {
            Replay::Conflict
        };
    }
    if incoming.seq <= head_seq {
        return Replay::Conflict;
    }
    let expected = head_seq + 1;
    if incoming.seq > expected {
        return Replay::Gap { expected };
    }
    if incoming.previous != head_hash {
        return Replay::Conflict;
    }
    Replay::Apply
}

/// Inspect authority fields only after a strict parse reports an unsupported
/// event. This is classification for stopping replay, not permission to apply.
pub fn unsupported_scope(bytes: &[u8]) -> Result<(WireId, WireId), ProtocolError> {
    wire::check_size(bytes, limits::MAX_CONTROL_DOCUMENT_BYTES)?;
    let value = strict::parse(bytes, &limits::CONTROL_JSON)?;
    let field = |name: &'static str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .and_then(WireId::parse)
            .ok_or(ProtocolError::InvalidField {
                field: name,
                reason: "invalid identity",
            })
    };
    Ok((field("vault_id")?, field("writer_id")?))
}

use wire::Mutation;

/// Encode the domain command as the existing v1 mutation shape.
pub fn mutation_from_action(
    action: &Action,
    blob: Option<wire::BlobRef>,
    now: &Timestamp,
) -> Result<Mutation, ProtocolError> {
    use wire::*;
    let invalid = || ProtocolError::ContextMismatch {
        what: "blob reference does not match action",
    };
    let take_blob = |id: gramvault_domain::BlobId| {
        blob.filter(|b| b.blob_id() == id.into())
            .ok_or_else(invalid)
    };
    Ok(match action {
        Action::CreateDirectory {
            node_id,
            parent_id,
            name,
        } => Mutation::DirCreate(DirCreate {
            node_id: (*node_id).into(),
            parent_id: (*parent_id).into(),
            name: name.clone().into(),
        }),
        Action::CreateFile {
            node_id,
            parent_id,
            name,
            version_id,
            blob_id,
        } => Mutation::FileCreate(FileCreate {
            node_id: (*node_id).into(),
            parent_id: (*parent_id).into(),
            name: name.clone().into(),
            version_id: (*version_id).into(),
            blob: take_blob(*blob_id)?,
        }),
        Action::AddFileVersion {
            node_id,
            expected_revision,
            version_id,
            blob_id,
        } => Mutation::FileVersionAdd(FileVersionAdd {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            version_id: (*version_id).into(),
            blob: take_blob(*blob_id)?,
        }),
        Action::Rename {
            node_id,
            expected_revision,
            name,
        } => Mutation::NodeRename(NodeRename {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            name: name.clone().into(),
        }),
        Action::Move {
            node_id,
            expected_revision,
            parent_id,
        } => Mutation::NodeMove(NodeMove {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            parent_id: (*parent_id).into(),
        }),
        Action::Trash {
            node_id,
            expected_revision,
        } => Mutation::NodeTrash(NodeTrash {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            deleted_at: now.clone(),
        }),
        Action::Restore {
            node_id,
            expected_revision,
            parent_id,
            name,
        } => Mutation::NodeRestore(NodeRestore {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            parent_id: (*parent_id).into(),
            name: name.clone().into(),
        }),
        Action::Purge {
            node_id,
            expected_revision,
            delete_remote,
        } => Mutation::NodePurge(NodePurge {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            delete_remote: *delete_remote,
        }),
    })
}
pub fn action_from_event(event: &wire::ValidatedEvent) -> Result<Action, DomainError> {
    Ok(match &event.event.mutation {
        Mutation::DirCreate(v) => Action::CreateDirectory {
            node_id: v.node_id.into(),
            parent_id: v.parent_id.into(),
            name: v.name.clone().try_into()?,
        },
        Mutation::FileCreate(v) => Action::CreateFile {
            node_id: v.node_id.into(),
            parent_id: v.parent_id.into(),
            name: v.name.clone().try_into()?,
            version_id: v.version_id.into(),
            blob_id: v.blob.blob_id().into(),
        },
        Mutation::NodeRename(v) => Action::Rename {
            node_id: v.node_id.into(),
            expected_revision: v.expected_revision.try_into()?,
            name: v.name.clone().try_into()?,
        },
        Mutation::NodeMove(v) => Action::Move {
            node_id: v.node_id.into(),
            expected_revision: v.expected_revision.try_into()?,
            parent_id: v.parent_id.into(),
        },
        Mutation::FileVersionAdd(v) => Action::AddFileVersion {
            node_id: v.node_id.into(),
            expected_revision: v.expected_revision.try_into()?,
            version_id: v.version_id.into(),
            blob_id: v.blob.blob_id().into(),
        },
        Mutation::NodeTrash(v) => Action::Trash {
            node_id: v.node_id.into(),
            expected_revision: v.expected_revision.try_into()?,
        },
        Mutation::NodeRestore(v) => Action::Restore {
            node_id: v.node_id.into(),
            expected_revision: v.expected_revision.try_into()?,
            parent_id: v.parent_id.into(),
            name: v.name.clone().try_into()?,
        },
        Mutation::NodePurge(v) => Action::Purge {
            node_id: v.node_id.into(),
            expected_revision: v.expected_revision.try_into()?,
            delete_remote: v.delete_remote,
        },
    })
}
