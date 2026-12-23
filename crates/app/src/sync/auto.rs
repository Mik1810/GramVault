//! Automatic sync (#96): what a check nobody looks at may upload.
use super::plan::{Change, Plan, Seen, absent};
use gramvault_domain::Hash256;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io, path::Path, time::UNIX_EPOCH};

/// A check that finds this many modified files, and more than half of all of
/// them, waits to be confirmed: it looks like damage rather than work.
const PAUSE_AT: u64 = 20;

/// Why a folder waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paused {
    pub modified: u64,
    pub total: u64,
}

/// A file as it was when its upload failed: size, and time in nanoseconds.
pub type Fingerprint = (u64, u64);

/// An upload that failed, by what was sent: the content as staged for it, or,
/// when it failed before that, the file as it was queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failed {
    Content { size: u64, sha256: Hash256 },
    File(Fingerprint),
}

impl Failed {
    /// Whether the file at `path` is still what failed; None when it cannot
    /// be told. Reads the file for a content.
    fn still(&self, path: &Path) -> Option<bool> {
        match *self {
            Self::File(then) => fingerprint(path).map(|now| now == then),
            Self::Content { size, sha256 } => {
                // A link or a pipe in its place is not the file, and opening
                // one could follow it or wait for ever.
                let metadata = fs::symlink_metadata(path).ok()?;
                if !metadata.is_file() || metadata.len() != size {
                    return Some(false);
                }
                let mut file = fs::File::open(path).ok()?;
                let mut hasher = Sha256::new();
                io::copy(&mut file, &mut hasher).ok()?;
                Some(Hash256::from_bytes(hasher.finalize().into()) == sha256)
            }
        }
    }
}

/// What is remembered of a synced folder between two checks.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    #[serde(default)]
    pub seen: Seen,
    #[serde(default)]
    pub failed: BTreeMap<String, Failed>,
}

pub fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let metadata = fs::symlink_metadata(path).ok()?;
    let time = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| u64::try_from(since.as_nanos()).ok())?;
    Some((metadata.len(), time))
}

pub fn pause_needed(plan: &Plan) -> Option<Paused> {
    let modified = plan
        .items
        .iter()
        .filter(|item| matches!(item.change, Change::Modified { .. }))
        .count() as u64;
    let total = plan.unchanged + modified;
    (modified >= PAUSE_AT && modified * 2 > total).then_some(Paused { modified, total })
}

/// Leaves out of `plan` the uploads that failed and whose file has not
/// changed since. A failure is forgotten only when its file under `source`
/// is surely changed or gone, not when this check leaves it out. Returns how
/// many uploads were left out. Renames and moves are never left out.
pub fn without_failed(
    plan: &mut Plan,
    failed: &mut BTreeMap<String, Failed>,
    source: &Path,
) -> u64 {
    failed.retain(|relative, then| {
        // Left out by choice: forgotten, and not even read.
        if plan.exclusions.covers(relative) {
            return false;
        }
        let path = source.join(relative.as_str());
        !absent(&path) && then.still(&path) != Some(false)
    });
    let mut bytes = 0;
    let before = plan.items.len();
    plan.items.retain(|item| {
        let upload = matches!(item.change, Change::New { .. } | Change::Modified { .. });
        // What is left after the pruning above is unchanged, or unreadable.
        if upload && failed.contains_key(&item.relative) {
            bytes += item.size;
            return false;
        }
        true
    });
    plan.bytes = plan.bytes.saturating_sub(bytes);
    (before - plan.items.len()) as u64
}

#[cfg(test)]
mod tests {
    use super::{super::plan::Item, super::plan::ParentRef, *};
    use gramvault_domain::{LogicalName, NodeId, nodes::Revision};

    fn item(source: &Path, modified: bool) -> Item {
        Item {
            relative: source.file_name().unwrap().to_string_lossy().into_owned(),
            source: source.to_owned(),
            name: LogicalName::new("a").unwrap(),
            parent: ParentRef::Existing(NodeId::new_random()),
            size: 3,
            change: if modified {
                Change::Modified {
                    node: NodeId::new_random(),
                    revision: Revision::ONE,
                }
            } else {
                Change::New { was_trashed: false }
            },
            moved_from: None,
        }
    }

    #[test]
    fn most_files_modified_at_once_pause_the_folder() {
        let plan = |modified: usize, unchanged| Plan {
            items: (0..modified).map(|_| item(Path::new("a"), true)).collect(),
            unchanged,
            ..Plan::default()
        };
        assert_eq!(pause_needed(&plan(19, 0)), None);
        assert_eq!(pause_needed(&plan(20, 20)), None);
        assert_eq!(
            pause_needed(&plan(21, 20)),
            Some(Paused {
                modified: 21,
                total: 41
            })
        );
    }

    #[test]
    fn a_failed_file_is_tried_again_only_once_changed() {
        let dir = tempfile::tempdir().unwrap();
        let same = dir.path().join("same");
        let changed = dir.path().join("changed");
        fs::write(&same, "one").unwrap();
        fs::write(&changed, "two").unwrap();
        let mut failed = BTreeMap::from([
            ("same".to_owned(), Failed::File(fingerprint(&same).unwrap())),
            ("changed".to_owned(), Failed::File((1, 1))),
            ("deleted".to_owned(), Failed::File((1, 1))),
        ]);
        let mut plan = Plan {
            items: vec![item(&same, false), item(&changed, false)],
            bytes: 6,
            ..Plan::default()
        };

        assert_eq!(without_failed(&mut plan, &mut failed, dir.path()), 1);

        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].relative, "changed");
        assert_eq!(plan.bytes, 3);
        assert_eq!(failed.keys().collect::<Vec<_>>(), ["same"]);
    }

    #[test]
    fn a_failure_survives_a_check_that_leaves_its_file_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("busy");
        fs::write(&file, "one").unwrap();
        let mut failed =
            BTreeMap::from([("busy".to_owned(), Failed::File(fingerprint(&file).unwrap()))]);

        let mut empty = Plan::default();
        assert_eq!(without_failed(&mut empty, &mut failed, dir.path()), 0);
        assert_eq!(failed.len(), 1);

        // A rename of it is not an upload: it goes through.
        let mut renamed = item(&file, false);
        renamed.change = Change::Renamed {
            node: NodeId::new_random(),
            revision: Revision::ONE,
        };
        let mut plan = Plan {
            items: vec![renamed],
            ..Plan::default()
        };
        assert_eq!(without_failed(&mut plan, &mut failed, dir.path()), 0);
        assert_eq!(plan.items.len(), 1);
    }

    #[test]
    fn a_staged_content_stays_failed_until_the_file_differs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        fs::write(&file, "sent").unwrap();
        let content = Failed::Content {
            size: 4,
            sha256: Hash256::from_bytes(Sha256::digest(b"sent").into()),
        };
        let mut failed = BTreeMap::from([("a".to_owned(), content)]);

        // Saved again as it was: a new time, the same content.
        fs::write(&file, "sent").unwrap();
        without_failed(&mut Plan::default(), &mut failed, dir.path());
        assert_eq!(failed.len(), 1);

        fs::write(&file, "else").unwrap();
        without_failed(&mut Plan::default(), &mut failed, dir.path());
        assert!(failed.is_empty());
    }
}
