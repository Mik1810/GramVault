//! Results of the archive checks (#124): the catalog itself, the presence of
//! every document on the channel, and the bytes of every document. A file
//! counts with all its versions, in the trash too.
use crate::{
    CatalogError,
    queries::{self, RemoteAvailability},
};
use gramvault_domain::{Hash256, VaultId};
use gramvault_protocol::scalars::{ChatId, MessageId, RemoteLocator, Timestamp};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

/// Names listed for each kind of problem; the count is always whole.
const NAMES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    Catalog,
    Presence,
    Content,
}

impl CheckKind {
    fn text(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Presence => "presence",
            Self::Content => "content",
        }
    }
}

/// One document of the channel, with the size and SHA-256 its bytes must
/// have (the sealed ones in an encrypted archive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDocument {
    pub locator: RemoteLocator,
    pub size: u64,
    pub sha256: Hash256,
    pub availability: RemoteAvailability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckRun {
    pub since: String,
    /// None for a content check begun and not finished.
    pub finished_at: Option<String>,
    /// The same moment in Unix seconds.
    pub finished_unix: Option<i64>,
    pub files: u64,
    #[serde(skip)]
    pub unchecked: u64,
    pub detail: String,
    #[serde(skip)]
    pub through: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FileNames {
    pub count: u64,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckStatus {
    pub files: u64,
    /// What a whole content check downloads.
    pub bytes: u64,
    pub catalog: Option<CheckRun>,
    pub presence: Option<CheckRun>,
    pub missing: FileNames,
    /// Files the last presence check could not ask about.
    pub presence_unchecked: u64,
    pub content: Option<CheckRun>,
    pub verified: u64,
    pub damaged: FileNames,
    pub content_unchecked: u64,
    pub content_unchecked_bytes: u64,
}

/// Every document a kept version needs. `?1` is the vault.
const DOCUMENTS: &str = "used(blob_id) AS MATERIALIZED (SELECT DISTINCT blob_id FROM versions WHERE vault_id=?1),
 docs(blob_id,chat_id,message_id,size,sha256,availability,checked,part) AS MATERIALIZED (
  SELECT r.blob_id,r.chat_id,r.message_id,coalesce(b.stored_size,b.size),coalesce(b.stored_sha256,b.sha256),r.availability,r.last_checked_at,0
   FROM remote_objects r JOIN blobs b ON b.vault_id=r.vault_id AND b.blob_id=r.blob_id
   JOIN vaults v ON v.vault_id=r.vault_id AND v.chat_id=r.chat_id
   WHERE r.vault_id=?1 AND r.blob_id IN (SELECT blob_id FROM used)
  UNION ALL
  SELECT q.blob_id,q.chat_id,q.message_id,coalesce(q.stored_size,q.size),coalesce(q.stored_sha256,q.sha256),q.availability,q.last_checked_at,1
   FROM blob_parts q JOIN vaults v ON v.vault_id=q.vault_id AND v.chat_id=q.chat_id
   WHERE q.vault_id=?1 AND q.blob_id IN (SELECT blob_id FROM used))";

fn unsigned(value: i64) -> Result<u64, CatalogError> {
    u64::try_from(value).map_err(|_| CatalogError::Corrupt)
}

/// Documents after a message and up to `through`, oldest or newest first. With
/// `unverified_since` only those not known to be missing whose bytes were not
/// compared since then. Each table is read in order from one end, so a page
/// costs the same in an archive of any size.
pub(crate) fn documents(
    conn: &Connection,
    vault: VaultId,
    after_message: i64,
    through: i64,
    unverified_since: Option<&str>,
    newest_first: bool,
    limit: u16,
) -> Result<Vec<StoredDocument>, CatalogError> {
    let order = if newest_first { "DESC" } else { "ASC" };
    let branch = |table: &str, size: &str, sha256: &str| {
        format!(
            "SELECT * FROM (SELECT d.chat_id,d.message_id,{size},{sha256},d.availability
              FROM {table} d JOIN blobs b ON b.vault_id=d.vault_id AND b.blob_id=d.blob_id
              WHERE d.vault_id=?1 AND d.chat_id=(SELECT chat_id FROM vaults WHERE vault_id=?1)
               AND d.message_id>?2 AND d.message_id<=?5
               AND EXISTS(SELECT 1 FROM versions v WHERE v.vault_id=?1 AND v.blob_id=d.blob_id)
               AND (?3 IS NULL OR (d.availability<>'missing' AND NOT EXISTS(SELECT 1 FROM content_checks c
                WHERE c.vault_id=?1 AND c.chat_id=d.chat_id AND c.message_id=d.message_id AND c.checked_at>=?3)))
              ORDER BY d.message_id {order} LIMIT ?4)"
        )
    };
    let mut statement = conn.prepare_cached(&format!(
        "{} UNION ALL {} ORDER BY 2 {order} LIMIT ?4",
        branch(
            "remote_objects",
            "coalesce(b.stored_size,b.size)",
            "coalesce(b.stored_sha256,b.sha256)"
        ),
        branch(
            "blob_parts",
            "coalesce(d.stored_size,d.size)",
            "coalesce(d.stored_sha256,d.sha256)"
        ),
    ))?;
    let mut rows = statement.query(params![
        vault.as_bytes(),
        after_message,
        unverified_since,
        i64::from(limit),
        through
    ])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(StoredDocument {
            locator: RemoteLocator {
                chat_id: ChatId::new(row.get(0)?).ok_or(CatalogError::Corrupt)?,
                message_id: MessageId::new(row.get(1)?).ok_or(CatalogError::Corrupt)?,
            },
            size: unsigned(row.get(2)?)?,
            sha256: Hash256::from_bytes(
                row.get::<_, Vec<u8>>(3)?
                    .try_into()
                    .map_err(|_| CatalogError::Corrupt)?,
            ),
            availability: match row.get::<_, String>(4)?.as_str() {
                "available" => RemoteAvailability::Available,
                "unknown" => RemoteAvailability::Unknown,
                "inaccessible" => RemoteAvailability::Inaccessible,
                "missing" => RemoteAvailability::Missing,
                _ => return Err(CatalogError::Corrupt),
            },
        });
    }
    Ok(found)
}

/// Notes documents just seen on the channel; their availability stays.
pub(crate) fn mark_seen(
    conn: &mut Connection,
    vault: VaultId,
    documents: &[RemoteLocator],
    at: &Timestamp,
) -> Result<(), CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for table in ["remote_objects", "blob_parts"] {
        let mut statement = tx.prepare_cached(&format!(
            "UPDATE {table} SET last_checked_at=?1 WHERE vault_id=?2 AND chat_id=?3 AND message_id=?4"
        ))?;
        for locator in documents {
            statement.execute(params![
                at.as_str(),
                vault.as_bytes(),
                locator.chat_id.get(),
                locator.message_id.get()
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// The newest document the archive knows of; 0 without any.
pub(crate) fn newest(conn: &Connection, vault: VaultId) -> Result<i64, CatalogError> {
    Ok(conn.query_row(
        &format!("WITH {DOCUMENTS} SELECT coalesce(max(message_id),0) FROM docs"),
        [vault.as_bytes()],
        |r| r.get(0),
    )?)
}

pub(crate) fn record_content(
    conn: &Connection,
    vault: VaultId,
    locator: RemoteLocator,
    damaged: bool,
    at: &Timestamp,
) -> Result<(), CatalogError> {
    // Never before the run it belongs to, even if the clock went back.
    conn.execute(
        "INSERT INTO content_checks(vault_id,chat_id,message_id,damaged,checked_at) VALUES(?1,?2,?3,?4,
          max(?5,coalesce((SELECT since FROM check_runs WHERE vault_id=?1 AND kind='content'),?5)))
         ON CONFLICT(vault_id,chat_id,message_id) DO UPDATE SET damaged=excluded.damaged,checked_at=excluded.checked_at",
        params![
            vault.as_bytes(),
            locator.chat_id.get(),
            locator.message_id.get(),
            damaged,
            at.as_str()
        ],
    )?;
    Ok(())
}

/// Begins a run. Nothing looked at before counts for it, not even in this same
/// second or by a clock set back. Only a content run is written down now, to go
/// on when stopped: the others leave the earlier result until they end.
pub(crate) fn begin_run(
    conn: &mut Connection,
    vault: VaultId,
    kind: CheckKind,
    at: &Timestamp,
) -> Result<(), CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if kind == CheckKind::Content {
        tx.execute(
            "INSERT INTO check_runs(vault_id,kind,since) VALUES(?1,'content',?2)
             ON CONFLICT(vault_id,kind) DO UPDATE SET since=excluded.since,finished_at=NULL",
            params![vault.as_bytes(), at.as_str()],
        )?;
    }
    let earlier: &[&str] = match kind {
        CheckKind::Catalog => &[],
        CheckKind::Presence => &[
            "UPDATE remote_objects SET last_checked_at=NULL WHERE vault_id=?1 AND last_checked_at>=?2",
            "UPDATE blob_parts SET last_checked_at=NULL WHERE vault_id=?1 AND last_checked_at>=?2",
        ],
        CheckKind::Content => {
            &["UPDATE content_checks SET checked_at='' WHERE vault_id=?1 AND checked_at>=?2"]
        }
    };
    for sql in earlier {
        tx.execute(sql, params![vault.as_bytes(), at.as_str()])?;
    }
    tx.commit()?;
    Ok(())
}

/// Ends a run begun at `since` over the documents up to `through`.
pub(crate) fn finish_run(
    conn: &mut Connection,
    vault: VaultId,
    kind: CheckKind,
    since: &str,
    through: i64,
    at: &Timestamp,
    detail: &str,
) -> Result<(), CatalogError> {
    let conn = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    conn.execute(
        "INSERT INTO check_runs(vault_id,kind,since,through,finished_at,detail) VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(vault_id,kind) DO UPDATE SET since=excluded.since,through=excluded.through,finished_at=excluded.finished_at,detail=excluded.detail",
        params![vault.as_bytes(), kind.text(), since, through, at.as_str(), detail],
    )?;
    if kind == CheckKind::Presence {
        // What it saw, kept as it was: files added later are not in it.
        let unchecked = left_out(&conn, vault)?;
        let files: i64 = conn.query_row(
            &format!(
                "WITH {DOCUMENTS},{LOST}
                 SELECT count(DISTINCT v.node_id) FROM versions v
                 WHERE v.vault_id=?1 AND (v.blob_id IN (SELECT blob_id FROM docs WHERE message_id<=?2)
                  OR EXISTS(SELECT 1 FROM blobs b WHERE b.vault_id=?1 AND b.blob_id=v.blob_id AND b.size=0))
                  AND v.node_id NOT IN (SELECT node_id FROM versions WHERE vault_id=?1 AND blob_id IN (SELECT blob_id FROM lost))"
            ),
            params![vault.as_bytes(), through],
            |r| r.get(0),
        )?;
        let seen = unsigned(files)?.saturating_sub(unchecked);
        conn.execute(
            "UPDATE check_runs SET files=?2,unchecked=?3 WHERE vault_id=?1 AND kind='presence'",
            params![vault.as_bytes(), seen as i64, unchecked as i64],
        )?;
    }
    conn.commit()?;
    Ok(())
}

pub(crate) fn run(
    conn: &Connection,
    vault: VaultId,
    kind: CheckKind,
) -> Result<Option<CheckRun>, CatalogError> {
    Ok(conn
        .query_row(
            "SELECT since,finished_at,CAST(strftime('%s',finished_at) AS INTEGER),files,detail,through,unchecked
             FROM check_runs WHERE vault_id=?1 AND kind=?2",
            params![vault.as_bytes(), kind.text()],
            |r| {
                Ok(CheckRun {
                    since: r.get(0)?,
                    finished_at: r.get(1)?,
                    finished_unix: r.get(2)?,
                    files: r.get::<_, i64>(3)?.unsigned_abs(),
                    detail: r.get(4)?,
                    through: r.get(5)?,
                    unchecked: r.get::<_, i64>(6)?.unsigned_abs(),
                })
            },
        )
        .optional()?)
}

/// Contents confirmed gone: every whole copy missing, or one part. A copy
/// that is there but could not be read is not among them. An empty file
/// needs none.
const LOST: &str = "lost(blob_id) AS MATERIALIZED (
  SELECT u.blob_id FROM used u JOIN blobs b ON b.vault_id=?1 AND b.blob_id=u.blob_id WHERE b.size>0 AND (
   u.blob_id NOT IN (SELECT blob_id FROM docs WHERE availability<>'missing')
   OR u.blob_id IN (SELECT blob_id FROM docs WHERE part=1 AND availability='missing')))";

/// The files with a version among the contents `blobs` selects.
fn names(
    conn: &Connection,
    vault: VaultId,
    with: &str,
    blobs: &str,
) -> Result<FileNames, CatalogError> {
    let files = format!(
        "WITH {DOCUMENTS},{LOST}{with}
         SELECT DISTINCT n.node_id,n.name FROM versions v
         JOIN nodes n ON n.vault_id=v.vault_id AND n.node_id=v.node_id
         WHERE v.vault_id=?1 AND v.blob_id IN ({blobs})"
    );
    let count: i64 = conn.query_row(
        &format!("SELECT count(*) FROM ({files})"),
        [vault.as_bytes()],
        |r| r.get(0),
    )?;
    let names = conn
        .prepare(&format!("{files} ORDER BY n.name LIMIT {NAMES}"))?
        .query_map([vault.as_bytes()], |r| r.get::<_, String>(1))?
        .collect::<Result<_, _>>()?;
    Ok(FileNames {
        count: unsigned(count)?,
        names,
    })
}

/// Files the presence run just ended could not ask about.
fn left_out(conn: &Connection, vault: VaultId) -> Result<u64, CatalogError> {
    let unchecked: i64 = conn.query_row(
        &format!(
            "WITH {DOCUMENTS},{LOST}
             SELECT count(DISTINCT v.node_id) FROM versions v
             WHERE v.vault_id=?1
              AND v.blob_id IN (SELECT d.blob_id FROM docs d JOIN check_runs k ON k.vault_id=?1 AND k.kind='presence'
                WHERE d.message_id<=k.through AND (d.checked IS NULL OR d.checked<k.since))
              AND v.node_id NOT IN (SELECT node_id FROM versions WHERE vault_id=?1 AND blob_id IN (SELECT blob_id FROM lost))"
        ),
        [vault.as_bytes()],
        |r| r.get(0),
    )?;
    unsigned(unchecked)
}

/// Everything the card shows; reads only.
pub(crate) fn status(conn: &mut Connection, vault: VaultId) -> Result<CheckStatus, CatalogError> {
    let tx = conn.transaction()?;
    queries::vault(&tx, vault)?;
    let missing = names(&tx, vault, "", "SELECT blob_id FROM lost")?;
    let presence = run(&tx, vault, CheckKind::Presence)?;
    // A whole copy is enough for a content; of one in parts all are needed.
    const STATES: &str = ",
     looked(blob_id,part,size,ok,damaged) AS MATERIALIZED (
      SELECT d.blob_id,d.part,d.size,coalesce(c.damaged=0 AND c.checked_at>=(SELECT since FROM check_runs WHERE vault_id=?1 AND kind='content'),0),coalesce(c.damaged,0)
      FROM docs d LEFT JOIN content_checks c ON c.vault_id=?1 AND c.chat_id=d.chat_id AND c.message_id=d.message_id
      WHERE d.availability<>'missing' AND d.blob_id NOT IN (SELECT blob_id FROM lost)),
     good(blob_id) AS MATERIALIZED (SELECT blob_id FROM looked GROUP BY blob_id HAVING CASE WHEN max(part)=1 THEN min(ok) ELSE max(ok) END),
     bad(blob_id) AS MATERIALIZED (SELECT blob_id FROM looked WHERE blob_id NOT IN (SELECT blob_id FROM good) GROUP BY blob_id HAVING max(damaged))";
    let damaged = names(&tx, vault, STATES, "SELECT blob_id FROM bad")?;
    let (files, bytes, verified, unchecked, unchecked_bytes) = tx.query_row(
        &format!(
            "WITH {DOCUMENTS},{LOST}{STATES},
             open(blob_id) AS MATERIALIZED (SELECT blob_id FROM looked EXCEPT SELECT blob_id FROM good EXCEPT SELECT blob_id FROM bad),
             file(node_id,state) AS MATERIALIZED (
              SELECT node_id,max(CASE WHEN blob_id IN (SELECT blob_id FROM lost) THEN 3 WHEN blob_id IN (SELECT blob_id FROM bad) THEN 2
                WHEN blob_id IN (SELECT blob_id FROM open) THEN 1 ELSE 0 END) FROM versions WHERE vault_id=?1 GROUP BY node_id)
             SELECT (SELECT count(*) FROM file),(SELECT coalesce(sum(size),0) FROM looked),
              (SELECT count(*) FROM file WHERE state=0),(SELECT count(*) FROM file WHERE state=1),
              (SELECT coalesce(sum(size),0) FROM looked WHERE ok=0 AND blob_id IN (SELECT blob_id FROM open))"
        ),
        [vault.as_bytes()],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        },
    )?;
    Ok(CheckStatus {
        files: unsigned(files)?,
        bytes: unsigned(bytes)?,
        catalog: run(&tx, vault, CheckKind::Catalog)?,
        presence_unchecked: presence.as_ref().map_or(0, |run| run.unchecked),
        presence,
        missing,
        content: run(&tx, vault, CheckKind::Content)?,
        verified: unsigned(verified)?,
        damaged,
        content_unchecked: unsigned(unchecked)?,
        content_unchecked_bytes: unsigned(unchecked_bytes)?,
    })
}

#[cfg(test)]
mod tests;
