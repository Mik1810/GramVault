use crate::CatalogError;
use gramvault_domain::LogicalName;
use rusqlite::{Connection, functions::FunctionFlags};
use std::{path::Path, time::Duration};

pub(crate) fn register_functions(conn: &Connection) -> Result<(), CatalogError> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_INNOCUOUS;
    conn.create_scalar_function("gv_name_key", 1, flags, |ctx| {
        let text: String = ctx.get(0)?;
        LogicalName::new(text)
            .map(|n| n.key().as_str().to_owned())
            .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
    })?;
    Ok(())
}
pub(crate) fn open(path: &Path, busy: Duration) -> Result<Connection, CatalogError> {
    if !path.is_absolute() {
        return Err(CatalogError::InvalidOptions);
    }
    let conn = Connection::open(path)?;
    register_functions(&conn)?;
    conn.busy_timeout(busy)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    crate::migrations::validate_history(&conn)?;
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "wal_autocheckpoint", 1000)?;
    conn.pragma_update(None, "journal_size_limit", 16 * 1024 * 1024)?;
    let foreign: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
    if mode != "wal" || foreign != 1 || sync != 2 {
        return Err(CatalogError::Corrupt);
    }
    Ok(conn)
}
