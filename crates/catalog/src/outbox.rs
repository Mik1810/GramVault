//! Durable local intentions and outbox state. No transport, scheduler or reducer.
mod codec;
mod dedup;
mod reserve;
pub(crate) use reserve::reserve;
mod types;
use crate::{
    CatalogError, content,
    queries::{self, SqlTreeView},
    seal::Keys,
};
use gramvault_domain::{commands::Action, errors::ConflictReason, *};
use gramvault_protocol::{scalars::Timestamp, wire::ValidatedEvent};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::PathBuf;
pub use types::*;

/// A data document of purged content, still to delete from the channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDeletion {
    pub chat_id: i64,
    pub message_id: i64,
    pub sha256: [u8; 32],
    pub size: u64,
    /// The purged blob, whose local copy is removed with the message.
    pub blob_id: BlobId,
    /// False when the user keeps purged content on the channel: only the
    /// local copy goes.
    pub delete_remote: bool,
}

pub(crate) fn pending_deletions(
    conn: &Connection,
    vault: VaultId,
    limit: u16,
) -> Result<Vec<RemoteDeletion>, CatalogError> {
    let mut stmt = conn.prepare_cached(
        "SELECT chat_id,message_id,sha256,size,blob_id,delete_remote FROM remote_deletions
         WHERE vault_id=?1 AND state='pending' ORDER BY message_id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![vault.as_bytes(), limit], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Vec<u8>>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Vec<u8>>(4)?,
            r.get::<_, bool>(5)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (chat_id, message_id, sha, size, blob, delete_remote) = row?;
        items.push(RemoteDeletion {
            chat_id,
            message_id,
            sha256: sha.try_into().map_err(|_| CatalogError::Corrupt)?,
            size: u64::try_from(size).map_err(|_| CatalogError::Corrupt)?,
            blob_id: BlobId::from_bytes(queries::bytes16(blob)?)?,
            delete_remote,
        });
    }
    Ok(items)
}

pub(crate) fn close_deletion(
    conn: &Connection,
    vault: VaultId,
    message_id: i64,
    deleted: bool,
) -> Result<(), CatalogError> {
    let changed = conn.execute(
        "UPDATE remote_deletions SET state=?3 WHERE vault_id=?1 AND message_id=?2 AND state='pending'",
        params![
            vault.as_bytes(),
            message_id,
            if deleted { "deleted" } else { "skipped" }
        ],
    )?;
    require(changed == 1)
}

/// Whether an upload of the same content may reuse `blob` (tests only).
#[cfg(test)]
pub(crate) fn dedup_available(
    conn: &Connection,
    vault: VaultId,
    blob: BlobId,
) -> Result<bool, CatalogError> {
    dedup::available(conn, vault, blob)
}

fn staging_text(path: &std::path::Path) -> Result<&str, CatalogError> {
    if !path.is_absolute() {
        return Err(CatalogError::InvalidOptions);
    }
    path.to_str()
        .filter(|p| p.len() <= 32768 && !p.contains('\0'))
        .ok_or(CatalogError::InvalidOptions)
}

fn set_part(
    tx: &Connection,
    id: OperationId,
    index: u16,
    phase: PartState,
) -> Result<(), CatalogError> {
    let changed = tx.execute(
        "UPDATE transfer_parts SET phase=?1 WHERE operation_id=?2 AND part_index=?3",
        params![phase.as_str(), id.as_bytes(), index],
    )?;
    require(changed == 1)
}

fn require(allowed: bool) -> Result<(), CatalogError> {
    if allowed {
        Ok(())
    } else {
        Err(CatalogError::InvalidTransition)
    }
}
fn validate(conn: &Connection, op: &OperationSnapshot) -> Result<(), CatalogError> {
    if !op.dependencies_complete {
        return Err(CatalogError::DependenciesPending);
    }
    let record = queries::vault(conn, op.intention.command.vault_id)?;
    for required in &op.intention.revisions {
        let node = queries::get_node(conn, record.vault_id, required.node_id)?.ok_or(
            DomainError::MissingNode {
                node: required.node_id,
            },
        )?;
        if node.revision != required.revision {
            return Err(DomainError::RevisionMismatch {
                node: node.id,
                expected: required.revision,
                actual: node.revision,
            }
            .into());
        }
    }
    gramvault_domain::commands::validate(
        &op.intention.command,
        &SqlTreeView::new(conn, record.vault_id),
        &record.context(),
    )?;
    if !op.intention.data.requires_upload()
        && let Some(blob) = codec::blob_id(&op.intention.command.action)
    {
        // No data is sent for it: the channel must still have it. A domain
        // error closes the operation, here and when its event is frozen, so
        // it never holds back the ones after it (#115).
        let conflict = |reason| DomainError::Conflict { node: None, reason };
        if !content::blob_usable(conn, record.vault_id, blob)? {
            return Err(conflict(ConflictReason::ContentMissing).into());
        }
        if let Action::CreateFile { version_id, .. } | Action::AddFileVersion { version_id, .. } =
            &op.intention.command.action
        {
            let used: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM versions WHERE vault_id=?1 AND version_id=?2)",
                params![record.vault_id.as_bytes(), version_id.as_bytes()],
                |r| r.get(0),
            )?;
            if used {
                return Err(conflict(ConflictReason::ExistingNode).into());
            }
        }
    }
    Ok(())
}

pub(crate) fn enqueue(
    conn: &mut Connection,
    intention: Intention,
    created_at: Timestamp,
) -> Result<OperationSnapshot, CatalogError> {
    let intention = codec::canonical(intention)?;
    let payload = serde_json::to_string(&intention).map_err(|_| CatalogError::InvalidIntention)?;
    if payload.len() > 1_048_576 {
        return Err(CatalogError::InvalidIntention);
    }
    let vault = intention.command.vault_id;
    let id = intention.command.operation_id;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM operations WHERE operation_id=?1",
            [id.as_bytes()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        if previous != payload {
            return Err(CatalogError::InvalidIntention);
        }
        let existing = codec::load(&tx, vault, id)?;
        tx.commit()?;
        return Ok(existing);
    }
    let record = queries::vault(&tx, vault)?;
    if let Some(reason) = record.read_only {
        return Err(DomainError::ReadOnly { reason }.into());
    }
    for dep in &intention.dependencies {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE vault_id=?1 AND operation_id=?2)",
            params![vault.as_bytes(), dep.as_bytes()],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(CatalogError::InvalidIntention);
        }
    }
    tx.execute("INSERT INTO operations(operation_id,vault_id,kind,payload_json,state,created_at) VALUES(?1,?2,?3,?4,'queued',?5)",params![id.as_bytes(),vault.as_bytes(),codec::kind(&intention.command.action),payload,created_at.as_str()])?;
    for dep in &intention.dependencies {
        tx.execute(
            "INSERT INTO operation_dependencies VALUES(?1,?2,?3)",
            params![vault.as_bytes(), id.as_bytes(), dep.as_bytes()],
        )?;
    }
    let op = codec::load(&tx, vault, id)?;
    tx.commit()?;
    Ok(op)
}
pub(crate) fn get(
    conn: &mut Connection,
    vault: VaultId,
    id: OperationId,
) -> Result<OperationSnapshot, CatalogError> {
    let tx = conn.transaction()?;
    let result = codec::load(&tx, vault, id)?;
    tx.commit()?;
    Ok(result)
}
pub(crate) fn pending(
    conn: &Connection,
    vault: VaultId,
    after: Option<OperationId>,
    limit: u16,
) -> Result<PendingPage, CatalogError> {
    if !(1..=1000).contains(&limit) {
        return Err(CatalogError::InvalidOptions);
    }
    let mut stmt=conn.prepare_cached(if after.is_some(){"SELECT operation_id,state,transition_revision FROM operations WHERE vault_id=?1 AND state NOT IN ('complete','failed','cancelled') AND operation_id>?2 ORDER BY operation_id LIMIT ?3"}else{"SELECT operation_id,state,transition_revision FROM operations WHERE vault_id=?1 AND state NOT IN ('complete','failed','cancelled') ORDER BY operation_id LIMIT ?3"})?;
    let mut rows = stmt.query(params![
        vault.as_bytes(),
        after.map(OperationId::into_bytes),
        i64::from(limit) + 1
    ])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(OperationSummary {
            operation_id: OperationId::from_bytes(queries::bytes16(row.get(0)?)?)?,
            state: OperationState::parse(&row.get::<_, String>(1)?)?,
            revision: codec::number(row.get(2)?)?,
        });
    }
    let next = if items.len() > usize::from(limit) {
        items.pop();
        items.last().map(|i| i.operation_id)
    } else {
        None
    };
    Ok(PendingPage { items, next })
}

/// What one unconfirmed operation holds: the node it edits and the name it
/// takes in a folder (the name the node will have there after the edit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingClaim {
    pub operation: OperationId,
    /// The node a creation will add, and whether it is a folder.
    pub created: Option<(NodeId, bool)>,
    pub edited: Option<NodeId>,
    pub place: Option<(NodeId, LogicalName)>,
    /// The file on this PC an upload reads.
    pub source: Option<PathBuf>,
}

/// The claims of every operation still waiting for the channel, read in one
/// pass on the catalog thread (#27: checking a new edit against a queue of
/// n operations used to take 2n requests to the catalog).
pub(crate) fn pending_claims(
    conn: &Connection,
    vault: VaultId,
) -> Result<Vec<PendingClaim>, CatalogError> {
    let mut stmt = conn.prepare_cached(
        "SELECT payload_json FROM operations WHERE vault_id=?1 AND state NOT IN ('complete','failed','cancelled')",
    )?;
    let mut rows = stmt.query([vault.as_bytes()])?;
    let mut claims = Vec::new();
    while let Some(row) = rows.next()? {
        let payload: String = row.get(0)?;
        let intention: Intention =
            serde_json::from_str(&payload).map_err(|_| CatalogError::Corrupt)?;
        if intention.command.vault_id != vault {
            return Err(CatalogError::Corrupt);
        }
        let node = |id: NodeId| queries::get_node(conn, vault, id);
        let operation = intention.command.operation_id;
        let created = match &intention.command.action {
            Action::CreateFile { node_id, .. } => Some((*node_id, false)),
            Action::CreateDirectory { node_id, .. } => Some((*node_id, true)),
            _ => None,
        };
        let source = match intention.data {
            DataPlan::Upload { source } => Some(source),
            _ => None,
        };
        let (edited, place) = match intention.command.action {
            Action::CreateFile {
                parent_id, name, ..
            }
            | Action::CreateDirectory {
                parent_id, name, ..
            } => (None, Some((parent_id, name))),
            Action::Rename { node_id, name, .. } => (
                Some(node_id),
                node(node_id)?
                    .and_then(|n| n.parent_id)
                    .map(|parent| (parent, name)),
            ),
            Action::Move {
                node_id, parent_id, ..
            } => (
                Some(node_id),
                node(node_id)?
                    .and_then(|n| n.name)
                    .map(|name| (parent_id, name)),
            ),
            Action::Restore {
                node_id,
                parent_id,
                name,
                ..
            } => (Some(node_id), Some((parent_id, name))),
            Action::Trash { node_id, .. }
            | Action::AddFileVersion { node_id, .. }
            | Action::Purge { node_id, .. } => (Some(node_id), None),
        };
        claims.push(PendingClaim {
            operation,
            created,
            edited,
            place,
            source,
        });
    }
    Ok(claims)
}

/// Cancelled uploads whose data may still be on its way and whose content
/// another operation waits to upload (see `dedup::claim`).
pub(crate) fn blocking_sends(
    conn: &Connection,
    vault: VaultId,
) -> Result<Vec<OperationId>, CatalogError> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT c.operation_id FROM operations o
         JOIN transfers w ON w.operation_id=o.operation_id AND w.direction='upload' AND w.phase='preparing'
         JOIN transfers t ON t.sha256=w.sha256 AND t.bytes_total=w.bytes_total AND t.direction='upload' AND t.phase='unknown'
         JOIN operations c ON c.operation_id=t.operation_id AND c.vault_id=o.vault_id AND c.state='cancelled'
         WHERE o.vault_id=?1 AND o.state NOT IN ('complete','failed','cancelled') AND w.sha256 IS NOT NULL",
    )?;
    let mut rows = stmt.query([vault.as_bytes()])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(OperationId::from_bytes(queries::bytes16(row.get(0)?)?)?);
    }
    Ok(found)
}

/// The latest closed operations (complete, failed, cancelled), newest first.
/// The latest closed ones. Not those of a folder whose upload was cancelled
/// as a whole: thousands of them would hide everything else.
pub(crate) fn recent_closed(
    conn: &Connection,
    vault: VaultId,
    limit: u16,
) -> Result<Vec<OperationSummary>, CatalogError> {
    if !(1..=1000).contains(&limit) {
        return Err(CatalogError::InvalidOptions);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT operation_id,state,transition_revision FROM operations AS o WHERE vault_id=?1
         AND (state IN ('complete','failed') OR state='cancelled' AND NOT EXISTS(
             SELECT 1 FROM job_items AS i JOIN jobs AS j ON j.job_id=i.job_id
             WHERE i.operation_id=o.operation_id AND j.kind='import' AND j.state='cancelled'))
         ORDER BY created_at DESC, operation_id DESC LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![vault.as_bytes(), i64::from(limit)])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(OperationSummary {
            operation_id: OperationId::from_bytes(queries::bytes16(row.get(0)?)?)?,
            state: OperationState::parse(&row.get::<_, String>(1)?)?,
            revision: codec::number(row.get(2)?)?,
        });
    }
    Ok(items)
}

pub(crate) fn change(
    conn: &mut Connection,
    keys: &Keys,
    update: OperationUpdate,
) -> Result<OperationSnapshot, CatalogError> {
    change_inner(conn, keys, update, false)
}
fn change_inner(
    conn: &mut Connection,
    keys: &Keys,
    update: OperationUpdate,
    fault: bool,
) -> Result<OperationSnapshot, CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = change_in(&tx, keys, update)?;
    if fault {
        return Err(CatalogError::Worker);
    }
    tx.commit()?;
    Ok(result)
}
fn stored_columns(
    conn: &Connection,
    vault: VaultId,
    size: u64,
    stored: Option<(u64, Hash256)>,
) -> Result<(Option<i64>, Option<[u8; 32]>), CatalogError> {
    let encrypted = queries::recipient(conn, vault)?.is_some();
    match (encrypted, stored) {
        (false, None) => Ok((None, None)),
        (true, Some((stored_size, hash)))
            if stored_size > size
                && stored_size <= gramvault_protocol::limits::MAX_BLOB_PART_BYTES =>
        {
            Ok((Some(stored_size as i64), Some(*hash.as_bytes())))
        }
        _ => Err(CatalogError::InvalidOptions),
    }
}

fn change_in(
    tx: &Connection,
    keys: &Keys,
    update: OperationUpdate,
) -> Result<OperationSnapshot, CatalogError> {
    use OperationChange as C;
    use OperationState as S;
    let op = codec::load(tx, update.vault_id, update.operation_id)?;
    if op.revision != update.expected_revision {
        return Err(CatalogError::OperationChanged);
    }
    let id = update.operation_id;
    let vault = update.vault_id;
    let mut state = op.state;
    let mut resume = None;
    let mut due = None;
    let mut failure = None;
    let mut attempts = op.attempts;
    let mut cancelled = op.cancel_requested;
    match update.change {
        C::BeginPreparation => {
            require(op.state == S::Queued)?;
            validate(tx, &op)?;
            state = S::Preparing;
            if op.intention.data.requires_upload() {
                tx.execute("INSERT INTO transfers(transfer_id,operation_id,direction,phase) VALUES(?1,?2,'upload','preparing')",params![OperationId::new_random().as_bytes(),id.as_bytes()])?;
            }
        }
        C::DataPrepared {
            staging_path,
            size,
            sha256,
            stored,
        } => {
            require(
                op.state == S::Preparing
                    && op.intention.data.requires_upload()
                    && op.parts.is_empty(),
            )?;
            let path = staging_text(&staging_path)?;
            let (stored_size, stored_hash) = stored_columns(tx, vault, size, stored)?;
            let size = i64::try_from(size).map_err(|_| CatalogError::InvalidOptions)?;
            tx.execute("UPDATE transfers SET staging_path=?1,bytes_total=?2,sha256=?3,stored_size=?4,stored_sha256=?5,bytes_done=0 WHERE operation_id=?6 AND direction='upload'",params![path,size,sha256.as_bytes(),stored_size,stored_hash,id.as_bytes()])?;
        }
        C::PartsPrepared {
            staging_path,
            size,
            sha256,
            parts,
        } => {
            use gramvault_protocol::limits::{MAX_BLOB_PART_BYTES, MAX_BLOB_PARTS, MIN_BLOB_PARTS};
            require(
                op.state == S::Preparing
                    && op.intention.data.requires_upload()
                    && op
                        .transfer
                        .as_ref()
                        .is_some_and(|t| t.phase == TransferState::Preparing),
            )?;
            if !(MIN_BLOB_PARTS..=MAX_BLOB_PARTS).contains(&parts.len())
                || parts
                    .iter()
                    .any(|p| p.size == 0 || p.size > MAX_BLOB_PART_BYTES)
                || parts
                    .iter()
                    .try_fold(0_u64, |total, p| total.checked_add(p.size))
                    != Some(size)
            {
                return Err(CatalogError::InvalidOptions);
            }
            let path = staging_text(&staging_path)?;
            let size = i64::try_from(size).map_err(|_| CatalogError::InvalidOptions)?;
            tx.execute("UPDATE transfers SET staging_path=?1,bytes_total=?2,sha256=?3,stored_size=NULL,stored_sha256=NULL,bytes_done=0 WHERE operation_id=?4 AND direction='upload'",params![path,size,sha256.as_bytes(),id.as_bytes()])?;
            // Nothing was sent while Preparing: a new plan replaces an old one.
            tx.execute(
                "DELETE FROM transfer_parts WHERE operation_id=?1",
                [id.as_bytes()],
            )?;
            for (index, part) in parts.iter().enumerate() {
                tx.execute(
                    "INSERT INTO transfer_parts(operation_id,part_index,size,sha256,phase) VALUES(?1,?2,?3,?4,'pending')",
                    params![
                        id.as_bytes(),
                        (index + 1) as i64,
                        i64::try_from(part.size).map_err(|_| CatalogError::InvalidOptions)?,
                        part.sha256.as_bytes()
                    ],
                )?;
            }
        }
        C::BeginPartSend { index, stored } => {
            if let Some(reason) = queries::vault(tx, vault)?.read_only {
                return Err(DomainError::ReadOnly { reason }.into());
            }
            let part = op
                .next_part()
                .filter(|part| part.index == index)
                .ok_or(CatalogError::InvalidTransition)?;
            require(
                op.state == S::DataSending
                    && !op.cancel_requested
                    && op
                        .transfer
                        .as_ref()
                        .is_some_and(|t| t.phase == TransferState::Sending),
            )?;
            let (stored_size, stored_hash) = stored_columns(tx, vault, part.size, stored)?;
            set_part(tx, id, index, PartState::Sending)?;
            tx.execute(
                "UPDATE transfer_parts SET temp_message_id=NULL,stored_size=?3,stored_sha256=?4 WHERE operation_id=?1 AND part_index=?2",
                params![id.as_bytes(), index, stored_size, stored_hash],
            )?;
        }
        C::PartPending {
            index,
            temporary_message_id,
        } => {
            require(
                op.state == S::DataSending
                    && temporary_message_id != 0
                    && op.part_in_flight().is_some_and(|p| {
                        p.index == index
                            && p.phase == PartState::Sending
                            && p.temporary_message_id
                                .is_none_or(|id| id == temporary_message_id)
                    }),
            )?;
            tx.execute(
                "UPDATE transfer_parts SET temp_message_id=?1 WHERE operation_id=?2 AND part_index=?3",
                params![temporary_message_id, id.as_bytes(), index],
            )?;
        }
        C::PartAmbiguous { index } => {
            require(
                op.state == S::DataSending
                    && op
                        .part_in_flight()
                        .is_some_and(|p| p.index == index && p.phase == PartState::Sending),
            )?;
            set_part(tx, id, index, PartState::Unknown)?;
            state = S::DataUnknown;
            tx.execute(
                "UPDATE transfers SET phase='unknown' WHERE operation_id=?1 AND direction='upload'",
                [id.as_bytes()],
            )?;
        }
        C::PartConfirmed {
            index,
            chat_id,
            message_id,
        } => {
            require(
                (matches!(op.state, S::DataSending | S::DataUnknown)
                    || (op.state == S::Cancelled
                        && op
                            .transfer
                            .as_ref()
                            .is_some_and(|t| t.phase == TransferState::Unknown)))
                    && op.part_in_flight().is_some_and(|p| p.index == index)
                    && message_id > 0
                    && queries::vault(tx, vault)?.chat_id == chat_id
                    && !op
                        .parts
                        .iter()
                        .any(|p| p.final_message_id == Some(message_id)),
            )?;
            tx.execute(
                "UPDATE transfer_parts SET phase='complete',final_message_id=?1 WHERE operation_id=?2 AND part_index=?3",
                params![message_id, id.as_bytes(), index],
            )?;
            let done: u64 = op
                .parts
                .iter()
                .filter(|p| p.phase == PartState::Complete || p.index == index)
                .map(|p| p.size)
                .sum();
            let last = op
                .parts
                .iter()
                .all(|p| p.phase == PartState::Complete || p.index == index);
            let phase = if last {
                TransferState::Complete
            } else if op.state == S::Cancelled {
                // Nothing else of this upload is sent after a cancellation.
                TransferState::Cancelled
            } else {
                TransferState::Sending
            };
            let previous = op.transfer.as_ref().map_or(0, |t| t.bytes_done);
            tx.execute(
                "UPDATE transfers SET phase=?1,bytes_done=?2 WHERE operation_id=?3 AND direction='upload'",
                params![
                    phase.as_str(),
                    i64::try_from(done.max(previous)).map_err(|_| CatalogError::Corrupt)?,
                    id.as_bytes()
                ],
            )?;
            state = if op.state == S::Cancelled || (last && op.cancel_requested) {
                S::Cancelled
            } else if last {
                S::ReadyToCommit
            } else {
                S::DataSending
            };
        }
        C::BeginDataSend => {
            require(
                op.state == S::Preparing
                    || (op.state == S::DataSending
                        && op
                            .transfer
                            .as_ref()
                            .is_some_and(|t| t.phase == TransferState::Preparing)),
            )?;
            if op.parts.is_empty() {
                let transfer = op
                    .transfer
                    .as_ref()
                    .ok_or(CatalogError::InvalidTransition)?;
                let size = transfer.size.ok_or(CatalogError::InvalidTransition)?;
                stored_columns(tx, vault, size, transfer.stored)?;
            }
            validate(tx, &op)?;
            match dedup::claim(tx, &op)? {
                dedup::Claim::Upload => {
                    tx.execute("UPDATE transfers SET phase='sending',temp_message_id=NULL,bytes_done=0 WHERE operation_id=?1 AND direction='upload'",[id.as_bytes()])?;
                    state = S::DataSending;
                    attempts = attempts
                        .checked_add(1)
                        .ok_or(CatalogError::InvalidTransition)?;
                }
                dedup::Claim::Reuse(blob) => {
                    tx.execute("UPDATE transfers SET phase='complete',reused_blob_id=?2,bytes_done=bytes_total WHERE operation_id=?1 AND direction='upload'",params![id.as_bytes(), blob.as_bytes()])?;
                    state = S::ReadyToCommit;
                }
                dedup::Claim::Unavailable => {
                    tx.execute("UPDATE transfers SET phase='failed' WHERE operation_id=?1 AND direction='upload'",[id.as_bytes()])?;
                    state = S::Failed;
                    failure = Some(FailureCode::Precondition);
                }
            }
        }
        C::DataPending {
            temporary_message_id,
        } => {
            require(
                op.state == S::DataSending
                    && temporary_message_id != 0
                    && op.parts.is_empty()
                    && op.transfer.as_ref().is_some_and(|t| {
                        t.phase == TransferState::Sending
                            && t.temporary_message_id
                                .is_none_or(|id| id == temporary_message_id)
                    }),
            )?;
            tx.execute("UPDATE transfers SET temp_message_id=?1 WHERE operation_id=?2 AND direction='upload'",params![temporary_message_id,id.as_bytes()])?;
        }
        C::DataAmbiguous => {
            require(
                op.state == S::DataSending
                    && op.parts.is_empty()
                    && op
                        .transfer
                        .as_ref()
                        .is_some_and(|t| t.phase == TransferState::Sending),
            )?;
            state = S::DataUnknown;
            tx.execute(
                "UPDATE transfers SET phase='unknown' WHERE operation_id=?1 AND direction='upload'",
                [id.as_bytes()],
            )?;
        }
        C::DataConfirmed {
            chat_id,
            message_id,
        } => {
            require(
                matches!(op.state, S::DataSending | S::DataUnknown)
                    || (op.state == S::Cancelled
                        && op
                            .transfer
                            .as_ref()
                            .is_some_and(|t| t.phase == TransferState::Unknown))
                    || (op.state == S::RetryWait && op.resume_state == Some(S::DataSending)),
            )?;
            require(
                op.parts.is_empty()
                    && message_id > 0
                    && queries::vault(tx, vault)?.chat_id == chat_id,
            )?;
            tx.execute("UPDATE transfers SET phase='complete',final_message_id=?1,bytes_done=bytes_total WHERE operation_id=?2 AND direction='upload'",params![message_id,id.as_bytes()])?;
            state = if op.cancel_requested {
                S::Cancelled
            } else {
                S::ReadyToCommit
            };
        }
        C::MetadataReady => {
            require(
                matches!(op.state, S::Queued | S::Preparing)
                    && !op.intention.data.requires_upload(),
            )?;
            validate(tx, &op)?;
            state = S::ReadyToCommit;
        }
        C::FreezeEvent { bytes } => {
            require(op.state == S::ReadyToCommit && op.event.is_none())?;
            validate(tx, &op)?;
            let occupied: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM outbox WHERE vault_id=?1 AND state<>'applied')",
                [vault.as_bytes()],
                |r| r.get(0),
            )?;
            if occupied {
                return Err(CatalogError::CommitterOccupied);
            }
            let record = queries::vault(tx, vault)?;
            // Sealed with the archive key in an encrypted archive (#90).
            let event = keys
                .codec(&record)?
                .parse(&bytes)
                .map_err(|_| CatalogError::InvalidIntention)?;
            if OperationId::from(event.event.operation_id) != id
                || VaultId::from(event.event.vault_id) != vault
                || WriterId::from(event.event.writer_id) != record.writer_id
                || event.event.seq.get()
                    != record
                        .head_seq
                        .checked_add(1)
                        .ok_or(CatalogError::InvalidTransition)?
                || Hash256::from(event.event.prev_event_hash) != record.head_hash
                || gramvault_protocol::reducer::action_from_event(&event)?
                    != codec::effective_action(&op)
            {
                return Err(CatalogError::InvalidIntention);
            }
            codec::check_event_data(&op, &event, record.chat_id)?;
            if let Some(reused) = op.transfer.as_ref().and_then(|t| t.reused_blob_id)
                && !dedup::available(tx, vault, reused)?
            {
                return Err(CatalogError::InvalidIntention);
            }
            if !crate::apply::check_file_references(tx, &record, &event, 0)? {
                return Err(CatalogError::InvalidIntention);
            }
            tx.execute("INSERT INTO outbox(operation_id,vault_id,seq,event_id,prev_hash,event_hash,event_bytes,state) VALUES(?1,?2,?3,?4,?5,?6,?7,'prepared')",params![id.as_bytes(),vault.as_bytes(),i64::try_from(event.event.seq.get()).map_err(|_|CatalogError::InvalidIntention)?,EventId::from(event.event.event_id).as_bytes(),record.head_hash.as_bytes(),event.event_hash.as_bytes(),event.bytes])?;
            state = S::EventSending;
        }
        C::BeginEventSend => {
            if let Some(reason) = queries::vault(tx, vault)?.read_only {
                return Err(DomainError::ReadOnly { reason }.into());
            }
            require(
                op.state == S::EventSending
                    && op
                        .event
                        .as_ref()
                        .is_some_and(|e| e.state == OutboxState::Prepared),
            )?;
            tx.execute(
                "UPDATE outbox SET state='sending',temp_message_id=NULL WHERE operation_id=?1",
                [id.as_bytes()],
            )?;
            attempts = attempts
                .checked_add(1)
                .ok_or(CatalogError::InvalidTransition)?;
        }
        C::EventPending {
            temporary_message_id,
        } => {
            require(
                op.state == S::EventSending
                    && temporary_message_id != 0
                    && op
                        .event
                        .as_ref()
                        .is_some_and(|e| e.state == OutboxState::Sending),
            )?;
            tx.execute(
                "UPDATE outbox SET temp_message_id=?1 WHERE operation_id=?2",
                params![temporary_message_id, id.as_bytes()],
            )?;
        }
        C::EventAmbiguous => {
            require(
                op.state == S::EventSending
                    && op
                        .event
                        .as_ref()
                        .is_some_and(|e| e.state == OutboxState::Sending),
            )?;
            state = S::EventUnknown;
            tx.execute(
                "UPDATE outbox SET state='unknown' WHERE operation_id=?1",
                [id.as_bytes()],
            )?;
        }
        C::ResendEvent => {
            let record = queries::vault(tx, vault)?;
            if let Some(reason) = record.read_only {
                return Err(DomainError::ReadOnly { reason }.into());
            }
            require(
                matches!(op.state, S::EventSending | S::EventUnknown)
                    && op.event.as_ref().is_some_and(|e| {
                        matches!(e.state, OutboxState::Sending | OutboxState::Unknown)
                            // With a message id Telegram has it: it sends it.
                            && e.temporary_message_id.is_none()
                            && record.head_seq.checked_add(1) == Some(e.seq)
                            && e.previous_hash == record.head_hash
                    }),
            )?;
            tx.execute(
                "UPDATE outbox SET state='prepared' WHERE operation_id=?1",
                [id.as_bytes()],
            )?;
            state = S::EventSending;
        }
        C::EventConfirmed {
            chat_id,
            message_id,
            event_hash,
        } => {
            require(
                matches!(op.state, S::EventSending | S::EventUnknown)
                    || (op.state == S::RetryWait && op.resume_state == Some(S::EventSending)),
            )?;
            let e = op.event.as_ref().ok_or(CatalogError::InvalidTransition)?;
            require(
                message_id > 0
                    && queries::vault(tx, vault)?.chat_id == chat_id
                    && event_hash == e.hash
                    && e.state != OutboxState::Applied,
            )?;
            tx.execute(
                "UPDATE outbox SET state='confirmed',final_message_id=?1 WHERE operation_id=?2",
                params![message_id, id.as_bytes()],
            )?;
            state = S::EventSending;
        }
        C::MarkApplied => {
            let event = op.event.as_ref().ok_or(CatalogError::InvalidTransition)?;
            require(op.state == S::EventSending && event.state == OutboxState::Confirmed)?;
            let applied:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM applied_events a JOIN vaults v ON v.vault_id=a.vault_id WHERE a.vault_id=?1 AND a.operation_id=?2 AND a.event_id=?3 AND a.seq=?4 AND a.event_hash=?5 AND a.prev_hash=?6 AND a.message_id=?7 AND v.head_seq>=a.seq AND (v.head_seq<>a.seq OR v.head_hash=a.event_hash))",params![vault.as_bytes(),id.as_bytes(),event.event_id.as_bytes(),event.seq as i64,event.hash.as_bytes(),event.previous_hash.as_bytes(),event.final_message_id],|r|r.get(0))?;
            require(applied)?;
            tx.execute(
                "UPDATE outbox SET state='applied' WHERE operation_id=?1",
                [id.as_bytes()],
            )?;
            state = S::Complete;
        }
        C::RetryKnownFailure {
            not_before_ms,
            code,
        } => {
            require(
                not_before_ms >= 0
                    && matches!(
                        op.state,
                        S::Preparing | S::DataSending | S::ReadyToCommit | S::EventSending
                    ),
            )?;
            if op.state == S::EventSending {
                require(
                    op.event
                        .as_ref()
                        .is_some_and(|e| e.state == OutboxState::Sending),
                )?;
                tx.execute(
                    "UPDATE outbox SET state='prepared' WHERE operation_id=?1",
                    [id.as_bytes()],
                )?;
            }
            // A known failure sent nothing: the part is sent again later.
            tx.execute(
                "UPDATE transfer_parts SET phase='pending',temp_message_id=NULL WHERE operation_id=?1 AND phase='sending'",
                [id.as_bytes()],
            )?;
            resume = Some(op.state);
            due = Some(not_before_ms);
            failure = Some(code);
            state = S::RetryWait;
        }
        C::ResumeRetry { now_ms } => {
            require(
                op.state == S::RetryWait
                    && now_ms >= op.retry_due_ms.ok_or(CatalogError::Corrupt)?,
            )?;
            state = op.resume_state.ok_or(CatalogError::Corrupt)?;
            if state == S::DataSending {
                tx.execute("UPDATE transfers SET phase='preparing' WHERE operation_id=?1 AND direction='upload'",[id.as_bytes()])?;
            }
        }
        C::FailKnown { code } => {
            require(
                op.event.is_none()
                    && !matches!(
                        op.state,
                        S::Complete | S::Cancelled | S::Failed | S::DataUnknown
                    ),
            )?;
            state = S::Failed;
            failure = Some(code);
            tx.execute(
                "UPDATE transfers SET phase='failed' WHERE operation_id=?1 AND direction='upload'",
                [id.as_bytes()],
            )?;
        }
        C::Cancel => {
            require(!matches!(op.state, S::Complete | S::Cancelled | S::Failed))?;
            cancelled = true;
            // For a file in parts only a part in flight is in doubt: the
            // confirmed ones are on the channel, the others were never sent.
            let remote_may_exist = if op.parts.is_empty() {
                op.state == S::DataUnknown
                    || (op.state == S::DataSending
                        && op
                            .transfer
                            .as_ref()
                            .is_some_and(|t| t.phase == TransferState::Sending))
            } else {
                op.part_in_flight().is_some()
            };
            if op.event.is_none() {
                state = S::Cancelled;
                let phase = if remote_may_exist {
                    TransferState::Unknown
                } else {
                    TransferState::Cancelled
                };
                tx.execute(
                    "UPDATE transfers SET phase=?2 WHERE operation_id=?1 AND direction='upload'",
                    params![id.as_bytes(), phase.as_str()],
                )?;
            } else {
                resume = op.resume_state;
                due = op.retry_due_ms;
                failure = op.failure;
            }
        }
        C::SendStopped => {
            require(
                op.state == S::Cancelled
                    && op
                        .transfer
                        .as_ref()
                        .is_some_and(|t| t.phase == TransferState::Unknown),
            )?;
            tx.execute(
                "UPDATE transfer_parts SET phase='pending',temp_message_id=NULL WHERE operation_id=?1 AND phase IN ('sending','unknown')",
                [id.as_bytes()],
            )?;
            tx.execute(
                "UPDATE transfers SET phase='cancelled',temp_message_id=NULL WHERE operation_id=?1 AND direction='upload'",
                [id.as_bytes()],
            )?;
        }
        C::SendHeld => {
            require(op.sends_data() && !op.cancel_requested)?;
            tx.execute(
                "UPDATE transfer_parts SET phase='pending',temp_message_id=NULL WHERE operation_id=?1 AND phase IN ('sending','unknown')",
                [id.as_bytes()],
            )?;
            tx.execute(
                "UPDATE transfers SET phase='preparing',temp_message_id=NULL WHERE operation_id=?1 AND direction='upload'",
                [id.as_bytes()],
            )?;
            state = S::DataSending;
            // Not a failure: it does not bring the last attempt closer.
            attempts = attempts.saturating_sub(1);
        }
    }
    let revision = op
        .revision
        .checked_add(1)
        .and_then(|r| i64::try_from(r).ok())
        .ok_or(CatalogError::InvalidTransition)?;
    let not_before = due
        .map(|ms| {
            std::time::UNIX_EPOCH
                .checked_add(std::time::Duration::from_millis(ms as u64))
                .and_then(Timestamp::from_system_time)
                .map(|t| t.as_str().to_owned())
                .ok_or(CatalogError::InvalidOptions)
        })
        .transpose()?;
    tx.execute("UPDATE operations SET state=?1,transition_revision=?2,resume_state=?3,retry_due_ms=?4,not_before=?5,last_error=?6,attempts=?7,cancel_requested=?8 WHERE vault_id=?9 AND operation_id=?10",params![state.as_str(),revision,resume.map(OperationState::as_str),due,not_before,failure.map(FailureCode::as_str),i64::try_from(attempts).map_err(|_|CatalogError::InvalidTransition)?,cancelled,vault.as_bytes(),id.as_bytes()])?;
    codec::load(tx, vault, id)
}
pub(crate) fn progress(conn: &mut Connection, update: ProgressUpdate) -> Result<(), CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let op = codec::load(&tx, update.vault_id, update.operation_id)?;
    if update.expected_revision != op.revision {
        return Err(CatalogError::OperationChanged);
    }
    require(op.state == OperationState::DataSending)?;
    let t = op.transfer.ok_or(CatalogError::Corrupt)?;
    require(
        update.bytes_done >= t.bytes_done && t.size.is_some_and(|total| update.bytes_done <= total),
    )?;
    tx.execute(
        "UPDATE transfers SET bytes_done=?1 WHERE operation_id=?2 AND direction='upload'",
        params![
            i64::try_from(update.bytes_done).map_err(|_| CatalogError::InvalidOptions)?,
            update.operation_id.as_bytes()
        ],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
