//! Files added or changed in an archive folder outside the app (#52, phase
//! 2): which ones are ready to upload. A file is ready once it stopped
//! changing between two looks and no application holds it open; temporary
//! and hidden files are left alone. Platform-neutral: the adapter lists the
//! folder and does the uploads.
use super::{Snapshot, edits::same_path};
use gramvault_domain::{Hash256, NodeId, NodeKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Names of files programs keep only while working: never uploaded, and
/// renaming a file to one of them changes nothing in the archive (a program
/// saving through a temporary copy).
pub fn temporary(name: &str) -> bool {
    let lower = name.to_lowercase();
    ["~$", "~wrl", ".~lock."]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || [
            ".tmp",
            ".temp",
            ".part",
            ".partial",
            ".crdownload",
            ".download",
            ".swp",
            "~",
        ]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
        || ["desktop.ini", "thumbs.db", ".ds_store"].contains(&lower.as_str())
}

/// True when the file at `path` holds exactly this content: a copy already
/// there (an upload from the folder, or a save of the same bytes) becomes
/// part of the archive without being downloaded again.
pub fn same_content(path: &Path, size: u64, sha256: Hash256) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if file.metadata().map(|metadata| metadata.len()).ok() != Some(size) {
        return false;
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => hasher.update(&buffer[..count]),
            Err(_) => return false,
        }
    }
    Hash256::from_bytes(hasher.finalize().into()) == sha256
}

/// Copies of changed files waiting to be uploaded, below the account's
/// folder: the upload reads them later, so they stay for a week.
pub fn upload_copies(data_root: &Path, account: i64) -> PathBuf {
    data_root
        .join("accounts")
        .join(account.to_string())
        .join("mirror-uploads")
}

/// Where the files File Explorer asks for are fetched and verified.
pub fn hydration_folder(data_root: &Path, account: i64) -> PathBuf {
    data_root
        .join("accounts")
        .join(account.to_string())
        .join("mirror-staging")
}

const KEEP_COPIES: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// Removes upload copies, or files fetched and never handed over, older than
/// a week.
pub fn clean_upload_copies(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > KEEP_COPIES);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// One entry of the folder, as the adapter sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Below the archive folder.
    pub path: PathBuf,
    pub kind: NodeKind,
    /// Created by GramVault (a placeholder), not by the user.
    pub placeholder: bool,
    /// A placeholder still matching the archive: false once written to.
    pub in_sync: bool,
    /// Hidden or system: left alone.
    pub hidden: bool,
    /// Open in another application (for a folder: anything inside).
    pub busy: bool,
    /// Size and modification time (for a folder: of everything inside), to
    /// tell when it stopped changing.
    pub signature: (u64, u64),
}

/// What to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upload {
    /// Files and folders put in the folder `parent`, paths below the archive
    /// folder.
    New { parent: NodeId, paths: Vec<PathBuf> },
    /// New content for the file `node` (changed in place, or replaced by a
    /// program saving through a temporary copy).
    Version { node: NodeId, path: PathBuf },
}

/// Remembers what was seen at the previous look and what was sent.
#[derive(Debug, Default)]
pub struct Watch {
    seen: HashMap<PathBuf, (u64, u64)>,
    sent: HashMap<PathBuf, (u64, u64)>,
}

impl Watch {
    /// The uploads ready now. A sent item is not sent again until it
    /// changes; one that is gone or became part of the archive is forgotten.
    pub fn look(&mut self, snapshot: &Snapshot, found: &[Found]) -> Vec<Upload> {
        let mut uploads: Vec<Upload> = Vec::new();
        let mut seen = HashMap::new();
        for entry in found {
            let Some(upload) = candidate(snapshot, entry) else {
                continue;
            };
            seen.insert(entry.path.clone(), entry.signature);
            let steady = self.seen.get(&entry.path) == Some(&entry.signature);
            if entry.busy || !steady || self.sent.get(&entry.path) == Some(&entry.signature) {
                continue;
            }
            self.sent.insert(entry.path.clone(), entry.signature);
            match upload {
                Upload::New { parent, paths } => {
                    match uploads.iter_mut().find_map(|known| match known {
                        Upload::New {
                            parent: same,
                            paths,
                        } if *same == parent => Some(paths),
                        _ => None,
                    }) {
                        Some(known) => known.extend(paths),
                        None => uploads.push(Upload::New { parent, paths }),
                    }
                }
                version => uploads.push(version),
            }
        }
        self.sent.retain(|path, _| seen.contains_key(path));
        self.seen = seen;
        uploads
    }
}

/// What the entry would need, before checking that it is ready.
fn candidate(snapshot: &Snapshot, entry: &Found) -> Option<Upload> {
    let name = entry.path.file_name()?.to_str()?;
    if entry.hidden || temporary(name) {
        return None;
    }
    let known = snapshot
        .items
        .values()
        .find(|item| same_path(&item.path, &entry.path));
    match known {
        Some(item) if item.kind == NodeKind::File && entry.kind == NodeKind::File => {
            // Written in place, or put there by a program in place of the
            // placeholder.
            (!entry.placeholder || !entry.in_sync).then(|| Upload::Version {
                node: item.id,
                path: entry.path.clone(),
            })
        }
        Some(_) => None,
        // Inside a new folder: that folder is uploaded whole.
        None if entry.placeholder => None,
        None => {
            let parent = snapshot.folder_at(entry.path.parent().unwrap_or(Path::new("")))?;
            Some(Upload::New {
                parent,
                paths: vec![entry.path.clone()],
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::tests::{ROOT, dir, file, id};

    fn tree() -> Snapshot {
        Snapshot::from_tree(id(ROOT), vec![dir(1, ROOT, "Docs"), file(2, 1, "a.txt")])
    }

    fn found(path: &str, kind: NodeKind, signature: u64) -> Found {
        Found {
            path: PathBuf::from(path),
            kind,
            placeholder: false,
            in_sync: false,
            hidden: false,
            busy: false,
            signature: (signature, signature),
        }
    }

    #[test]
    fn content_is_compared_by_size_and_hash() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"hello").unwrap();
        let hash = Hash256::from_bytes(Sha256::digest(b"hello").into());
        assert!(same_content(&path, 5, hash));
        assert!(!same_content(&path, 6, hash));
        assert!(!same_content(&path, 5, Hash256::from_bytes([0; 32])));
        assert!(!same_content(&dir.path().join("gone"), 5, hash));
    }

    #[test]
    fn temporary_names_are_recognised() {
        for name in [
            "~$report.docx",
            "~WRL0005.tmp",
            "x.crdownload",
            "a.TMP",
            "Thumbs.db",
            "notes.txt~",
        ] {
            assert!(temporary(name), "{name}");
        }
        for name in ["report.docx", "temp notes.txt", "tmp", "partial.pdf"] {
            assert!(!temporary(name), "{name}");
        }
    }

    #[test]
    fn a_new_file_is_uploaded_once_it_stopped_changing_and_only_once() {
        let snapshot = tree();
        let mut watch = Watch::default();
        let mut entries = vec![
            found("Docs/b.txt", NodeKind::File, 5),
            found("c.txt", NodeKind::File, 7),
            found("Docs/~$b.txt", NodeKind::File, 1),
        ];
        entries[1].busy = true;
        assert!(
            watch.look(&snapshot, &entries).is_empty(),
            "first look: not steady yet"
        );
        assert_eq!(
            watch.look(&snapshot, &entries),
            [Upload::New {
                parent: id(1),
                paths: vec![PathBuf::from("Docs/b.txt")]
            }],
            "steady and not busy; the busy one and the temporary one wait"
        );
        assert!(watch.look(&snapshot, &entries).is_empty(), "not sent twice");
        entries[0].signature = (6, 6);
        assert!(
            watch.look(&snapshot, &entries).is_empty(),
            "changed: waits again"
        );
        assert_eq!(
            watch.look(&snapshot, &entries).len(),
            1,
            "changed and steady: sent again"
        );
    }

    #[test]
    fn a_new_folder_goes_whole_and_its_contents_are_not_listed_apart() {
        let snapshot = tree();
        let mut watch = Watch::default();
        let entries = vec![
            found("New", NodeKind::Directory, 3),
            found("New/x.txt", NodeKind::File, 3),
            found("Nope/inside/y.txt", NodeKind::File, 3),
        ];
        watch.look(&snapshot, &entries);
        assert_eq!(
            watch.look(&snapshot, &entries),
            [Upload::New {
                parent: id(ROOT),
                paths: vec![PathBuf::from("New")]
            }]
        );
    }

    #[test]
    fn a_changed_file_or_one_put_in_place_of_the_placeholder_becomes_a_version() {
        let snapshot = tree();
        let mut watch = Watch::default();
        let mut entry = found("docs/A.txt", NodeKind::File, 4);
        entry.placeholder = true;
        entry.in_sync = true;
        watch.look(&snapshot, std::slice::from_ref(&entry));
        assert!(
            watch
                .look(&snapshot, std::slice::from_ref(&entry))
                .is_empty(),
            "a placeholder in sync is the archive's own"
        );
        entry.in_sync = false;
        watch.look(&snapshot, std::slice::from_ref(&entry));
        assert_eq!(
            watch.look(&snapshot, std::slice::from_ref(&entry)),
            [Upload::Version {
                node: id(2),
                path: PathBuf::from("docs/A.txt")
            }]
        );
        let replaced = found("Docs/a.txt", NodeKind::File, 9);
        watch.look(&snapshot, std::slice::from_ref(&replaced));
        assert!(matches!(
            watch.look(&snapshot, std::slice::from_ref(&replaced))[..],
            [Upload::Version { node, .. }] if node == id(2)
        ));
    }
}
