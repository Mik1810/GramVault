//! Content resolution for downloads (#17). This module never touches files:
//! the app verifies bytes and reports what it observed.
use crate::{
    CatalogError,
    queries::{self, RemoteAvailability},
};
use gramvault_domain::*;
use gramvault_protocol::scalars::{ChatId, MessageId, RemoteLocator, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCopy {
    pub locator: RemoteLocator,
    pub availability: RemoteAvailability,
}

/// One part of a file in parts (#87): joined in `index` order, the parts
/// are the file. Each has its own document, size and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartCopy {
    pub index: u16,
    pub size: u64,
    pub sha256: Hash256,
    pub stored: Option<(u64, Hash256)>,
    pub locator: RemoteLocator,
    pub availability: RemoteAvailability,
}

impl PartCopy {
    /// Bytes of the file before this part.
    pub fn offset(&self, parts: &[PartCopy]) -> u64 {
        parts
            .iter()
            .take_while(|p| p.index < self.index)
            .map(|p| p.size)
            .sum()
    }
}

/// Bytes a reader must obtain: identity, expected size and hash, and the
/// physical copies in the vault channel, most promising first. A file in
/// parts has no whole copy: its `parts` are all needed, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentRef {
    pub blob_id: BlobId,
    pub size: u64,
    pub sha256: Hash256,
    pub stored: Option<(u64, Hash256)>,
    pub copies: Vec<RemoteCopy>,
    pub parts: Vec<PartCopy>,
}

fn availability(text: &str) -> Result<RemoteAvailability, CatalogError> {
    Ok(match text {
        "available" => RemoteAvailability::Available,
        "unknown" => RemoteAvailability::Unknown,
        "inaccessible" => RemoteAvailability::Inaccessible,
        "missing" => RemoteAvailability::Missing,
        _ => return Err(CatalogError::Corrupt),
    })
}

fn availability_str(value: RemoteAvailability) -> &'static str {
    match value {
        RemoteAvailability::Available => "available",
        RemoteAvailability::Unknown => "unknown",
        RemoteAvailability::Inaccessible => "inaccessible",
        RemoteAvailability::Missing => "missing",
    }
}

fn unsigned(value: i64) -> Result<u64, CatalogError> {
    u64::try_from(value).map_err(|_| CatalogError::Corrupt)
}

fn blob(bytes: Vec<u8>) -> Result<BlobId, CatalogError> {
    Ok(BlobId::from_bytes(queries::bytes16(bytes)?)?)
}

fn stored(
    size: Option<i64>,
    hash: Option<Vec<u8>>,
    plain_size: u64,
) -> Result<Option<(u64, Hash256)>, CatalogError> {
    match (size, hash) {
        (None, None) => Ok(None),
        (Some(size), Some(hash)) if unsigned(size)? > plain_size => Ok(Some((
            unsigned(size)?,
            Hash256::from_bytes(hash.try_into().map_err(|_| CatalogError::Corrupt)?),
        ))),
        _ => Err(CatalogError::Corrupt),
    }
}

impl ContentRef {
    /// Whether the content can still be read as far as this PC knows: a whole
    /// copy, or every part, not found missing. `Unknown` counts: after a
    /// rebuild nothing has been checked yet.
    pub fn usable(&self) -> bool {
        let usable = |availability: RemoteAvailability| {
            matches!(
                availability,
                RemoteAvailability::Available | RemoteAvailability::Unknown
            )
        };
        if self.parts.is_empty() {
            self.copies.iter().any(|copy| usable(copy.availability))
        } else {
            self.parts.iter().all(|part| usable(part.availability))
        }
    }
}

/// Whether `blob` can be used again without sending its data (#115): known,
/// coherent and with a usable copy.
pub(crate) fn blob_usable(
    conn: &Connection,
    vault: VaultId,
    blob: BlobId,
) -> Result<bool, CatalogError> {
    match blob_content(conn, vault, blob) {
        Ok(content) => Ok(content.usable()),
        Err(CatalogError::NotFound | CatalogError::Corrupt) => Ok(false),
        Err(error) => Err(error),
    }
}

/// The content of one version of a file node, current or not; `NotFound`
/// when the version is not one of that node.
pub(crate) fn version_content(
    conn: &Connection,
    vault: VaultId,
    node: NodeId,
    version: VersionId,
) -> Result<ContentRef, CatalogError> {
    let id: Vec<u8> = conn
        .query_row(
            "SELECT blob_id FROM versions WHERE vault_id=?1 AND node_id=?2 AND version_id=?3",
            params![vault.as_bytes(), node.as_bytes(), version.as_bytes()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(CatalogError::NotFound)?;
    blob_content(conn, vault, blob(id)?)
}

/// The version a file has now; None for a folder or a node that is not there.
pub(crate) fn current_version(
    conn: &Connection,
    vault: VaultId,
    node: NodeId,
) -> Result<Option<VersionId>, CatalogError> {
    let id: Option<Option<Vec<u8>>> = conn
        .query_row(
            "SELECT current_version_id FROM nodes WHERE vault_id=?1 AND node_id=?2",
            params![vault.as_bytes(), node.as_bytes()],
            |r| r.get(0),
        )
        .optional()?;
    id.flatten()
        .map(|id| Ok(VersionId::from_bytes(queries::bytes16(id)?)?))
        .transpose()
}

/// One version of a file, for the list the user chooses from (#115).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileVersion {
    pub version: VersionId,
    pub current: bool,
    /// By the clock of the PC that added it: an indication, not an order.
    pub added_at: String,
    pub size: u64,
    /// It has the content the file has now: restoring it changes nothing.
    pub same_as_current: bool,
    /// See [`ContentRef::usable`].
    pub usable: bool,
}

/// The versions of a file: the current one first, then the latest added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileVersions {
    /// What a restore chosen from this list must still find.
    pub revision: Revision,
    pub versions: Vec<FileVersion>,
}

/// `NotFound` when `node` is not a file of the vault. To be read in one
/// transaction.
pub(crate) fn file_versions(
    conn: &Connection,
    vault: VaultId,
    node: NodeId,
) -> Result<FileVersions, CatalogError> {
    let file = queries::get_node(conn, vault, node)?
        .filter(|node| node.kind == NodeKind::File)
        .ok_or(CatalogError::NotFound)?;
    let mut statement = conn.prepare_cached(
        "SELECT v.version_id,v.blob_id,v.created_at,b.size,v.version_id=n.current_version_id,
                v.blob_id=(SELECT c.blob_id FROM versions c WHERE c.vault_id=n.vault_id AND c.version_id=n.current_version_id)
         FROM nodes n JOIN versions v ON v.vault_id=n.vault_id AND v.node_id=n.node_id
         JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
         WHERE n.vault_id=?1 AND n.node_id=?2
         ORDER BY 5 DESC,substr(v.created_at,1,19) DESC,rtrim(substr(v.created_at,20),'Z') DESC,v.version_id",
    )?;
    let mut rows = statement.query(params![vault.as_bytes(), node.as_bytes()])?;
    // A catalog only looked at, older than sealed content (schema 14), is not
    // asked: nothing can be restored or downloaded before it is migrated.
    let schema: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    // A content restored more than once is looked up once.
    let mut usable: HashMap<BlobId, bool> = HashMap::new();
    let mut versions = Vec::new();
    while let Some(row) = rows.next()? {
        let content = blob(row.get(1)?)?;
        let usable = match usable.get(&content) {
            Some(known) => *known,
            None => {
                let known = schema < 14 || blob_usable(conn, vault, content)?;
                usable.insert(content, known);
                known
            }
        };
        versions.push(FileVersion {
            version: VersionId::from_bytes(queries::bytes16(row.get(0)?)?)?,
            current: row.get(4)?,
            added_at: row.get(2)?,
            size: unsigned(row.get(3)?)?,
            same_as_current: row.get(5)?,
            usable,
        });
    }
    if versions.first().is_none_or(|version| !version.current) {
        return Err(CatalogError::Corrupt);
    }
    Ok(FileVersions {
        revision: file.revision,
        versions,
    })
}

/// Current version of an active or trashed file node.
pub(crate) fn node_content(
    conn: &Connection,
    vault: VaultId,
    node: NodeId,
) -> Result<ContentRef, CatalogError> {
    let id: Vec<u8> = conn
        .query_row(
            "SELECT v.blob_id FROM nodes n JOIN versions v ON v.vault_id=n.vault_id AND v.version_id=n.current_version_id WHERE n.vault_id=?1 AND n.node_id=?2 AND n.kind='file'",
            params![vault.as_bytes(), node.as_bytes()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(CatalogError::NotFound)?;
    blob_content(conn, vault, blob(id)?)
}

pub(crate) fn blob_content(
    conn: &Connection,
    vault: VaultId,
    blob_id: BlobId,
) -> Result<ContentRef, CatalogError> {
    let (sha256, size, stored_size, stored_hash) = conn
        .query_row(
            "SELECT sha256,size,stored_size,stored_sha256 FROM blobs WHERE vault_id=?1 AND blob_id=?2",
            params![vault.as_bytes(), blob_id.as_bytes()],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or(CatalogError::NotFound)?;
    let mut stmt = conn.prepare_cached(
        "SELECT r.chat_id,r.message_id,r.availability FROM remote_objects r JOIN vaults v ON v.vault_id=r.vault_id AND v.chat_id=r.chat_id WHERE r.vault_id=?1 AND r.blob_id=?2 ORDER BY CASE r.availability WHEN 'available' THEN 0 WHEN 'unknown' THEN 1 WHEN 'inaccessible' THEN 2 ELSE 3 END, r.message_id",
    )?;
    let mut rows = stmt.query(params![vault.as_bytes(), blob_id.as_bytes()])?;
    let mut copies = Vec::new();
    while let Some(row) = rows.next()? {
        copies.push(RemoteCopy {
            locator: RemoteLocator {
                chat_id: ChatId::new(row.get(0)?).ok_or(CatalogError::Corrupt)?,
                message_id: MessageId::new(row.get(1)?).ok_or(CatalogError::Corrupt)?,
            },
            availability: availability(&row.get::<_, String>(2)?)?,
        });
    }
    let mut stmt = conn.prepare_cached(
        "SELECT q.part_index,q.size,q.sha256,q.chat_id,q.message_id,q.availability,q.stored_size,q.stored_sha256 FROM blob_parts q JOIN vaults v ON v.vault_id=q.vault_id AND v.chat_id=q.chat_id WHERE q.vault_id=?1 AND q.blob_id=?2 ORDER BY q.part_index",
    )?;
    let mut rows = stmt.query(params![vault.as_bytes(), blob_id.as_bytes()])?;
    let mut parts = Vec::new();
    while let Some(row) = rows.next()? {
        let size = unsigned(row.get(1)?)?;
        parts.push(PartCopy {
            index: u16::try_from(row.get::<_, i64>(0)?).map_err(|_| CatalogError::Corrupt)?,
            size,
            sha256: Hash256::from_bytes(
                row.get::<_, Vec<u8>>(2)?
                    .try_into()
                    .map_err(|_| CatalogError::Corrupt)?,
            ),
            locator: RemoteLocator {
                chat_id: ChatId::new(row.get(3)?).ok_or(CatalogError::Corrupt)?,
                message_id: MessageId::new(row.get(4)?).ok_or(CatalogError::Corrupt)?,
            },
            availability: availability(&row.get::<_, String>(5)?)?,
            stored: stored(row.get(6)?, row.get(7)?, size)?,
        });
    }
    let size = unsigned(size)?;
    let stored = stored(stored_size, stored_hash, size)?;
    let encrypted = queries::recipient(conn, vault)?.is_some();
    if (parts.is_empty() && stored.is_some() != encrypted)
        || (!parts.is_empty()
            && (stored.is_some() || parts.iter().any(|part| part.stored.is_some() != encrypted)))
    {
        return Err(CatalogError::Corrupt);
    }
    // All parts, numbered from 1, adding up to the file.
    if !parts.is_empty()
        && (parts
            .iter()
            .enumerate()
            .any(|(i, p)| usize::from(p.index) != i + 1)
            || parts.iter().map(|p| p.size).sum::<u64>() != size)
    {
        return Err(CatalogError::Corrupt);
    }
    Ok(ContentRef {
        blob_id,
        size,
        sha256: Hash256::from_bytes(sha256.try_into().map_err(|_| CatalogError::Corrupt)?),
        stored,
        copies,
        parts,
    })
}

/// Records the observed state of one physical copy, a whole copy or (#87)
/// one part. Only a definitive answer should be recorded; a transient
/// failure leaves the previous state.
pub(crate) fn mark_remote(
    conn: &Connection,
    vault: VaultId,
    locator: RemoteLocator,
    state: RemoteAvailability,
    checked_at: &Timestamp,
) -> Result<(), CatalogError> {
    let values = params![
        availability_str(state),
        checked_at.as_str(),
        vault.as_bytes(),
        locator.chat_id.get(),
        locator.message_id.get()
    ];
    let mut changed = conn.execute(
        "UPDATE remote_objects SET availability=?1,last_checked_at=?2 WHERE vault_id=?3 AND chat_id=?4 AND message_id=?5",
        values,
    )?;
    if changed == 0 {
        changed = conn.execute(
            "UPDATE blob_parts SET availability=?1,last_checked_at=?2 WHERE vault_id=?3 AND chat_id=?4 AND message_id=?5",
            values,
        )?;
    }
    if changed == 0 {
        return Err(CatalogError::NotFound);
    }
    Ok(())
}

/// One physical copy to (re)check, with the size its document must have:
/// the blob's for a whole copy, the part's for a part (#87).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyToCheck {
    pub blob_id: BlobId,
    pub locator: RemoteLocator,
    pub size: u64,
    pub availability: RemoteAvailability,
}

/// Copies of the vault chat in `availability`, after a message cursor.
pub(crate) fn copies_to_check(
    conn: &Connection,
    vault: VaultId,
    availability_filter: RemoteAvailability,
    after_message: i64,
    limit: u16,
) -> Result<Vec<CopyToCheck>, CatalogError> {
    if !(1..=1000).contains(&limit) {
        return Err(CatalogError::InvalidOptions);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT c.blob_id,c.chat_id,c.message_id,c.size,c.availability FROM (
             SELECT r.vault_id,r.blob_id,r.chat_id,r.message_id,coalesce(b.stored_size,b.size) AS size,r.availability FROM remote_objects r
             JOIN blobs b ON b.vault_id=r.vault_id AND b.blob_id=r.blob_id
             UNION ALL
             SELECT q.vault_id,q.blob_id,q.chat_id,q.message_id,coalesce(q.stored_size,q.size),q.availability FROM blob_parts q
         ) c
         JOIN vaults v ON v.vault_id=c.vault_id AND v.chat_id=c.chat_id
         WHERE c.vault_id=?1 AND c.availability=?2 AND c.message_id>?3 ORDER BY c.message_id LIMIT ?4",
    )?;
    let mut rows = stmt.query(params![
        vault.as_bytes(),
        availability_str(availability_filter),
        after_message,
        i64::from(limit)
    ])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(CopyToCheck {
            blob_id: blob(row.get(0)?)?,
            locator: RemoteLocator {
                chat_id: ChatId::new(row.get(1)?).ok_or(CatalogError::Corrupt)?,
                message_id: MessageId::new(row.get(2)?).ok_or(CatalogError::Corrupt)?,
            },
            size: unsigned(row.get(3)?)?,
            availability: availability(&row.get::<_, String>(4)?)?,
        });
    }
    Ok(items)
}

/// Records the extra physical copies of a blob left by a repeated data send
/// (#61): an observed data document of this vault whose operation already
/// has another data document registered as a copy of a blob is the same
/// bytes sent again (same operation, same blob in the marker). It becomes
/// one more copy of that blob, availability `unknown`: the copy check reads
/// its size, a download its SHA-256. Nothing logical changes and nothing is
/// deleted from the channel. Returns how many copies were added.
pub(crate) fn record_duplicate_copies(
    conn: &Connection,
    vault: VaultId,
) -> Result<u64, CatalogError> {
    let record = queries::vault(conn, vault)?;
    let added = conn.execute(
        "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability)
         SELECT o.vault_id, min(r.blob_id), o.chat_id, o.message_id, 'unknown'
         FROM observations o
         JOIN observations k ON k.vault_id=o.vault_id AND k.chat_id=o.chat_id
              AND k.marker_type='data' AND k.marker_operation_id=o.marker_operation_id
              AND k.message_id<>o.message_id
         JOIN remote_objects r ON r.vault_id=k.vault_id AND r.chat_id=k.chat_id AND r.message_id=k.message_id
         WHERE o.vault_id=?1 AND o.chat_id=?2 AND o.marker_type='data' AND o.marker_operation_id IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM remote_objects x
                          WHERE x.vault_id=o.vault_id AND x.chat_id=o.chat_id AND x.message_id=o.message_id)
           AND NOT EXISTS(SELECT 1 FROM blob_parts q
                          WHERE q.vault_id=o.vault_id AND q.chat_id=o.chat_id AND q.message_id=o.message_id)
         GROUP BY o.message_id
         HAVING count(DISTINCT r.blob_id)=1",
        params![vault.as_bytes(), record.chat_id],
    )?;
    Ok(added as u64)
}

/// Aggregate figures for the recovery report (#22).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryCounts {
    pub copies_available: u64,
    pub copies_unknown: u64,
    pub copies_missing: u64,
    pub copies_inaccessible: u64,
    pub blobs: u64,
    pub pending_operations: u64,
    /// Data documents observed whose operation is unknown or not applied.
    pub orphan_data: u64,
    pub unresolved_events: u64,
}

pub(crate) fn recovery_counts(
    conn: &Connection,
    vault: VaultId,
) -> Result<RecoveryCounts, CatalogError> {
    let record = queries::vault(conn, vault)?;
    let count = |sql: &str| -> Result<u64, CatalogError> {
        let value: i64 =
            conn.query_row(sql, params![vault.as_bytes(), record.chat_id], |r| r.get(0))?;
        unsigned(value)
    };
    // Whole copies and (#87) parts: each is one document to check.
    let copies = |state: &str| {
        count(&format!(
            "SELECT (SELECT count(*) FROM remote_objects WHERE vault_id=?1 AND chat_id=?2 AND availability='{state}')
                  + (SELECT count(*) FROM blob_parts WHERE vault_id=?1 AND chat_id=?2 AND availability='{state}')"
        ))
    };
    Ok(RecoveryCounts {
        copies_available: copies("available")?,
        copies_unknown: copies("unknown")?,
        copies_missing: copies("missing")?,
        copies_inaccessible: copies("inaccessible")?,
        blobs: count("SELECT count(*) FROM blobs WHERE vault_id=?1 AND ?2 IS NOT NULL")?,
        pending_operations: count(
            "SELECT count(*) FROM operations WHERE vault_id=?1 AND state NOT IN ('complete','failed','cancelled') AND ?2 IS NOT NULL",
        )?,
        orphan_data: count(
            "SELECT count(*) FROM observations o WHERE o.vault_id=?1 AND o.chat_id=?2 AND o.marker_type='data'
             AND NOT EXISTS(SELECT 1 FROM remote_objects r WHERE r.vault_id=o.vault_id AND r.chat_id=o.chat_id AND r.message_id=o.message_id)
             AND NOT EXISTS(SELECT 1 FROM blob_parts q WHERE q.vault_id=o.vault_id AND q.chat_id=o.chat_id AND q.message_id=o.message_id)
             AND NOT EXISTS(SELECT 1 FROM operations p WHERE p.vault_id=o.vault_id AND p.operation_id=o.marker_operation_id AND p.state NOT IN ('failed','cancelled'))
             AND NOT EXISTS(SELECT 1 FROM observations k JOIN blob_parts q ON q.vault_id=k.vault_id AND q.chat_id=k.chat_id AND q.message_id=k.message_id
                            WHERE k.vault_id=o.vault_id AND k.chat_id=o.chat_id AND k.marker_type='data' AND k.marker_operation_id=o.marker_operation_id)",
        )?,
        unresolved_events: count(
            "SELECT (SELECT count(*) FROM observations WHERE vault_id=?1 AND chat_id=?2 AND marker_type='event' AND validation_state='unvalidated')
                  + (SELECT count(*) FROM replay_candidates WHERE vault_id=?1)",
        )?,
    })
}

#[cfg(test)]
mod tests;
