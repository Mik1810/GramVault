//! Persistent history scan (#20). A page of observations and the new cursor
//! are written in one transaction, so a crash never skips a page. Messages
//! are observations, not catalog mutations: only validated events change the
//! authoritative tree, through the reducer.
use crate::{CatalogError, queries};
use gramvault_domain::{OperationId, VaultId};
use gramvault_protocol::scalars::{ChatId, MessageId, RemoteLocator};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerType {
    External,
    Invalid,
    Unknown,
    Bootstrap,
    Data,
    Event,
    CheckpointPart,
    Checkpoint,
    /// A key document of an encrypted archive (#90): its identity sealed
    /// with the password, `GV2 KEY`.
    Key,
}

impl MarkerType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::Invalid => "invalid",
            Self::Unknown => "unknown",
            Self::Bootstrap => "bootstrap",
            Self::Data => "data",
            Self::Event => "event",
            Self::CheckpointPart => "checkpoint_part",
            Self::Checkpoint => "checkpoint",
            Self::Key => "key",
        }
    }
    fn parse(text: &str) -> Result<Self, CatalogError> {
        Ok(match text {
            "external" => Self::External,
            "invalid" => Self::Invalid,
            "unknown" => Self::Unknown,
            "bootstrap" => Self::Bootstrap,
            "data" => Self::Data,
            "event" => Self::Event,
            "checkpoint_part" => Self::CheckpointPart,
            "checkpoint" => Self::Checkpoint,
            "key" => Self::Key,
            _ => return Err(CatalogError::Corrupt),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validation {
    Unvalidated,
    Valid,
    Invalid,
    UnknownProtocol,
    Conflict,
}

impl Validation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unvalidated => "unvalidated",
            Self::Valid => "valid",
            Self::Invalid => "invalid",
            Self::UnknownProtocol => "unknown_protocol",
            Self::Conflict => "conflict",
        }
    }
    fn parse(text: &str) -> Result<Self, CatalogError> {
        Ok(match text {
            "unvalidated" => Self::Unvalidated,
            "valid" => Self::Valid,
            "invalid" => Self::Invalid,
            "unknown_protocol" => Self::UnknownProtocol,
            "conflict" => Self::Conflict,
            _ => return Err(CatalogError::Corrupt),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub locator: RemoteLocator,
    pub marker: MarkerType,
    pub operation_id: Option<OperationId>,
    pub validation: Validation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanState {
    /// Newest message when the scan started; later messages are catch-up.
    pub upper: Option<MessageId>,
    /// Oldest message recorded so far; 0 before the first page.
    pub cursor: i64,
    pub generation: u64,
    pub complete: bool,
}

/// One page to record: observations plus the next cursor.
#[derive(Debug, Clone)]
pub struct ScanPage {
    pub vault_id: VaultId,
    pub generation: u64,
    pub observations: Vec<Observation>,
    /// Oldest message of the page; None when the page added nothing.
    pub cursor: Option<MessageId>,
    /// The API returned no older message: the accessible history is done.
    pub complete: bool,
}

const KIND: &str = "history";

pub(crate) fn state(conn: &Connection, vault: VaultId) -> Result<Option<ScanState>, CatalogError> {
    conn.query_row(
        "SELECT upper_message_id,cursor_message_id,scan_generation,complete FROM scan_state WHERE vault_id=?1 AND scan_kind=?2",
        params![vault.as_bytes(), KIND],
        |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, bool>(3)?,
            ))
        },
    )
    .optional()?
    .map(|(upper, cursor, generation, complete)| {
        Ok(ScanState {
            upper: upper.map(|u| MessageId::new(u).ok_or(CatalogError::Corrupt)).transpose()?,
            cursor,
            generation: u64::try_from(generation).map_err(|_| CatalogError::Corrupt)?,
            complete,
        })
    })
    .transpose()
}

/// Starts a new generation bounded by the newest message seen now. A
/// channel with no messages completes immediately.
pub(crate) fn begin(
    conn: &mut Connection,
    vault: VaultId,
    upper: Option<MessageId>,
) -> Result<ScanState, CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    queries::vault(&tx, vault)?;
    let generation = state(&tx, vault)?.map_or(1, |s| s.generation + 1);
    tx.execute(
        "INSERT INTO scan_state(vault_id,scan_kind,upper_message_id,cursor_message_id,scan_generation,complete) VALUES(?1,?2,?3,0,?4,?5)
         ON CONFLICT(vault_id,scan_kind) DO UPDATE SET upper_message_id=excluded.upper_message_id,cursor_message_id=0,scan_generation=excluded.scan_generation,complete=excluded.complete",
        params![
            vault.as_bytes(),
            KIND,
            upper.map(MessageId::get),
            i64::try_from(generation).map_err(|_| CatalogError::Corrupt)?,
            upper.is_none()
        ],
    )?;
    let started = state(&tx, vault)?.ok_or(CatalogError::Corrupt)?;
    tx.commit()?;
    Ok(started)
}

/// Records one page and advances the cursor atomically. The cursor only
/// moves to older messages and only within the current generation.
pub(crate) fn record_page(
    conn: &mut Connection,
    vault: VaultId,
    generation: u64,
    observations: &[Observation],
    cursor: Option<MessageId>,
    complete: bool,
) -> Result<ScanState, CatalogError> {
    if observations.len() > 1000 {
        return Err(CatalogError::InvalidOptions);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let record = queries::vault(&tx, vault)?;
    let current = state(&tx, vault)?.ok_or(CatalogError::NotFound)?;
    if current.generation != generation || current.complete {
        return Err(CatalogError::StaleCursor);
    }
    let upper = current.upper.map_or(0, MessageId::get);
    if let Some(next) = cursor {
        let bound = if current.cursor == 0 {
            upper + 1
        } else {
            current.cursor
        };
        if next.get() >= bound {
            return Err(CatalogError::InvalidCursor);
        }
    }
    {
        let mut insert = tx.prepare_cached(
            "INSERT OR IGNORE INTO observations(vault_id,chat_id,message_id,marker_type,marker_operation_id,validation_state) VALUES(?1,?2,?3,?4,?5,?6)",
        )?;
        for observation in observations {
            let id = observation.locator.message_id.get();
            if observation.locator.chat_id.get() != record.chat_id || id > upper {
                return Err(CatalogError::InvalidOptions);
            }
            insert.execute(params![
                vault.as_bytes(),
                record.chat_id,
                id,
                observation.marker.as_str(),
                observation.operation_id.map(OperationId::into_bytes),
                observation.validation.as_str()
            ])?;
        }
    }
    tx.execute(
        "UPDATE scan_state SET cursor_message_id=COALESCE(?3,cursor_message_id),complete=?4 WHERE vault_id=?1 AND scan_kind=?2",
        params![vault.as_bytes(), KIND, cursor.map(MessageId::get), complete],
    )?;
    let next = state(&tx, vault)?.ok_or(CatalogError::Corrupt)?;
    tx.commit()?;
    Ok(next)
}

fn observation(row: &rusqlite::Row<'_>) -> Result<Observation, CatalogError> {
    Ok(Observation {
        locator: RemoteLocator {
            chat_id: ChatId::new(row.get(0)?).ok_or(CatalogError::Corrupt)?,
            message_id: MessageId::new(row.get(1)?).ok_or(CatalogError::Corrupt)?,
        },
        marker: MarkerType::parse(&row.get::<_, String>(2)?)?,
        operation_id: row
            .get::<_, Option<Vec<u8>>>(3)?
            .map(|b| Ok::<_, CatalogError>(OperationId::from_bytes(queries::bytes16(b)?)?))
            .transpose()?,
        validation: Validation::parse(&row.get::<_, String>(4)?)?,
    })
}

/// Oldest first, after a message cursor: events are fetched in roughly
/// sequence order and stay indexed on disk instead of in memory.
pub(crate) fn list(
    conn: &Connection,
    vault: VaultId,
    marker: MarkerType,
    validation: Option<Validation>,
    after: i64,
    limit: u16,
) -> Result<Vec<Observation>, CatalogError> {
    if !(1..=1000).contains(&limit) {
        return Err(CatalogError::InvalidOptions);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT o.chat_id,o.message_id,o.marker_type,o.marker_operation_id,o.validation_state FROM observations o JOIN vaults v ON v.vault_id=o.vault_id AND v.chat_id=o.chat_id
         WHERE o.vault_id=?1 AND o.marker_type=?2 AND (?3 IS NULL OR o.validation_state=?3) AND o.message_id>?4 ORDER BY o.message_id LIMIT ?5",
    )?;
    let mut rows = stmt.query(params![
        vault.as_bytes(),
        marker.as_str(),
        validation.map(Validation::as_str),
        after,
        i64::from(limit)
    ])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(observation(row)?);
    }
    Ok(items)
}

/// How many observations of a kind (and state) the vault holds.
pub(crate) fn count(
    conn: &Connection,
    vault: VaultId,
    marker: MarkerType,
    validation: Option<Validation>,
) -> Result<u64, CatalogError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM observations o JOIN vaults v ON v.vault_id=o.vault_id AND v.chat_id=o.chat_id
         WHERE o.vault_id=?1 AND o.marker_type=?2 AND (?3 IS NULL OR o.validation_state=?3)",
        params![
            vault.as_bytes(),
            marker.as_str(),
            validation.map(Validation::as_str)
        ],
        |row| row.get(0),
    )?;
    u64::try_from(count).map_err(|_| CatalogError::Corrupt)
}

/// Marks as valid, without reading them, the event messages the registry
/// already holds: the same message of the vault's chat with the same
/// operation in its caption. A restored checkpoint records the message of
/// every event it covers, verified with the whole chain, so these documents
/// cannot change the catalog. Any other event message is still fetched and
/// checked by the reducer. Returns how many were marked.
pub(crate) fn settle_registered_events(
    conn: &Connection,
    vault: VaultId,
) -> Result<u64, CatalogError> {
    let changed = conn.execute(
        "UPDATE observations SET validation_state='valid'
         WHERE vault_id=?1 AND marker_type='event' AND validation_state='unvalidated'
           AND chat_id=(SELECT chat_id FROM vaults WHERE vault_id=?1)
           AND EXISTS(SELECT 1 FROM applied_events a WHERE a.vault_id=?1
             AND a.message_id=observations.message_id
             AND a.operation_id=observations.marker_operation_id)",
        params![vault.as_bytes()],
    )?;
    Ok(changed as u64)
}

pub(crate) fn set_validation(
    conn: &Connection,
    vault: VaultId,
    locator: RemoteLocator,
    validation: Validation,
) -> Result<(), CatalogError> {
    let changed = conn.execute(
        "UPDATE observations SET validation_state=?4 WHERE vault_id=?1 AND chat_id=?2 AND message_id=?3",
        params![
            vault.as_bytes(),
            locator.chat_id.get(),
            locator.message_id.get(),
            validation.as_str()
        ],
    )?;
    if changed == 0 {
        return Err(CatalogError::NotFound);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
