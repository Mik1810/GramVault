//! Publishing a restored catalog (#21). Both catalogs must be closed: a
//! SQLite file is never replaced while open. The restored file is checked,
//! its WAL is folded into the main file, and the previous catalog is kept as
//! a backup next to it before the restored one takes its name.
use crate::{CatalogError, connection, queries};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

fn sidecars(path: &Path) -> [PathBuf; 2] {
    let text = path.as_os_str().to_owned();
    let mut wal = text.clone();
    wal.push("-wal");
    let mut shm = text;
    shm.push("-shm");
    [PathBuf::from(wal), PathBuf::from(shm)]
}

/// Folds the WAL into the main file and leaves a single closed file.
fn settle(path: &Path) -> Result<(), CatalogError> {
    let conn = connection::open(path, Duration::from_secs(5))?;
    queries::integrity(&conn)?;
    let (busy, _, _): (i64, i64, i64) =
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if busy != 0 {
        // Another connection is still open: refuse instead of copying a live file.
        return Err(CatalogError::Busy);
    }
    let mode: String = conn.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(CatalogError::Busy);
    }
    conn.close().map_err(|(_, e)| CatalogError::from(e))?;
    for sidecar in sidecars(path) {
        if sidecar.exists() {
            return Err(CatalogError::Busy);
        }
    }
    Ok(())
}

/// Replaces `live` with `restored` and returns the backup of the previous
/// catalog, if there was one. Call only after closing both catalogs.
pub fn replace_catalog(restored: &Path, live: &Path) -> Result<Option<PathBuf>, CatalogError> {
    if !restored.is_absolute() || !live.is_absolute() || restored == live {
        return Err(CatalogError::InvalidOptions);
    }
    settle(restored)?;
    let backup = if live.exists() {
        settle(live)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut name = live.as_os_str().to_owned();
        name.push(format!(".before-restore-{stamp}"));
        let backup = PathBuf::from(name);
        if backup.exists() {
            return Err(CatalogError::Io);
        }
        fs::rename(live, &backup)?;
        Some(backup)
    } else {
        None
    };
    if let Err(error) = fs::rename(restored, live) {
        // Put the previous catalog back: never leave the live name empty.
        if let Some(backup) = &backup {
            let _ = fs::rename(backup, live);
        }
        return Err(error.into());
    }
    Ok(backup)
}
