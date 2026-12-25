//! STORAGE-03, phase 2: a catalog that lost a fork realigns by rebuilding
//! from the channel. Before that, this module counts the operations still
//! queued (for the window, which cancels them with the realignment) and
//! collects every operation of this PC that the rebuilt catalog will not
//! have: those whose event went to the channel on the branch set aside, and
//! those cancelled from the queue. The rebuilt catalog keeps them, so they
//! can be made again later.
use crate::CatalogError;
use gramvault_domain::{OperationId, VaultId};
use rusqlite::{Connection, params};

/// An operation of this PC left out by a realignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub operation_id: OperationId,
    /// The operation's kind, as stored (`dir_create`, `node_rename`, …).
    pub kind: String,
    /// The operation's intention, as stored, to make it again.
    pub payload_json: String,
    /// Its event went to the channel, on the branch set aside; otherwise it
    /// was still queued and is cancelled by the realignment.
    pub sent: bool,
    pub event_bytes: Option<Vec<u8>>,
}

/// Operations not sent yet (no event frozen) and not finished, by kind.
pub(crate) fn queued_by_kind(
    conn: &Connection,
    vault: VaultId,
) -> Result<Vec<(String, u64)>, CatalogError> {
    let mut stmt = conn.prepare_cached(
        "SELECT CASE WHEN o.kind='file_version_add' AND json_extract(o.payload_json,'$.data.kind')='none'
                THEN 'file_version_restore' ELSE o.kind END AS shown,COUNT(*)
         FROM operations o WHERE o.vault_id=?1
           AND o.state NOT IN ('complete','failed','cancelled')
           AND NOT EXISTS(SELECT 1 FROM outbox x WHERE x.operation_id=o.operation_id)
         GROUP BY shown ORDER BY shown",
    )?;
    let rows = stmt.query_map([vault.as_bytes()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    rows.map(|row| {
        let (kind, count) = row?;
        Ok((
            kind,
            u64::try_from(count).map_err(|_| CatalogError::Corrupt)?,
        ))
    })
    .collect()
}

/// The operations of this PC that a rebuild from the channel leaves out:
/// those with an event at or after the first fork it lost, and those still
/// queued. Empty when this catalog did not lose a fork.
pub(crate) fn collect(conn: &Connection, vault: VaultId) -> Result<Vec<LeftOut>, CatalogError> {
    let fork: Option<i64> = conn.query_row(
        "SELECT MIN(seq) FROM forks WHERE vault_id=?1 AND lost=1",
        [vault.as_bytes()],
        |r| r.get(0),
    )?;
    let Some(fork) = fork else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare_cached(
        "SELECT o.operation_id,o.kind,o.payload_json,x.event_bytes FROM operations o
           LEFT JOIN outbox x ON x.operation_id=o.operation_id
         WHERE o.vault_id=?1 AND (
           (x.operation_id IS NOT NULL AND x.seq>=?2)
           OR (x.operation_id IS NULL AND o.state NOT IN ('complete','failed','cancelled')))
         ORDER BY o.created_at,o.operation_id",
    )?;
    let rows = stmt.query_map(params![vault.as_bytes(), fork], |r| {
        Ok((
            r.get::<_, Vec<u8>>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<Vec<u8>>>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (id, kind, payload_json, event_bytes) = row?;
        Ok(LeftOut {
            operation_id: OperationId::from_bytes(crate::queries::bytes16(id)?)?,
            kind,
            payload_json,
            sent: event_bytes.is_some(),
            event_bytes,
        })
    })
    .collect()
}

/// Keeps `left` in a rebuilt catalog; an operation already kept stays.
pub(crate) fn record(
    conn: &mut Connection,
    vault: VaultId,
    left: &[LeftOut],
    at: &str,
) -> Result<(), CatalogError> {
    let tx = conn.transaction()?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT OR IGNORE INTO left_out(vault_id,operation_id,kind,payload_json,sent,event_bytes,left_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        )?;
        for item in left {
            insert.execute(params![
                vault.as_bytes(),
                item.operation_id.as_uuid().as_bytes(),
                item.kind,
                item.payload_json,
                item.sent,
                item.event_bytes,
                at
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// One change left out, as the window lists it (phase 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOutEntry {
    pub operation_id: OperationId,
    pub kind: String,
    pub payload_json: String,
    pub sent: bool,
    pub left_at: String,
}

/// What a realignment left out and can still be made again, oldest first.
/// `applied` lists the operations dropped because the rebuilt catalog has
/// their event: it should never happen (their event is on the branch set
/// aside), so the caller writes it in the trace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LeftOutList {
    pub entries: Vec<LeftOutEntry>,
    pub applied: Vec<OperationId>,
    /// Forgotten a week after the realignment: their staged copies can go.
    pub expired: Vec<OperationId>,
}

/// The changes left out, minus those whose operation the rebuilt catalog
/// applied (removed from the table, and reported in `applied`).
pub(crate) fn list(conn: &mut Connection, vault: VaultId) -> Result<LeftOutList, CatalogError> {
    let tx = conn.transaction()?;
    let mut out = LeftOutList::default();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT l.operation_id,l.kind,l.payload_json,l.sent,l.left_at,
                    EXISTS(SELECT 1 FROM applied_events a WHERE a.vault_id=l.vault_id AND a.operation_id=l.operation_id)
               FROM left_out l LEFT JOIN operations o ON o.operation_id=l.operation_id
              WHERE l.vault_id=?1 ORDER BY COALESCE(o.created_at,l.left_at),l.left_at,l.rowid",
        )?;
        let rows = stmt.query_map([vault.as_bytes()], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, bool>(5)?,
            ))
        })?;
        for row in rows {
            let (id, kind, payload_json, sent, left_at, applied) = row?;
            let operation_id = OperationId::from_bytes(crate::queries::bytes16(id)?)?;
            if applied {
                out.applied.push(operation_id);
            } else {
                out.entries.push(LeftOutEntry {
                    operation_id,
                    kind,
                    payload_json,
                    sent,
                    left_at,
                });
            }
        }
    }
    remove_in(&tx, vault, &out.applied)?;
    tx.commit()?;
    Ok(out)
}

fn remove_in(
    conn: &Connection,
    vault: VaultId,
    operations: &[OperationId],
) -> Result<u64, CatalogError> {
    let mut delete =
        conn.prepare_cached("DELETE FROM left_out WHERE vault_id=?1 AND operation_id=?2")?;
    let mut removed = 0;
    for id in operations {
        removed += delete.execute(params![vault.as_bytes(), id.as_uuid().as_bytes()])? as u64;
    }
    Ok(removed)
}

/// Forgets changes made again (or given up); returns how many were removed.
pub(crate) fn remove(
    conn: &mut Connection,
    vault: VaultId,
    operations: &[OperationId],
) -> Result<u64, CatalogError> {
    let tx = conn.transaction()?;
    let removed = remove_in(&tx, vault, operations)?;
    tx.commit()?;
    Ok(removed)
}

/// Forgets the changes left out before `before` (an RFC 3339 instant, like
/// `left_at`): the list stays for a week, then goes. Returns them.
pub(crate) fn expire(
    conn: &mut Connection,
    vault: VaultId,
    before: &str,
) -> Result<Vec<OperationId>, CatalogError> {
    let tx = conn.transaction()?;
    let expired = {
        let mut stmt = tx.prepare_cached(
            "SELECT operation_id FROM left_out WHERE vault_id=?1 AND left_at<?2 ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![vault.as_bytes(), before], |r| {
            r.get::<_, Vec<u8>>(0)
        })?;
        rows.map(|row| Ok(OperationId::from_bytes(crate::queries::bytes16(row?)?)?))
            .collect::<Result<Vec<_>, CatalogError>>()?
    };
    remove_in(&tx, vault, &expired)?;
    tx.commit()?;
    Ok(expired)
}

/// How many operations of this PC a realignment left out.
pub(crate) fn count(conn: &Connection, vault: VaultId) -> Result<u64, CatalogError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM left_out WHERE vault_id=?1",
        [vault.as_bytes()],
        |r| r.get(0),
    )?;
    u64::try_from(count).map_err(|_| CatalogError::Corrupt)
}

#[cfg(test)]
mod tests;
