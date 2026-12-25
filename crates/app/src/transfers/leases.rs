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

#[derive(Default)]
struct Entry {
    holders: u32,
    /// Somebody else was kept waiting: the copy is still needed after us.
    wanted: bool,
}

static LEASES: Mutex<BTreeMap<String, Entry>> = Mutex::new(BTreeMap::new());

fn leases() -> MutexGuard<'static, BTreeMap<String, Entry>> {
    LEASES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps a file for its holder until dropped.
#[derive(Debug)]
pub struct FileLease(String);

impl FileLease {
    /// None for an empty id, which would not tell files apart.
    pub(crate) fn new(unique_id: &str) -> Option<Self> {
        if unique_id.is_empty() {
            return None;
        }
        leases().entry(unique_id.to_owned()).or_default().holders += 1;
        Some(Self(unique_id.to_owned()))
    }

    /// Ends the lease. True when TDLib's copy is now nobody's: this was the
    /// last holder and no other path asked for the file meanwhile.
    pub fn release(mut self) -> bool {
        leave(&std::mem::take(&mut self.0))
    }
}

fn leave(unique_id: &str) -> bool {
    let mut all = leases();
    let Some(entry) = all.get_mut(unique_id) else {
        return false;
    };
    entry.holders -= 1;
    if entry.holders > 0 {
        return false;
    }
    !all.remove(unique_id).is_some_and(|entry| entry.wanted)
}

impl Drop for FileLease {
    fn drop(&mut self) {
        leave(&self.0);
    }
}

fn unique_id(file: &Value) -> Option<&str> {
    file["remote"]["unique_id"].as_str()
}

/// Whether the TDLib `file` object is leased, for a path about to delete it:
/// it has finished with the file, so it does not count as wanting it.
pub(crate) fn held(file: &Value) -> bool {
    unique_id(file).is_some_and(|id| leases().contains_key(id))
}

/// Whether the TDLib `file` object is leased; asking counts as wanting it.
pub(crate) fn taken(file: &Value) -> bool {
    let Some(id) = unique_id(file) else {
        return false;
    };
    match leases().get_mut(id) {
        Some(entry) => {
            entry.wanted = true;
            true
        }
        None => false,
    }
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

    fn lease(id: &str) -> FileLease {
        FileLease::new(id).unwrap()
    }

    #[test]
    fn a_file_is_taken_until_its_last_holder_lets_go() {
        let first = lease("lease-a");
        let second = lease("lease-a");
        assert!(any());
        assert!(!taken(&file("lease-b")));
        assert!(held(&file("lease-a")));
        drop(first);
        assert!(taken(&file("lease-a")));
        // Somebody else was kept waiting: the copy stays for them.
        assert!(!second.release());
        assert!(!held(&file("lease-a")));
    }

    #[test]
    fn only_the_last_holder_of_an_unwanted_file_may_delete_it() {
        let first = lease("lease-c");
        let second = lease("lease-c");
        // A path that has finished with the file does not want it.
        assert!(held(&file("lease-c")));
        assert!(!first.release());
        assert!(second.release());
        assert!(FileLease::new("").is_none());
        // Without an id nothing can be told apart.
        assert!(!taken(&json!({"@type":"file","id":1})));
    }
}
