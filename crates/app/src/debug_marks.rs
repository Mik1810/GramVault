//! Opt-in timing marks for diagnosing where background work waits. Written
//! only when `GRAMVAULT_DEBUG_TRACE` names a file; no payload, name or path
//! of user data is ever included, only the mark and operation ids.
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn mark(event: &str, detail: impl std::fmt::Display) {
    let Some(path) = std::env::var_os("GRAMVAULT_DEBUG_TRACE") else {
        return;
    };
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{ms} {event} {detail}");
    }
}
