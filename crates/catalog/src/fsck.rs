//! Local check of a vault's catalog and the space its files take (FEAT-02).
//! Read-only: nothing is repaired, the report says what is wrong. Remote
//! copies are judged by what the catalog recorded; the channel check
//! (reconcile) is what reads the channel.
use crate::{CatalogError, migrations};
use gramvault_domain::{BlobId, Hash256, NodeId, VaultId};
use rusqlite::{Connection, OptionalExtension, params};

/// Examples kept for each kind of problem.
pub const EXAMPLES: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Data may be lost or the catalog contradicts itself.
    Error,
    /// Worth knowing; nothing is lost.
    Warning,
}

/// One kind of problem: how many and a few examples (names when they are
/// files or folders, identifiers otherwise).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub code: &'static str,
    pub severity: Severity,
    pub count: u64,
    pub examples: Vec<String>,
}

/// A verified cached copy, for the caller to compare with the file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedBlob {
    pub blob_id: BlobId,
    /// Relative to the vault's cache folder.
    pub path: String,
    pub size: u64,
    pub sha256: Hash256,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub head_seq: u64,
    pub folders: u64,
    pub files: u64,
    pub versions: u64,
    pub contents: u64,
    pub events: u64,
    pub findings: Vec<Finding>,
    pub cached: Vec<CachedBlob>,
}

/// A number of items and the bytes they take.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Amount {
    pub count: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargeFile {
    pub node_id: NodeId,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceReport {
    /// Files outside the trash, and the size of their current versions.
    pub files: Amount,
    /// The distinct contents of those files: `files.bytes - contents.bytes`
    /// is what deduplication saves.
    pub contents: Amount,
    /// Files in the trash, and the bytes only they use.
    pub trash: Amount,
    /// Versions kept besides the current ones, and the bytes only they use.
    pub old_versions: Amount,
    /// Contents that no version uses any more.
    pub unused: Amount,
    /// Documents recorded on the channel and not missing, copies included,
    /// at their stored size (sealed size in an encrypted archive).
    pub channel_bytes: u64,
    /// Verified copies in the local cache.
    pub cache: Amount,
    pub cache_pinned: u64,
    pub largest: Vec<LargeFile>,
}

fn unsigned(value: i64) -> Result<u64, CatalogError> {
    u64::try_from(value).map_err(|_| CatalogError::Corrupt)
}

/// Both reports need the columns of the current schema.
fn current_schema(conn: &Connection) -> Result<(), CatalogError> {
    let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != migrations::SCHEMA_VERSION {
        return Err(CatalogError::MigrationHistory);
    }
    Ok(())
}

/// Nodes reached from the root by parent links, with their depth.
const REACH: &str = "WITH RECURSIVE reach(id,depth) AS (
   SELECT root_id,0 FROM vaults WHERE vault_id=?1
   UNION ALL SELECT n.node_id,reach.depth+1 FROM nodes n JOIN reach ON n.vault_id=?1 AND n.parent_id=reach.id
   WHERE reach.depth<512)";

/// Current version of every file, and whether it is outside the trash: a
/// file is in the trash when it or one of its folders was trashed.
const CURRENT: &str = "WITH RECURSIVE active(id) AS (
   SELECT root_id FROM vaults WHERE vault_id=?1
   UNION ALL SELECT n.node_id FROM nodes n JOIN active a ON n.vault_id=?1 AND n.parent_id=a.id AND n.deleted_at IS NULL),
 current(node,blob,live) AS (
   SELECT n.node_id,v.blob_id,n.node_id IN (SELECT id FROM active) FROM nodes n
   JOIN versions v ON v.vault_id=n.vault_id AND v.version_id=n.current_version_id
   WHERE n.vault_id=?1 AND n.kind='file')";

const NODE_LABEL: &str = "coalesce(n.name,lower(hex(n.node_id)))";

/// A blob with at least one usable copy: a whole document not missing, or
/// all its parts recorded and none missing.
const HAS_COPY: &str = "(EXISTS(SELECT 1 FROM remote_objects r WHERE r.vault_id=b.vault_id AND r.blob_id=b.blob_id AND r.availability<>'missing')
   OR (EXISTS(SELECT 1 FROM blob_parts q WHERE q.vault_id=b.vault_id AND q.blob_id=b.blob_id)
       AND NOT EXISTS(SELECT 1 FROM blob_parts q WHERE q.vault_id=b.vault_id AND q.blob_id=b.blob_id AND q.availability='missing')))";

/// Counts the rows of `sql`, which selects a `label` column, and keeps a few.
fn collect(
    conn: &Connection,
    vault: &[u8],
    code: &'static str,
    severity: Severity,
    sql: &str,
) -> Result<Option<Finding>, CatalogError> {
    let count: i64 = conn.query_row(&format!("SELECT count(*) FROM ({sql})"), [vault], |r| {
        r.get(0)
    })?;
    if count == 0 {
        return Ok(None);
    }
    let mut statement = conn.prepare(&format!("SELECT label FROM ({sql}) LIMIT {EXAMPLES}"))?;
    let examples = statement
        .query_map([vault], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    Ok(Some(Finding {
        code,
        severity,
        count: unsigned(count)?,
        examples,
    }))
}

fn sqlite_findings(conn: &Connection) -> Result<Vec<Finding>, CatalogError> {
    let mut findings = Vec::new();
    let mut statement = conn.prepare("PRAGMA integrity_check")?;
    let messages: Vec<String> = statement
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if messages.first().map(String::as_str) != Some("ok") {
        findings.push(Finding {
            code: "sqlite_integrity",
            severity: Severity::Error,
            count: messages.len() as u64,
            examples: messages.into_iter().take(EXAMPLES).collect(),
        });
    }
    let mut statement =
        conn.prepare("SELECT \"table\"||' → '||parent FROM pragma_foreign_key_check")?;
    let broken: Vec<String> = statement
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if !broken.is_empty() {
        findings.push(Finding {
            code: "foreign_keys",
            severity: Severity::Error,
            count: broken.len() as u64,
            examples: broken.into_iter().take(EXAMPLES).collect(),
        });
    }
    Ok(findings)
}

/// Applied events follow one another by sequence and hash, and the last one
/// is the head. The history may start after a checkpoint.
fn history_findings(
    conn: &Connection,
    vault: &[u8],
    head_seq: u64,
    head_hash: &[u8],
) -> Result<(u64, Vec<Finding>), CatalogError> {
    let mut statement = conn.prepare(
        "SELECT seq,event_hash,prev_hash FROM applied_events WHERE vault_id=?1 ORDER BY seq",
    )?;
    let mut rows = statement.query([vault])?;
    let (mut events, mut breaks) = (0_u64, Vec::new());
    let mut first: Option<(u64, Vec<u8>)> = None;
    let mut last: Option<(u64, Vec<u8>)> = None;
    while let Some(row) = rows.next()? {
        let seq = unsigned(row.get(0)?)?;
        let (hash, prev): (Vec<u8>, Vec<u8>) = (row.get(1)?, row.get(2)?);
        match &last {
            Some((before, _)) if seq != before + 1 => breaks.push(format!("{before} → {seq}")),
            Some((_, before)) if prev != *before => breaks.push(seq.to_string()),
            Some(_) => {}
            None => first = Some((seq, prev)),
        }
        last = Some((seq, hash));
        events += 1;
    }
    let mut findings = Vec::new();
    if !breaks.is_empty() {
        findings.push(Finding {
            code: "event_chain",
            severity: Severity::Error,
            count: breaks.len() as u64,
            examples: breaks.into_iter().take(EXAMPLES).collect(),
        });
    }
    let checkpoint = |seq: u64, hash: &[u8]| -> Result<bool, CatalogError> {
        Ok(conn
            .query_row(
                "SELECT 1 FROM checkpoints WHERE vault_id=?1 AND seq=?2 AND head_hash=?3",
                params![vault, seq as i64, hash],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    };
    match (&first, &last) {
        (Some((start, prev)), Some((end, hash))) => {
            if *end != head_seq || hash.as_slice() != head_hash {
                findings.push(Finding {
                    code: "head_mismatch",
                    severity: Severity::Error,
                    count: 1,
                    examples: vec![format!("{end} / {head_seq}")],
                });
            }
            if *start > 1 && !checkpoint(start - 1, prev)? {
                findings.push(Finding {
                    code: "history_start",
                    severity: Severity::Warning,
                    count: 1,
                    examples: vec![start.to_string()],
                });
            }
        }
        _ if head_seq > 0 && !checkpoint(head_seq, head_hash)? => findings.push(Finding {
            code: "history_start",
            severity: Severity::Warning,
            count: 1,
            examples: vec![(head_seq + 1).to_string()],
        }),
        _ => {}
    }
    Ok((events, findings))
}

pub(crate) fn check(conn: &Connection, vault_id: VaultId) -> Result<CheckReport, CatalogError> {
    current_schema(conn)?;
    let record = crate::queries::vault(conn, vault_id)?;
    let vault = vault_id.as_bytes().as_slice();
    let count = |sql: &str| -> Result<u64, CatalogError> {
        unsigned(conn.query_row(sql, [vault], |r| r.get(0))?)
    };
    let mut findings = sqlite_findings(conn)?;
    let checks: [(&'static str, Severity, String); 10] = [
        (
            "root",
            Severity::Error,
            "SELECT lower(hex(v.root_id)) AS label FROM vaults v LEFT JOIN nodes n ON n.vault_id=v.vault_id AND n.node_id=v.root_id
             WHERE v.vault_id=?1 AND (n.node_id IS NULL OR n.parent_id IS NOT NULL OR n.kind<>'dir' OR n.deleted_at IS NOT NULL)".into(),
        ),
        (
            "parent_not_folder",
            Severity::Error,
            format!("SELECT {NODE_LABEL} AS label FROM nodes n JOIN nodes p ON p.vault_id=n.vault_id AND p.node_id=n.parent_id
             WHERE n.vault_id=?1 AND p.kind<>'dir'"),
        ),
        (
            "unreachable",
            Severity::Error,
            format!("{REACH} SELECT {NODE_LABEL} AS label FROM nodes n WHERE n.vault_id=?1 AND n.node_id NOT IN (SELECT id FROM reach)"),
        ),
        (
            "file_without_version",
            Severity::Error,
            format!("SELECT {NODE_LABEL} AS label FROM nodes n WHERE n.vault_id=?1 AND n.kind='file'
             AND NOT EXISTS(SELECT 1 FROM versions v WHERE v.vault_id=n.vault_id AND v.node_id=n.node_id AND v.version_id=n.current_version_id)"),
        ),
        (
            "parts_numbering",
            Severity::Error,
            "SELECT lower(hex(blob_id)) AS label FROM blob_parts WHERE vault_id=?1 GROUP BY blob_id
             HAVING min(part_index)<>1 OR max(part_index)<>count(*)".into(),
        ),
        (
            "parts_size",
            Severity::Error,
            "SELECT lower(hex(b.blob_id)) AS label FROM blobs b
             JOIN (SELECT blob_id,sum(size) AS total FROM blob_parts WHERE vault_id=?1 GROUP BY blob_id) q ON q.blob_id=b.blob_id
             WHERE b.vault_id=?1 AND q.total<>b.size".into(),
        ),
        // Empty files need no document: nothing is lost without one.
        (
            "file_without_copy",
            Severity::Error,
            format!("SELECT {NODE_LABEL} AS label FROM nodes n
             JOIN versions v ON v.vault_id=n.vault_id AND v.version_id=n.current_version_id
             JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
             WHERE n.vault_id=?1 AND n.kind='file' AND b.size>0 AND NOT {HAS_COPY}"),
        ),
        (
            "version_without_copy",
            Severity::Warning,
            format!("SELECT {NODE_LABEL} AS label FROM versions v
             JOIN nodes n ON n.vault_id=v.vault_id AND n.node_id=v.node_id
             JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
             WHERE v.vault_id=?1 AND v.version_id IS NOT n.current_version_id AND b.size>0 AND NOT {HAS_COPY}"),
        ),
        (
            "cache_record",
            Severity::Warning,
            "SELECT lower(hex(c.blob_id)) AS label FROM cache_entries c JOIN blobs b ON b.vault_id=c.vault_id AND b.blob_id=c.blob_id
             WHERE c.vault_id=?1 AND c.state='verified' AND c.size<>b.size".into(),
        ),
        (
            "read_only",
            Severity::Warning,
            "SELECT read_only_reason AS label FROM vaults WHERE vault_id=?1 AND read_only_reason IS NOT NULL".into(),
        ),
    ];
    for (code, severity, sql) in &checks {
        findings.extend(collect(conn, vault, code, *severity, sql)?);
    }
    let (events, history) =
        history_findings(conn, vault, record.head_seq, record.head_hash.as_bytes())?;
    findings.extend(history);
    let mut statement = conn.prepare(
        "SELECT c.blob_id,c.path,b.size,b.sha256 FROM cache_entries c
         JOIN blobs b ON b.vault_id=c.vault_id AND b.blob_id=c.blob_id
         WHERE c.vault_id=?1 AND c.state='verified' ORDER BY c.path",
    )?;
    let cached = statement
        .query_map([vault], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        })?
        .map(|row| {
            let (blob, path, size, sha) = row?;
            Ok(CachedBlob {
                blob_id: BlobId::from_bytes(crate::queries::bytes16(blob)?)?,
                path,
                size: unsigned(size)?,
                sha256: Hash256::from_bytes(sha.try_into().map_err(|_| CatalogError::Corrupt)?),
            })
        })
        .collect::<Result<_, CatalogError>>()?;
    Ok(CheckReport {
        head_seq: record.head_seq,
        folders: count(
            "SELECT count(*) FROM nodes WHERE vault_id=?1 AND kind='dir' AND parent_id IS NOT NULL",
        )?,
        files: count("SELECT count(*) FROM nodes WHERE vault_id=?1 AND kind='file'")?,
        versions: count("SELECT count(*) FROM versions WHERE vault_id=?1")?,
        contents: count("SELECT count(*) FROM blobs WHERE vault_id=?1")?,
        events,
        findings,
        cached,
    })
}

pub(crate) fn space(
    conn: &Connection,
    vault_id: VaultId,
    top: u16,
) -> Result<SpaceReport, CatalogError> {
    current_schema(conn)?;
    crate::queries::vault(conn, vault_id)?;
    let vault = vault_id.as_bytes().as_slice();
    let amount = |sql: &str| -> Result<Amount, CatalogError> {
        let (count, bytes): (i64, i64) =
            conn.query_row(sql, [vault], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(Amount {
            count: unsigned(count)?,
            bytes: unsigned(bytes)?,
        })
    };
    let bytes = |sql: &str| -> Result<u64, CatalogError> {
        unsigned(conn.query_row(sql, [vault], |r| r.get(0))?)
    };
    let files = amount(&format!(
        "{CURRENT} SELECT count(*),coalesce(sum(b.size),0) FROM current c
         JOIN blobs b ON b.vault_id=?1 AND b.blob_id=c.blob WHERE c.live"
    ))?;
    let contents = amount(&format!(
        "{CURRENT} SELECT count(*),coalesce(sum(size),0) FROM blobs
         WHERE vault_id=?1 AND blob_id IN (SELECT blob FROM current WHERE live)"
    ))?;
    let trash = Amount {
        count: bytes(&format!("{CURRENT} SELECT count(*) FROM current WHERE NOT live"))?,
        bytes: bytes(&format!(
            "{CURRENT} SELECT coalesce(sum(size),0) FROM blobs WHERE vault_id=?1
             AND blob_id IN (SELECT blob FROM current WHERE NOT live) AND blob_id NOT IN (SELECT blob FROM current WHERE live)"
        ))?,
    };
    let old_versions = Amount {
        count: bytes(
            "SELECT count(*) FROM versions v JOIN nodes n ON n.vault_id=v.vault_id AND n.node_id=v.node_id
             WHERE v.vault_id=?1 AND v.version_id IS NOT n.current_version_id",
        )?,
        bytes: bytes(&format!(
            "{CURRENT} SELECT coalesce(sum(size),0) FROM blobs WHERE vault_id=?1
             AND blob_id IN (SELECT blob_id FROM versions WHERE vault_id=?1) AND blob_id NOT IN (SELECT blob FROM current)"
        ))?,
    };
    let unused = amount(
        "SELECT count(*),coalesce(sum(size),0) FROM blobs
         WHERE vault_id=?1 AND blob_id NOT IN (SELECT blob_id FROM versions WHERE vault_id=?1)",
    )?;
    let channel_bytes = bytes(
        "SELECT (SELECT coalesce(sum(coalesce(b.stored_size,b.size)),0) FROM remote_objects r
                 JOIN blobs b ON b.vault_id=r.vault_id AND b.blob_id=r.blob_id WHERE r.vault_id=?1 AND r.availability<>'missing')
              + (SELECT coalesce(sum(coalesce(stored_size,size)),0) FROM blob_parts WHERE vault_id=?1 AND availability<>'missing')",
    )?;
    let cache = amount(
        "SELECT count(*),coalesce(sum(size),0) FROM cache_entries WHERE vault_id=?1 AND state='verified'",
    )?;
    let cache_pinned = bytes(
        "SELECT count(*) FROM cache_entries WHERE vault_id=?1 AND state='verified' AND pinned=1",
    )?;
    let mut statement = conn.prepare(&format!(
        "{CURRENT} SELECT n.node_id,n.name,b.size FROM current c
         JOIN nodes n ON n.vault_id=?1 AND n.node_id=c.node
         JOIN blobs b ON b.vault_id=?1 AND b.blob_id=c.blob
         WHERE c.live ORDER BY b.size DESC,n.name_key,n.node_id LIMIT ?2"
    ))?;
    let largest = statement
        .query_map(params![vault, i64::from(top)], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .map(|row| {
            let (node, name, size) = row?;
            Ok(LargeFile {
                node_id: NodeId::from_bytes(crate::queries::bytes16(node)?)?,
                name,
                size: unsigned(size)?,
            })
        })
        .collect::<Result<_, CatalogError>>()?;
    Ok(SpaceReport {
        files,
        contents,
        trash,
        old_versions,
        unused,
        channel_bytes,
        cache,
        cache_pinned,
        largest,
    })
}

#[cfg(test)]
mod tests;
