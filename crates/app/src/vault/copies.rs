//! Copies of vault files written into the user's folders (Download, Open).
//!
//! Download verifies remembered copies against the catalog. Open does too for
//! files up to 1 GB; above, it uses a fast metadata check for an apparently
//! unchanged copy, and verifies its SHA-256 when metadata changes (the caller
//! chooses, see `QUICK_OPEN_ABOVE`). If reuse fails, a new copy sits beside
//! the user's.
use crate::transfers::{DownloadError, verify_download};
use gramvault_catalog::content::ContentRef;
use gramvault_domain::{BlobId, Hash256, LogicalName, NodeId};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tokio::task::JoinHandle;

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
    /// The catalog spelling that produced this copy, even if its disk name
    /// was shortened. Older registries can still use the name at the path.
    #[serde(default)]
    logical_name: Option<String>,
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

/// One check per download job and version, even if the transfer is polled
/// repeatedly while Telegram fetches a replacement.
#[derive(Default)]
pub(crate) struct CopyCheck {
    version: Option<(BlobId, LogicalName)>,
    worker: Option<JoinHandle<Option<(PathBuf, Stamp)>>>,
}

impl CopyCheck {
    /// The content last asked for.
    pub(crate) fn blob(&self) -> Option<BlobId> {
        self.version.as_ref().map(|(blob, _)| *blob)
    }

    pub(crate) async fn poll(
        &mut self,
        copies: &LocalCopies,
        node: NodeId,
        content: &ContentRef,
        name: &LogicalName,
        folder: &Path,
        quick_open: bool,
    ) -> Result<Option<PathBuf>, DownloadError> {
        let blob = content.blob_id;
        if self
            .version
            .as_ref()
            .is_none_or(|(previous, previous_name)| *previous != blob || previous_name != name)
        {
            self.version = Some((blob, name.clone()));
            let expected = (content.size, content.sha256);
            self.worker = None;
            if let Some(record) = copies.candidate(node, blob, name.as_str(), folder) {
                if quick_open
                    && record.stamp.size == content.size
                    && Stamp::of(&record.path).as_ref() == Some(&record.stamp)
                {
                    return Ok(Some(record.path));
                }
                self.worker = Some(tokio::task::spawn_blocking(move || {
                    verify_candidate(record.path, expected)
                }));
            }
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return Err(DownloadError::InProgress);
        }
        let Some(worker) = self.worker.take() else {
            return Ok(None);
        };
        let Some((path, stamp)) = worker.await.ok().flatten() else {
            return Ok(None);
        };
        if Stamp::of(&path).as_ref() != Some(&stamp) {
            return Ok(None);
        }
        copies.refresh_stamp(node, blob, &path, stamp);
        Ok(Some(path))
    }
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

    /// A remembered path in the requested folder and under the current name.
    fn candidate(&self, node: NodeId, blob: BlobId, name: &str, folder: &Path) -> Option<Record> {
        let record = self.load().copies.remove(&key(node, blob))?;
        let same_name = match record.logical_name.as_deref() {
            Some(original) => original == name,
            None => record
                .path
                .file_name()
                .and_then(|file| file.to_str())
                .is_some_and(|file| file == name || numbered_from(file, name)),
        };
        let same_place = record.path.parent() == Some(folder) && same_name;
        same_place.then_some(record)
    }

    fn refresh_stamp(&self, node: NodeId, blob: BlobId, path: &Path, stamp: Stamp) {
        let mut registry = self.load();
        if let Some(record) = registry.copies.get_mut(&key(node, blob))
            && record.path == path
            && record.stamp != stamp
        {
            record.stamp = stamp;
            self.save(&registry);
        }
    }

    /// Remembers the copy just written at `path`.
    pub fn remember(&self, node: NodeId, blob: BlobId, name: &LogicalName, path: &Path) {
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
                logical_name: Some(name.as_str().to_owned()),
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

fn verify_candidate(path: PathBuf, (size, hash): (u64, Hash256)) -> Option<(PathBuf, Stamp)> {
    let stamp = Stamp::of(&path)?;
    let folder = path.parent()?;
    // Resolve the destination directory as export does. Leave the final
    // component to the verifier so a file replaced by a symlink is refused.
    let resolved = folder.canonicalize().ok()?;
    verify_download(&resolved.join(path.file_name()?), size, hash).ok()?;
    (folder.canonicalize().ok()? == resolved && Stamp::of(&path).as_ref() == Some(&stamp))
        .then_some((path, stamp))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(bytes: &[u8]) -> Hash256 {
        use sha2::{Digest, Sha256};
        Hash256::from_bytes(Sha256::digest(bytes).into())
    }

    fn find(
        copies: &LocalCopies,
        node: NodeId,
        blob: BlobId,
        bytes: &[u8],
        name: &str,
        folder: &Path,
    ) -> Option<PathBuf> {
        verify_candidate(
            copies.candidate(node, blob, name, folder)?.path,
            (bytes.len() as u64, sha(bytes)),
        )
        .map(|(path, _)| path)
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
        copies.remember(node, blob, &LogicalName::new("tesi.pdf").unwrap(), &path);
        // Existing records without the logical name keep their old lookup.
        let mut registry = copies.load();
        registry
            .copies
            .get_mut(&key(node, blob))
            .unwrap()
            .logical_name = None;
        copies.save(&registry);

        // Untouched: verified and reused.
        assert_eq!(
            find(&copies, node, blob, content, "tesi.pdf", &folder),
            Some(path.clone())
        );
        // Another folder or another name: not this copy.
        assert_eq!(
            find(&copies, node, blob, content, "tesi.pdf", dir.path()),
            None
        );
        assert_eq!(
            find(&copies, node, blob, content, "altro.pdf", &folder),
            None
        );
        // Saved again with the same bytes (new time): still reused.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, content).unwrap();
        assert_eq!(
            find(&copies, node, blob, content, "tesi.pdf", &folder),
            Some(path.clone())
        );
        // Edited by the user: a new copy is needed, the edit stays.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, b"contenuto cambiato!").unwrap();
        assert_eq!(
            find(&copies, node, blob, content, "tesi.pdf", &folder),
            None
        );
        // Deleted: not found.
        fs::remove_file(&path).unwrap();
        assert_eq!(
            find(&copies, node, blob, content, "tesi.pdf", &folder),
            None
        );
    }

    #[test]
    fn a_shortened_copy_is_reusable_only_under_its_original_catalog_name() {
        let dir = tempfile::tempdir().unwrap();
        let copies = LocalCopies::new(dir.path());
        let (node, blob) = (NodeId::new_random(), BlobId::new_random());
        let name = LogicalName::new(format!("{}a.pdf", "x".repeat(250))).unwrap();
        let renamed = format!("{}b.pdf", "x".repeat(250));
        let shortened = crate::folders::paths::numbered(name.as_str(), 1);
        assert_eq!(crate::folders::paths::numbered(&renamed, 1), shortened);
        let path = dir.path().join(shortened);
        let content = b"saved file";
        fs::write(&path, content).unwrap();
        copies.remember(node, blob, &name, &path);
        assert_eq!(
            find(&copies, node, blob, content, name.as_str(), dir.path()),
            Some(path)
        );
        assert_eq!(
            find(&copies, node, blob, content, &renamed, dir.path()),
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

    #[tokio::test]
    async fn download_rejects_an_edit_with_restored_timestamps_but_open_uses_the_fast_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        let copies = LocalCopies::new(dir.path());
        let (node, blob) = (NodeId::new_random(), BlobId::new_random());
        let original = b"original";
        let edited = b"modified";
        fs::write(&path, original).unwrap();
        let stamp = Stamp::of(&path).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let name = LogicalName::new("notes.txt").unwrap();
        copies.remember(node, blob, &name, &path);

        fs::write(&path, edited).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(Stamp::of(&path), Some(stamp));
        let content = ContentRef {
            blob_id: blob,
            size: original.len() as u64,
            sha256: sha(original),
            stored: None,
            copies: vec![],
            parts: vec![],
        };
        let check = async |quick_open| {
            let mut check = CopyCheck::default();
            loop {
                match check
                    .poll(&copies, node, &content, &name, dir.path(), quick_open)
                    .await
                {
                    Err(DownloadError::InProgress) => tokio::task::yield_now().await,
                    result => break result.unwrap(),
                }
            }
        };
        assert_eq!(
            CopyCheck::default()
                .poll(&copies, node, &content, &name, dir.path(), true)
                .await
                .unwrap(),
            Some(path.clone())
        );
        let limit = std::time::Duration::from_secs(5);
        assert_eq!(
            tokio::time::timeout(limit, check(false)).await.unwrap(),
            None
        );
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified + std::time::Duration::from_secs(2))
            .unwrap();
        assert_eq!(
            tokio::time::timeout(limit, check(true)).await.unwrap(),
            None
        );
        assert_eq!(fs::read(&path).unwrap(), edited);
    }
}
