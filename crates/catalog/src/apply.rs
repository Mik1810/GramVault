//! The authoritative catalog transaction for a confirmed event.
pub(crate) mod fork;
mod materialize;
use crate::{
    CatalogError,
    queries::{self, SqlTreeView, VaultRecord},
    seal::{Codec, Keys},
};
use gramvault_domain::{commands::Command, errors::ReadOnlyReason, *};
use gramvault_protocol::{
    reducer::{self, Identity, Replay},
    scalars::{ChatId, MessageId, RemoteLocator, WireId},
    wire::ValidatedEvent,
};
pub(crate) use materialize::check_file_references;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

const MAX_CANDIDATES: i64 = 128;
const MAX_CANDIDATE_BYTES: i64 = 16 * 1024 * 1024;

/// Receipt supplied by a transport that has confirmed the server message, or
/// by discovery after fetching a known event document from the selected chat.
#[derive(Clone)]
pub struct ConfirmedEvent {
    pub remote: RemoteLocator,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied {
        seq: u64,
    },
    AlreadyApplied {
        seq: u64,
    },
    WaitingForGap {
        expected: u64,
        received: u64,
        buffered: bool,
    },
    Blocked {
        reason: ReadOnlyReason,
    },
    /// The event lost a fork, or is chained to one that did (STORAGE-03):
    /// it changes nothing and the catalog stays writable.
    SetAside {
        seq: u64,
    },
}

pub(crate) fn apply(
    conn: &mut Connection,
    keys: &Keys,
    vault: VaultId,
    document: ConfirmedEvent,
) -> Result<ApplyOutcome, CatalogError> {
    apply_inner(conn, keys, vault, document, false)
}

fn apply_inner(
    conn: &mut Connection,
    keys: &Keys,
    vault: VaultId,
    document: ConfirmedEvent,
    fault: bool,
) -> Result<ApplyOutcome, CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let record = queries::vault(&tx, vault)?;
    let result = apply_in(&tx, keys.codec(&record)?, &record, document)?;
    if fault {
        return Err(CatalogError::Worker);
    }
    tx.commit()?;
    Ok(result)
}

pub(crate) fn resume(
    conn: &mut Connection,
    keys: &Keys,
    vault: VaultId,
) -> Result<Option<ApplyOutcome>, CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let record = queries::vault(&tx, vault)?;
    let codec = keys.codec(&record)?;
    let Ok(next) = i64::try_from(record.head_seq + 1) else {
        return Ok(None);
    };
    let candidate = tx
        .query_row(
            "SELECT message_id,event_bytes FROM replay_candidates WHERE vault_id=?1 AND seq=?2",
            params![vault.as_bytes(), next],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    let result = candidate
        .map(|(message_id, bytes)| {
            let remote = RemoteLocator {
                chat_id: ChatId::new(record.chat_id).ok_or(CatalogError::Corrupt)?,
                message_id: MessageId::new(message_id).ok_or(CatalogError::Corrupt)?,
            };
            apply_in(&tx, codec, &record, ConfirmedEvent { remote, bytes })
        })
        .transpose()?;
    tx.commit()?;
    Ok(result)
}

fn hard_block(reason: Option<ReadOnlyReason>) -> Option<ReadOnlyReason> {
    reason.filter(|r| {
        matches!(
            r,
            ReadOnlyReason::UnknownProtocol
                | ReadOnlyReason::EventFork
                | ReadOnlyReason::WriterMismatch
        )
    })
}

fn block(
    conn: &Connection,
    record: &VaultRecord,
    reason: ReadOnlyReason,
) -> Result<ApplyOutcome, CatalogError> {
    let reason = hard_block(record.read_only).unwrap_or(reason);
    if record.read_only != Some(reason) {
        let code = match reason {
            ReadOnlyReason::UnknownProtocol => "unknown_protocol",
            ReadOnlyReason::WriterMismatch => "writer_mismatch",
            ReadOnlyReason::EventFork => "event_fork",
            _ => return Err(CatalogError::Corrupt),
        };
        conn.execute(
            "UPDATE vaults SET read_only_reason=?1 WHERE vault_id=?2",
            params![code, record.vault_id.as_bytes()],
        )?;
    }
    Ok(ApplyOutcome::Blocked { reason })
}

fn apply_in(
    conn: &Connection,
    codec: Codec<'_>,
    record: &VaultRecord,
    document: ConfirmedEvent,
) -> Result<ApplyOutcome, CatalogError> {
    if document.remote.chat_id.get() != record.chat_id {
        return Err(CatalogError::InvalidEvent);
    }
    // Protocol 1 in clear, or sealed with the archive key (#90).
    let event = match codec.parse(&document.bytes) {
        Ok(event) => event,
        Err(error) if error.is_unknown_protocol() => {
            let plaintext = codec
                .plaintext(&document.bytes)
                .ok_or(CatalogError::InvalidEvent)?;
            let (vault, writer) =
                reducer::unsupported_scope(&plaintext).map_err(|_| CatalogError::InvalidEvent)?;
            if vault != record.vault_id.into() {
                return Err(CatalogError::InvalidEvent);
            }
            let reason = if writer == record.writer_id.into() {
                ReadOnlyReason::UnknownProtocol
            } else {
                ReadOnlyReason::WriterMismatch
            };
            return block(conn, record, reason);
        }
        Err(_) => return Err(CatalogError::InvalidEvent),
    };
    if event.event.vault_id != record.vault_id.into() {
        return Err(CatalogError::InvalidEvent);
    }
    if event.event.writer_id != record.writer_id.into() {
        return block(conn, record, ReadOnlyReason::WriterMismatch);
    }
    let identity = Identity::from(&event);
    let message = document.remote.message_id.get();
    // STORAGE-03: an event set aside after a fork stays aside, and so does
    // every event chained to one, before any gap or conflict is looked at.
    if fork::is_set_aside(conn, record.vault_id, identity.hash)? {
        return Ok(ApplyOutcome::SetAside { seq: identity.seq });
    }
    let open = hard_block(record.read_only).is_none();
    if open && fork::is_set_aside(conn, record.vault_id, identity.previous)? {
        return fork::follow(conn, record, &event, message);
    }
    let decision = reducer::decide(
        record.head_seq,
        record.head_hash.into(),
        identity,
        &registry(conn, record.vault_id, identity, message)?,
    );
    match decision {
        Replay::AlreadyApplied => return Ok(ApplyOutcome::AlreadyApplied { seq: identity.seq }),
        Replay::Conflict => {
            if open && let Some(outcome) = fork::sibling(conn, record, &event, message)? {
                return Ok(outcome);
            }
            return block(conn, record, ReadOnlyReason::EventFork);
        }
        _ => {}
    }
    if let Some(reason) = hard_block(record.read_only) {
        return Ok(ApplyOutcome::Blocked { reason });
    }
    let ids = params![
        record.vault_id.as_bytes(),
        identity.seq as i64,
        identity.event_id.as_uuid().as_bytes(),
        identity.operation_id.as_uuid().as_bytes(),
        message,
        identity.hash.as_bytes()
    ];
    let candidate_conflict:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM replay_candidates WHERE vault_id=?1 AND (seq=?2 OR event_id=?3 OR operation_id=?4 OR message_id=?5) AND event_hash<>?6)",ids,|r|r.get(0))?;
    if candidate_conflict {
        return block(conn, record, ReadOnlyReason::EventFork);
    }
    let local = match match_outbox(conn, record.vault_id, &event, message)? {
        Local::Conflict => {
            // Another PC's event took the seq of an own operation not applied yet.
            if matches!(decision, Replay::Apply)
                && let Some(outcome) = fork::against_outbox(conn, record, &event, message)?
            {
                return Ok(outcome);
            }
            return block(conn, record, ReadOnlyReason::EventFork);
        }
        local => local,
    };
    if let Replay::Gap { expected } = decision {
        return remember_gap(conn, record, &event, message, expected);
    }

    let action = match reducer::action_from_event(&event) {
        Ok(action) => action,
        Err(_) => return block(conn, record, ReadOnlyReason::EventFork),
    };
    let command = Command {
        operation_id: identity.operation_id.into(),
        vault_id: record.vault_id,
        action,
    };
    let mut context = record.context();
    // A missing prefix or lack of send rights does not invalidate confirmed
    // inbound events. Permanent replay blocks were handled above.
    context.read_only = None;
    let validated = match gramvault_domain::commands::validate(
        &command,
        &SqlTreeView::new(conn, record.vault_id),
        &context,
    ) {
        Ok(validated) => validated,
        Err(DomainError::CatalogUnavailable) => return Err(DomainError::CatalogUnavailable.into()),
        Err(_) => return block(conn, record, ReadOnlyReason::EventFork),
    };
    let canonical_message = match local {
        Local::Frozen(id) => id,
        Local::None => message,
        Local::Conflict => unreachable!(),
    };
    if canonical_message != message {
        let previously_applied = registry(conn, record.vault_id, identity, canonical_message)?;
        let other_candidate:bool=conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM replay_candidates WHERE vault_id=?1 AND message_id=?2 AND event_hash<>?3)",
            params![record.vault_id.as_bytes(),canonical_message,identity.hash.as_bytes()],|r|r.get(0),
        )?;
        if !previously_applied.is_empty() || other_candidate {
            return block(conn, record, ReadOnlyReason::EventFork);
        }
    }
    if !materialize::check_file_references(conn, record, &event, canonical_message)?
        || (canonical_message != message
            && !materialize::check_file_references(conn, record, &event, message)?)
    {
        return block(conn, record, ReadOnlyReason::EventFork);
    }
    materialize::write(conn, &event, &validated)?;

    let message = canonical_message;
    let vault = record.vault_id;
    conn.execute("INSERT INTO applied_events(vault_id,seq,event_id,operation_id,event_hash,prev_hash,message_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![vault.as_bytes(),identity.seq as i64,identity.event_id.as_uuid().as_bytes(),identity.operation_id.as_uuid().as_bytes(),identity.hash.as_bytes(),identity.previous.as_bytes(),message])?;
    conn.execute(
        "DELETE FROM replay_candidates WHERE vault_id=?1 AND seq=?2",
        params![vault.as_bytes(), identity.seq as i64],
    )?;
    conn.execute("UPDATE vaults SET head_seq=?2, head_hash=?3, read_only_reason=CASE WHEN read_only_reason='event_gap' AND replay_target_seq<=?2 THEN NULL ELSE read_only_reason END WHERE vault_id=?1",params![vault.as_bytes(),identity.seq as i64,identity.hash.as_bytes()])?;
    if matches!(local, Local::Frozen(_)) {
        let operation = identity.operation_id.as_uuid().as_bytes();
        // Only the local immutable outbox has a validated data-send receipt.
        // Inbound events alone say where the data should be, not if it is accessible.
        conn.execute("UPDATE remote_objects SET availability='available' WHERE vault_id=?1 AND chat_id=?2 AND message_id=(SELECT final_message_id FROM transfers WHERE operation_id=?3 AND direction='upload' AND phase='complete')", params![vault.as_bytes(), record.chat_id, operation])?;
        conn.execute(
            "UPDATE outbox SET state='applied',final_message_id=?2 WHERE operation_id=?1",
            params![operation, message],
        )?;
        conn.execute("UPDATE operations SET state='complete',transition_revision=transition_revision+1,resume_state=NULL,retry_due_ms=NULL,not_before=NULL,last_error=NULL WHERE operation_id=?1",[operation])?;
    }
    Ok(ApplyOutcome::Applied { seq: identity.seq })
}

fn registry(
    conn: &Connection,
    vault: VaultId,
    event: Identity,
    message: i64,
) -> Result<Vec<Identity>, CatalogError> {
    // Separate indexed lookups avoid a vault-wide scan from the OR predicate.
    let mut stmt=conn.prepare_cached("SELECT seq,event_id,operation_id,event_hash,prev_hash FROM applied_events WHERE vault_id=?1 AND seq=?2 UNION SELECT seq,event_id,operation_id,event_hash,prev_hash FROM applied_events WHERE vault_id=?1 AND event_id=?3 UNION SELECT seq,event_id,operation_id,event_hash,prev_hash FROM applied_events WHERE vault_id=?1 AND operation_id=?4 UNION SELECT seq,event_id,operation_id,event_hash,prev_hash FROM applied_events WHERE vault_id=?1 AND message_id=?5 LIMIT 5")?;
    let mut rows = stmt.query(params![
        vault.as_bytes(),
        event.seq as i64,
        event.event_id.as_uuid().as_bytes(),
        event.operation_id.as_uuid().as_bytes(),
        message
    ])?;
    let mut matched = Vec::new();
    while let Some(r) = rows.next()? {
        let id = |i| -> Result<WireId, CatalogError> {
            Ok(EventId::from_bytes(queries::bytes16(r.get(i)?)?)?.into())
        };
        let hash = |i| -> Result<gramvault_protocol::Hash256, CatalogError> {
            Ok(gramvault_protocol::Hash256::from_bytes(
                r.get::<_, Vec<u8>>(i)?
                    .try_into()
                    .map_err(|_| CatalogError::Corrupt)?,
            ))
        };
        matched.push(Identity {
            seq: u64::try_from(r.get::<_, i64>(0)?).map_err(|_| CatalogError::Corrupt)?,
            event_id: id(1)?,
            operation_id: id(2)?,
            hash: hash(3)?,
            previous: hash(4)?,
        });
    }
    Ok(matched)
}

enum Local {
    None,
    Frozen(i64),
    Conflict,
}
fn match_outbox(
    conn: &Connection,
    vault: VaultId,
    event: &ValidatedEvent,
    message: i64,
) -> Result<Local, CatalogError> {
    let i = Identity::from(event);
    let mut stmt=conn.prepare_cached("WITH hits(id) AS (SELECT operation_id FROM outbox WHERE vault_id=?1 AND seq=?2 UNION SELECT operation_id FROM outbox WHERE vault_id=?1 AND event_id=?3 UNION SELECT operation_id FROM outbox WHERE vault_id=?1 AND operation_id=?4 UNION SELECT operation_id FROM outbox WHERE vault_id=?1 AND final_message_id=?5 LIMIT 2) SELECT o.operation_id,o.event_bytes,o.final_message_id FROM hits JOIN outbox o ON o.operation_id=hits.id")?;
    let mut rows = stmt.query(params![
        vault.as_bytes(),
        i.seq as i64,
        i.event_id.as_uuid().as_bytes(),
        i.operation_id.as_uuid().as_bytes(),
        message
    ])?;
    if let Some(row) = rows.next()? {
        let id: Vec<u8> = row.get(0)?;
        let bytes: Vec<u8> = row.get(1)?;
        let final_id: Option<i64> = row.get(2)?;
        if id.as_slice() != i.operation_id.as_uuid().as_bytes()
            || bytes != event.bytes
            || rows.next()?.is_some()
        {
            return Ok(Local::Conflict);
        }
        return Ok(Local::Frozen(final_id.unwrap_or(message)));
    }
    let local: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM operations WHERE vault_id=?1 AND operation_id=?2)",
        params![vault.as_bytes(), i.operation_id.as_uuid().as_bytes()],
        |r| r.get(0),
    )?;
    Ok(if local { Local::Conflict } else { Local::None })
}

fn remember_gap(
    conn: &Connection,
    record: &VaultRecord,
    event: &ValidatedEvent,
    message: i64,
    expected: u64,
) -> Result<ApplyOutcome, CatalogError> {
    let i = Identity::from(event);
    let vault = record.vault_id;
    conn.execute("UPDATE vaults SET replay_target_seq=max(replay_target_seq,?2), read_only_reason=coalesce(read_only_reason,'event_gap') WHERE vault_id=?1 AND (replay_target_seq<?2 OR read_only_reason IS NULL)",params![vault.as_bytes(),i.seq as i64])?;
    let (count,bytes):(i64,i64)=conn.query_row("SELECT count(*),coalesce(sum(length(event_bytes)),0) FROM replay_candidates WHERE vault_id=?1",[vault.as_bytes()],|r|Ok((r.get(0)?,r.get(1)?)))?;
    if count < MAX_CANDIDATES && bytes + event.bytes.len() as i64 <= MAX_CANDIDATE_BYTES {
        conn.execute("INSERT INTO replay_candidates(vault_id,seq,event_id,operation_id,message_id,event_hash,event_bytes) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(vault_id,seq) DO NOTHING",params![vault.as_bytes(),i.seq as i64,i.event_id.as_uuid().as_bytes(),i.operation_id.as_uuid().as_bytes(),message,i.hash.as_bytes(),event.bytes])?;
    }
    let buffered: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM replay_candidates WHERE vault_id=?1 AND seq=?2)",
        params![vault.as_bytes(), i.seq as i64],
        |r| r.get(0),
    )?;
    Ok(ApplyOutcome::WaitingForGap {
        expected,
        received: i.seq,
        buffered,
    })
}

#[cfg(test)]
mod tests;
