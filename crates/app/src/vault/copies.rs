//! Copies of vault files written into the user's folders (Scarica, Apri).
//!
//! GramVault remembers where it wrote each file and what that file looked
//! like on disk, so opening or downloading the same version again reuses an
//! intact copy instead of writing another one. The record is only a hint: a
//! copy is reused when its path still holds the same file, unchanged since it
//! was written (size, modification and creation time), or, if only the times
//! changed, when its bytes still hash to the expected SHA-256. Otherwise a new
//! copy is written next to it; the user's file is never replaced or removed.
use gramvault_domain::{BlobId, Hash256, NodeId};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Copies remembered per vault; the oldest records are dropped first.
const MAX_RECORDS: usize = 2000;

/// What a file looked like right after GramVault wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    pub modified_ns: u128,
    /// Creation time where the file system keeps it: a different file put at
    /// the same path has another one.
    pub created_ns: Option<u128>,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return None;
        }
        let nanos = |time: std::time::SystemTime| {
            time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_nanos())
        };
        Some(Self {
            size: meta.len(),
            modified_ns: nanos(meta.modified().ok()?)?,
            created_ns: meta.created().ok().and_then(nanos),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    path: PathBuf,
    stamp: Stamp,
    /// Order of writing, to drop the oldest records first.
    serial: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Registry {
    next: u64,
    /// Key: "<node>:<blob>". A rename of the node or a new version gives a
    /// different file, so the key and the name are both checked.
    copies: BTreeMap<String, Record>,
}

/// The remembered copies of one vault, in `config/local-copies.json`.
pub struct LocalCopies {
    file: PathBuf,
}

fn key(node: NodeId, blob: BlobId) -> String {
    format!("{node}:{blob}")
}

impl LocalCopies {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            file: config_dir.join("local-copies.json"),
        }
    }

    fn load(&self) -> Registry {
        // A missing or unreadable record only costs a new copy.
        fs::read(&self.file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, registry: &Registry) {
        let Ok(bytes) = serde_json::to_vec(registry) else {
            return;
        };
        let temp = self.file.with_extension("json.tmp");
        if fs::write(&temp, bytes).is_ok() && fs::rename(&temp, &self.file).is_err() {
            let _ = fs::remove_file(&temp);
        }
    }

    /// An intact copy of this version named `name` in `folder`, if one is
    /// remembered. Hashes the file only when its times changed but not its size.
    pub fn find(
        &self,
        node: NodeId,
        blob: BlobId,
        sha256: Hash256,
        name: &str,
        folder: &Path,
    ) -> Option<PathBuf> {
        let mut registry = self.load();
        let record = registry.copies.get(&key(node, blob))?.clone();
        let same_place = record.path.parent() == Some(folder)
            && record
                .path
                .file_name()
                .and_then(|file| file.to_str())
                .is_some_and(|file| file == name || numbered_from(file, name));
        if !same_place {
            return None;
        }
        let now = Stamp::of(&record.path)?;
        if now == record.stamp {
            return Some(record.path);
        }
        // Opened and saved without changes, or copied back: same bytes.
        if now.size == record.stamp.size && hash_file(&record.path, now.size) == Some(sha256) {
            if let Some(entry) = registry.copies.get_mut(&key(node, blob)) {
                entry.stamp = now;
            }
            self.save(&registry);
            return Some(record.path);
        }
        None
    }

    /// Remembers the copy just written at `path`.
    pub fn remember(&self, node: NodeId, blob: BlobId, path: &Path) {
        let Some(stamp) = Stamp::of(path) else {
            return;
        };
        let mut registry = self.load();
        registry.next += 1;
        let serial = registry.next;
        registry.copies.insert(
            key(node, blob),
            Record {
                path: path.to_path_buf(),
                stamp,
                serial,
            },
        );
        while registry.copies.len() > MAX_RECORDS {
            let oldest = registry
                .copies
                .iter()
                .min_by_key(|(_, record)| record.serial)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => registry.copies.remove(&key),
                None => break,
            };
        }
        self.save(&registry);
    }
}

/// "tesi (2).pdf" is a numbered copy of "tesi.pdf".
fn numbered_from(file: &str, name: &str) -> bool {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    let rest = match ext {
        Some(ext) => file.strip_suffix(&format!(".{ext}")),
        None => Some(file),
    };
    rest.and_then(|rest| rest.strip_prefix(stem))
        .and_then(|rest| rest.strip_prefix(" ("))
        .and_then(|rest| rest.strip_suffix(')'))
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn hash_file(path: &Path, expected: u64) -> Option<Hash256> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path).ok()?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    let mut total = 0_u64;
    loop {
        let count = file.read(&mut buffer).ok()?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > expected {
            return None;
        }
        digest.update(&buffer[..count]);
    }
    (total == expected).then(|| Hash256::from_bytes(digest.finalize().into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(bytes: &[u8]) -> Hash256 {
        use sha2::{Digest, Sha256};
        Hash256::from_bytes(Sha256::digest(bytes).into())
    }

    #[test]
    fn an_intact_copy_is_reused_and_a_changed_or_missing_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let (config, folder) = (dir.path().join("config"), dir.path().join("Downloads"));
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(&folder).unwrap();
        let copies = LocalCopies::new(&config);
        let (node, blob) = (NodeId::new_random(), BlobId::new_random());
        let content = b"contenuto originale";
        let path = folder.join("tesi.pdf");
        fs::write(&path, content).unwrap();
        copies.remember(node, blob, &path);

        // Untouched: reused without reading the bytes.
        assert_eq!(
            copies.find(node, blob, sha(content), "tesi.pdf", &folder),
            Some(path.clone())
        );
        // Another folder or another name: not this copy.
        assert_eq!(
            copies.find(node, blob, sha(content), "tesi.pdf", dir.path()),
            None
        );
        assert_eq!(
            copies.find(node, blob, sha(content), "altro.pdf", &folder),
            None
        );
        // Saved again with the same bytes (new time): still reused.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, content).unwrap();
        assert_eq!(
            copies.find(node, blob, sha(content), "tesi.pdf", &folder),
            Some(path.clone())
        );
        // Edited by the user: a new copy is needed, the edit stays.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, b"contenuto cambiato!").unwrap();
        assert_eq!(
            copies.find(node, blob, sha(content), "tesi.pdf", &folder),
            None
        );
        // Deleted: not found.
        fs::remove_file(&path).unwrap();
        assert_eq!(
            copies.find(node, blob, sha(content), "tesi.pdf", &folder),
            None
        );
    }

    #[test]
    fn numbered_copies_belong_to_their_name() {
        assert!(numbered_from("tesi (2).pdf", "tesi.pdf"));
        assert!(numbered_from("note (10)", "note"));
        assert!(!numbered_from("tesi (2).doc", "tesi.pdf"));
        assert!(!numbered_from("tesi2.pdf", "tesi.pdf"));
        assert!(!numbered_from("tesi ().pdf", "tesi.pdf"));
    }
}
