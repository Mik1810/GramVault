//! TDLib files somebody is reading, such as a player (#117). While a file is
//! leased, the other paths neither move its download (TDLib keeps one range
//! per file) nor delete its copy, and the cache is not optimized.
//!
//! Files are named by `remote.unique_id`: one document can have several file
//! ids in a session.
//!
//! A lease is taken through [`crate::live_session::LiveSession::lease_file`],
//! which needs the session for itself: none can appear between a path's check
//! and what it then asks of TDLib.

use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The leased files, and whether somebody else was kept waiting for each:
/// their copy is still needed afterwards.
static LEASES: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

fn leases() -> MutexGuard<'static, BTreeMap<String, bool>> {
    LEASES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps a file for its only holder until dropped: two would aim the same
/// download at different places.
#[derive(Debug)]
pub struct FileLease(String);

impl FileLease {
    /// None when the file is leased already, or for an empty id, which would
    /// not tell files apart.
    pub(crate) fn new(unique_id: &str) -> Option<Self> {
        let mut all = leases();
        if unique_id.is_empty() || all.contains_key(unique_id) {
            return None;
        }
        all.insert(unique_id.to_owned(), false);
        Some(Self(unique_id.to_owned()))
    }

    /// Records that somebody else needs the copy after this lease.
    pub(crate) fn keep_copy(&self) {
        leases().insert(self.0.clone(), true);
    }

    /// Ends the lease. True when TDLib's copy is now nobody's: no other path
    /// is waiting for the file.
    pub fn release(mut self) -> bool {
        leases().remove(&std::mem::take(&mut self.0)) == Some(false)
    }
}

impl Drop for FileLease {
    fn drop(&mut self) {
        leases().remove(&self.0);
    }
}

fn unique_id(file: &Value) -> Option<&str> {
    file["remote"]["unique_id"].as_str()
}

/// Whether the TDLib `file` object is leased, for a path that has finished
/// with it and would delete it: it is not waiting for it any more.
pub(crate) fn held(file: &Value) -> bool {
    match unique_id(file).and_then(|id| leases().get_mut(id).map(|wanted| *wanted = false)) {
        Some(()) => true,
        None => false,
    }
}

/// Whether the TDLib `file` object is leased; asking counts as waiting for it.
pub(crate) fn taken(file: &Value) -> bool {
    match unique_id(file).and_then(|id| leases().get_mut(id).map(|wanted| *wanted = true)) {
        Some(()) => true,
        None => false,
    }
}

/// Whether a reader has the file open; asking changes nothing.
pub(crate) fn held_by_reader(unique_id: &str) -> bool {
    leases().contains_key(unique_id)
}

pub(crate) fn any() -> bool {
    !leases().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(id: &str) -> Value {
        json!({"@type":"file","id":1,"remote":{"unique_id":id}})
    }

    #[test]
    fn a_file_has_one_holder_at_a_time() {
        let lease = FileLease::new("lease-a").unwrap();
        assert!(any());
        assert!(FileLease::new("lease-a").is_none());
        assert!(taken(&file("lease-a")));
        assert!(!taken(&file("lease-b")));
        drop(lease);
        assert!(!taken(&file("lease-a")));
        assert!(FileLease::new("lease-a").is_some());
        assert!(FileLease::new("").is_none());
        // Without an id nothing can be told apart.
        assert!(!taken(&json!({"@type":"file","id":1})));
    }

    #[test]
    fn the_copy_goes_unless_somebody_is_waiting_for_it() {
        let lease = || FileLease::new("lease-c").unwrap();
        assert!(lease().release());
        let kept = lease();
        assert!(taken(&file("lease-c")));
        assert!(!kept.release());
        // Whoever waited has been served meanwhile.
        let served = lease();
        assert!(taken(&file("lease-c")) && held(&file("lease-c")));
        assert!(served.release());
        let queued = lease();
        queued.keep_copy();
        assert!(!queued.release());
    }
}
