//! STORAGE-03: a fork is two sibling events, the same seq chained to the
//! same previous event. The one whose message reached the channel first
//! wins; the other is set aside with every event chained to it, and the
//! catalog stays writable. When the branch this catalog applied, or one of
//! its own operations, is the one set aside, this PC lost the fork: the
//! catalog stays read-only (`event_fork`) and the fork is recorded as lost,
//! until it realigns by rebuilding from the channel. The decision uses
//! message ids and verified hashes only, never the caption.
use super::{ApplyOutcome, block};
use crate::{CatalogError, queries::VaultRecord};
use gramvault_domain::{VaultId, errors::ReadOnlyReason};
use gramvault_protocol::{reducer::Identity, wire::ValidatedEvent};
use rusqlite::{Connection, OptionalExtension, params};

/// True when `hash` is an event set aside.
pub(super) fn is_set_aside(
    conn: &Connection,
    vault: VaultId,
    hash: gramvault_protocol::Hash256,
) -> Result<bool, CatalogError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM fork_set_aside WHERE vault_id=?1 AND event_hash=?2)",
        params![vault.as_bytes(), hash.as_bytes()],
        |r| r.get(0),
    )?)
}

/// True when the operation of `identity` is one of this PC's own: only its
/// id counts, not the seq it may share with another PC's event.
fn own(conn: &Connection, vault: VaultId, identity: Identity) -> Result<bool, CatalogError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM operations WHERE vault_id=?1 AND operation_id=?2)",
        params![vault.as_bytes(), identity.operation_id.as_uuid().as_bytes()],
        |r| r.get(0),
    )?)
}

/// True when this catalog lost a fork and must realign.
pub(crate) fn lost(conn: &Connection, vault: VaultId) -> Result<bool, CatalogError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM forks WHERE vault_id=?1 AND lost=1)",
        [vault.as_bytes()],
        |r| r.get(0),
    )?)
}

fn set_aside(
    conn: &Connection,
    vault: VaultId,
    identity: Identity,
    message: i64,
) -> Result<ApplyOutcome, CatalogError> {
    conn.execute(
        "INSERT OR IGNORE INTO fork_set_aside(vault_id,event_hash,seq,message_id,operation_id) VALUES(?1,?2,?3,?4,?5)",
        params![
            vault.as_bytes(),
            identity.hash.as_bytes(),
            i64::try_from(identity.seq).map_err(|_| CatalogError::Corrupt)?,
            message,
            identity.operation_id.as_uuid().as_bytes()
        ],
    )?;
    // A buffered copy waiting for a gap would collide with the branch kept.
    conn.execute(
        "DELETE FROM replay_candidates WHERE vault_id=?1 AND event_hash=?2",
        params![vault.as_bytes(), identity.hash.as_bytes()],
    )?;
    Ok(ApplyOutcome::SetAside { seq: identity.seq })
}

fn record(
    conn: &Connection,
    vault: VaultId,
    seq: u64,
    kept_message: i64,
    lost: bool,
) -> Result<(), CatalogError> {
    conn.execute(
        "INSERT INTO forks(vault_id,seq,kept_message_id,lost) VALUES(?1,?2,?3,?4)
         ON CONFLICT(vault_id,seq) DO UPDATE SET lost=MAX(lost,excluded.lost),kept_message_id=MIN(kept_message_id,excluded.kept_message_id)",
        params![
            vault.as_bytes(),
            i64::try_from(seq).map_err(|_| CatalogError::Corrupt)?,
            kept_message,
            lost
        ],
    )?;
    Ok(())
}

/// This PC lost the fork at `seq`: read-only until it realigns.
fn lose(
    conn: &Connection,
    record_row: &VaultRecord,
    seq: u64,
    kept_message: i64,
) -> Result<ApplyOutcome, CatalogError> {
    record(conn, record_row.vault_id, seq, kept_message, true)?;
    block(conn, record_row, ReadOnlyReason::EventFork)
}

/// `event` is chained to an event set aside: it belongs to the branch set
/// aside too, unless it is one of this PC's own operations.
pub(super) fn follow(
    conn: &Connection,
    record_row: &VaultRecord,
    event: &ValidatedEvent,
    message: i64,
) -> Result<ApplyOutcome, CatalogError> {
    let identity = Identity::from(event);
    if !own(conn, record_row.vault_id, identity)? {
        return set_aside(conn, record_row.vault_id, identity, message);
    }
    // This PC wrote on the branch set aside.
    conn.execute(
        "UPDATE forks SET lost=1 WHERE vault_id=?1",
        [record_row.vault_id.as_bytes()],
    )?;
    block(conn, record_row, ReadOnlyReason::EventFork)
}

/// `event` conflicts with an applied event of the same seq. When the two
/// are siblings the earlier message wins; anything else is not a fork the
/// rule decides (None: the caller blocks as before).
pub(super) fn sibling(
    conn: &Connection,
    record_row: &VaultRecord,
    event: &ValidatedEvent,
    message: i64,
) -> Result<Option<ApplyOutcome>, CatalogError> {
    let identity = Identity::from(event);
    let applied = conn
        .query_row(
            "SELECT prev_hash,event_hash,message_id FROM applied_events WHERE vault_id=?1 AND seq=?2",
            params![
                record_row.vault_id.as_bytes(),
                i64::try_from(identity.seq).map_err(|_| CatalogError::Corrupt)?
            ],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((previous, hash, kept)) = applied else {
        return Ok(None);
    };
    if previous.as_slice() != identity.previous.as_bytes()
        || hash.as_slice() == identity.hash.as_bytes()
        || kept == message
    {
        return Ok(None);
    }
    if message < kept {
        // The applied event reached the channel later: this branch loses.
        return lose(conn, record_row, identity.seq, message).map(Some);
    }
    if own(conn, record_row.vault_id, identity)? {
        // One of this PC's own operations reached the channel later.
        return lose(conn, record_row, identity.seq, kept).map(Some);
    }
    record(conn, record_row.vault_id, identity.seq, kept, false)?;
    set_aside(conn, record_row.vault_id, identity, message).map(Some)
}

/// `event` takes the seq this PC's outbox already froze for one of its own
/// operations, not applied yet. When the two are siblings the earlier
/// message wins: the other PC's event is set aside if this PC's own event is
/// known to have reached the channel first; otherwise this PC lost.
pub(super) fn against_outbox(
    conn: &Connection,
    record_row: &VaultRecord,
    event: &ValidatedEvent,
    message: i64,
) -> Result<Option<ApplyOutcome>, CatalogError> {
    let identity = Identity::from(event);
    if own(conn, record_row.vault_id, identity)? {
        return Ok(None);
    }
    let own = conn
        .query_row(
            "SELECT prev_hash,event_hash,final_message_id FROM outbox WHERE vault_id=?1 AND seq=?2",
            params![
                record_row.vault_id.as_bytes(),
                i64::try_from(identity.seq).map_err(|_| CatalogError::Corrupt)?
            ],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((previous, hash, own_message)) = own else {
        return Ok(None);
    };
    if previous.as_slice() != identity.previous.as_bytes()
        || hash.as_slice() == identity.hash.as_bytes()
    {
        return Ok(None);
    }
    match own_message {
        Some(own) if own < message => {
            record(conn, record_row.vault_id, identity.seq, own, false)?;
            set_aside(conn, record_row.vault_id, identity, message).map(Some)
        }
        // Not known to be on the channel before it: the other PC wins.
        _ => lose(conn, record_row, identity.seq, message).map(Some),
    }
}
