use crate::{CatalogError, connection::register_functions};
use rusqlite::{
    Connection, TransactionBehavior,
    backup::{Backup, StepResult},
    params,
};
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const SCHEMA_VERSION: u32 = 22;
pub const APPLICATION_ID: i32 = 0x47564c54;
pub(crate) const SQL: &[&str] = &[
    include_str!("../migrations/0001_core.sql"),
    include_str!("../migrations/0002_operations.sql"),
    include_str!("../migrations/0003_navigation.sql"),
    include_str!("../migrations/0004_operation_state.sql"),
    include_str!("../migrations/0005_replay.sql"),
    include_str!("../migrations/0006_transfer_reuse.sql"),
    include_str!("../migrations/0007_jobs.sql"),
    include_str!("../migrations/0008_purge.sql"),
    include_str!("../migrations/0009_purge_keep.sql"),
    include_str!("../migrations/0010_sort_by_type.sql"),
    include_str!("../migrations/0011_sort_by_size_and_date.sql"),
    include_str!("../migrations/0012_blob_parts.sql"),
    include_str!("../migrations/0013_transfer_parts.sql"),
    include_str!("../migrations/0014_encrypted_archives.sql"),
    include_str!("../migrations/0015_key_observations.sql"),
    include_str!("../migrations/0016_downloads.sql"),
    include_str!("../migrations/0017_unicode_search.sql"),
    include_str!("../migrations/0018_no_local_cache.sql"),
    include_str!("../migrations/0019_fork_rule.sql"),
    include_str!("../migrations/0020_left_out.sql"),
    include_str!("../migrations/0021_version_downloads.sql"),
    include_str!("../migrations/0022_archive_checks.sql"),
];
const LEDGER: &str = "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY CHECK(version>0), checksum BLOB NOT NULL CHECK(length(checksum)=32), applied_at TEXT NOT NULL) STRICT";

pub(crate) fn checksum(sql: &str) -> [u8; 32] {
    Sha256::digest(sql.as_bytes()).into()
}

pub(crate) fn validate_history(conn: &Connection) -> Result<u32, CatalogError> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(CatalogError::NewerSchema {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    let application: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if current == 0 {
        let tables: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )?;
        if tables != 0 || application != 0 {
            return Err(CatalogError::ForeignDatabase);
        }
        return Ok(0);
    }
    if application != APPLICATION_ID {
        return Err(CatalogError::ForeignDatabase);
    }
    let mut stmt = conn
        .prepare("SELECT version,checksum FROM schema_migrations ORDER BY version LIMIT ?1")
        .map_err(|_| CatalogError::MigrationHistory)?;
    let rows = stmt
        .query_map([SCHEMA_VERSION + 1], |r| {
            Ok((r.get::<_, u32>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if rows.len() != current as usize {
        return Err(CatalogError::MigrationHistory);
    }
    for (index, (version, hash)) in rows.into_iter().enumerate() {
        if version != index as u32 + 1 || hash != checksum(SQL[index]) {
            return Err(CatalogError::MigrationHistory);
        }
    }
    Ok(current)
}

/// Adds `node_purge` to the kinds allowed by the CHECK of `operations`.
fn widen_operation_kinds(tx: &rusqlite::Transaction<'_>) -> Result<(), CatalogError> {
    widen_check(
        tx,
        "operations",
        "'node_trash','node_restore')",
        "'node_trash','node_restore','node_purge')",
    )
}

/// Encrypted archives (#90): protocol 2 in `vaults`, and sealed events,
/// up to 1 MiB plus 64 KiB, in `outbox` and `replay_candidates`.
fn widen_for_encrypted_archives(tx: &rusqlite::Transaction<'_>) -> Result<(), CatalogError> {
    widen_check(
        tx,
        "vaults",
        "CHECK(protocol_version=1)",
        "CHECK(protocol_version IN (1,2))",
    )?;
    for table in ["outbox", "replay_candidates"] {
        widen_check(
            tx,
            table,
            "CHECK(length(event_bytes) BETWEEN 1 AND 1048576)",
            "CHECK(length(event_bytes) BETWEEN 1 AND 1114112)",
        )?;
    }
    Ok(())
}

/// Widens one CHECK of `table`. Rebuilding a table would rewrite the
/// foreign keys of its child tables while foreign keys are enforced, so the
/// constraint text is changed in place: SQLite documents this for changes
/// that leave the stored rows valid, as widening a CHECK does. The schema
/// version is bumped so every connection reloads the schema.
fn widen_check(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    old: &str,
    new: &str,
) -> Result<(), CatalogError> {
    let sql: String = tx.query_row(
        "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    if sql.matches(old).count() != 1 {
        return Err(CatalogError::MigrationHistory);
    }
    let widened = sql.replacen(old, new, 1);
    let version: i64 = tx.query_row("PRAGMA schema_version", [], |r| r.get(0))?;
    tx.pragma_update(None, "writable_schema", true)?;
    let changed = tx.execute(
        "UPDATE sqlite_schema SET sql=?1 WHERE type='table' AND name=?2",
        params![&widened, table],
    );
    tx.pragma_update(None, "writable_schema", false)?;
    if changed? != 1 {
        return Err(CatalogError::MigrationHistory);
    }
    tx.pragma_update(None, "schema_version", version + 1)?;
    Ok(())
}

fn backup(
    conn: &Connection,
    directory: &Path,
    from: u32,
    to: u32,
    timeout: Duration,
    reserve: u64,
) -> Result<PathBuf, CatalogError> {
    std::fs::create_dir_all(directory)?;
    let pages = u64::try_from(conn.query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))?)
        .map_err(|_| CatalogError::Corrupt)?;
    let page_size = u64::try_from(conn.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))?)
        .map_err(|_| CatalogError::Corrupt)?;
    let required = pages
        .checked_mul(page_size)
        .and_then(|n| n.checked_add(reserve))
        .ok_or(CatalogError::DiskBudget)?;
    if fs2::available_space(directory)? < required {
        return Err(CatalogError::DiskBudget);
    }
    let path = directory.join(format!(
        "catalog-v{from}-to-v{to}-{}.sqlite3",
        gramvault_domain::OperationId::new_random()
    ));
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)?;
    drop(file);
    let result = (|| {
        let mut destination = Connection::open(&path)?;
        register_functions(&destination)?;
        let deadline = Instant::now() + timeout;
        {
            let copy = Backup::new(conn, &mut destination)?;
            loop {
                if Instant::now() >= deadline {
                    return Err(CatalogError::Backup);
                }
                match copy.step(256)? {
                    StepResult::Done => break,
                    StepResult::More => std::thread::yield_now(),
                    StepResult::Busy | StepResult::Locked => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    _ => return Err(CatalogError::Backup),
                }
            }
        }
        let check: String = destination.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if check != "ok" || validate_history(&destination)? != from {
            return Err(CatalogError::Backup);
        }
        destination.close().map_err(|(c, e)| {
            drop(c);
            CatalogError::from(e)
        })?;
        OpenOptions::new().write(true).open(&path)?.sync_all()?;
        Ok(path.clone())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    result
}

pub(crate) fn migrate(
    conn: &mut Connection,
    backups: &Path,
    timeout: Duration,
    reserve: u64,
) -> Result<Option<PathBuf>, CatalogError> {
    migrate_to(conn, backups, timeout, reserve, SCHEMA_VERSION, None)
}

/// A single transaction covers all pending migrations and the ledger. fault is
/// private/test-only plumbing, never an input from UI or a database document.
pub(crate) fn migrate_to(
    conn: &mut Connection,
    backups: &Path,
    timeout: Duration,
    reserve: u64,
    target: u32,
    fault: Option<u32>,
) -> Result<Option<PathBuf>, CatalogError> {
    let current = validate_history(conn)?;
    if target > SCHEMA_VERSION || target < current {
        return Err(CatalogError::MigrationHistory);
    }
    if current == target {
        return Ok(None);
    }
    let saved = if current > 0 {
        Some(backup(conn, backups, current, target, timeout, reserve)?)
    } else {
        None
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if current == 0 {
        tx.execute_batch(LEDGER)?;
    }
    for version in current + 1..=target {
        let sql = SQL[(version - 1) as usize];
        tx.execute_batch(sql)?;
        if version == 8 {
            widen_operation_kinds(&tx)?;
        }
        if version == 14 {
            widen_for_encrypted_archives(&tx)?;
        }
        if version == 15 {
            widen_check(
                &tx,
                "observations",
                "'checkpoint_part','checkpoint')",
                "'checkpoint_part','checkpoint','key')",
            )?;
        }
        if fault == Some(version) {
            return Err(CatalogError::MigrationHistory);
        }
        tx.execute("INSERT INTO schema_migrations(version,checksum,applied_at) VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",params![version,&checksum(sql)[..]])?;
    }
    let violations: i64 =
        tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })?;
    if violations != 0 {
        return Err(CatalogError::Corrupt);
    }
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", target)?;
    tx.commit()?;
    Ok(saved)
}
