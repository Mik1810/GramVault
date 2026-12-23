use super::Seen;
use super::*;
use gramvault_domain::{Node, VaultId, VersionId};

/// A folder of this PC and an archive made up to compare it with.
struct Bed {
    dir: tempfile::TempDir,
    vault: VaultId,
    view: SyncView,
    /// What the last check saw on the PC.
    seen: Seen,
    exclude: Exclusions,
}

impl Bed {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            vault: VaultId::new_random(),
            seen: Seen::new(),
            exclude: Exclusions::default(),
            view: SyncView {
                root: NodeId::new_random(),
                tree: Vec::new(),
                pending: Vec::new(),
                trashed: Vec::new(),
            },
        }
    }

    fn local(&self, path: &str, content: &str) {
        let path = self.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn node(&mut self, parent: NodeId, name: &str, content: Option<&str>) -> NodeId {
        let id = NodeId::new_random();
        self.view.tree.push(TreeEntry {
            node: Node {
                id,
                vault_id: self.vault,
                parent_id: Some(parent),
                name: Some(LogicalName::new(name).unwrap()),
                kind: if content.is_some() {
                    NodeKind::File
                } else {
                    NodeKind::Directory
                },
                revision: Revision::ONE,
                trashed: false,
            },
            version_id: content.map(|_| VersionId::new_random()),
            size: content.map(|content| content.len() as u64),
            sha256: content
                .map(|content| Hash256::from_bytes(Sha256::digest(content.as_bytes()).into())),
            uploaded_at: None,
        });
        id
    }

    fn scan(&self, target: NodeId, cache: &HashCache) -> Result<(Plan, HashCache), ScanError> {
        build(
            self.dir.path(),
            target,
            &self.view,
            cache,
            &self.seen,
            &self.exclude,
            &AtomicBool::new(false),
            &mut |_| (),
        )
    }

    fn plan(&self) -> Plan {
        self.scan(self.view.root, &HashCache::new()).unwrap().0
    }
}

fn paths(plan: &Plan) -> Vec<(&str, bool)> {
    let mut paths: Vec<_> = plan
        .items
        .iter()
        .map(|item| {
            (
                item.relative.as_str(),
                matches!(item.change, Change::Modified { .. }),
            )
        })
        .collect();
    paths.sort_unstable();
    paths
}

fn skipped(plan: &Plan) -> Vec<(&str, &str)> {
    let mut skipped: Vec<_> = plan
        .skipped
        .iter()
        .map(|item| (item.relative.as_str(), item.reason.code()))
        .collect();
    skipped.sort_unstable();
    skipped
}

#[test]
fn new_and_modified_files_are_listed_and_nothing_is_removed() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let photos = bed.node(root, "Photos", None);
    bed.node(photos, "same.txt", Some("same"));
    bed.node(photos, "Changed.txt", Some("old!"));
    bed.node(photos, "longer.txt", Some("a"));
    bed.node(root, "only-in-the-archive.txt", Some("kept"));
    bed.local("Photos/same.txt", "same");
    bed.local("Photos/changed.txt", "new!");
    bed.local("Photos/longer.txt", "much longer");
    bed.local("Photos/2026/new.txt", "new");
    bed.local("notes.txt", "note");

    let plan = bed.plan();
    assert_eq!(
        paths(&plan),
        vec![
            ("Photos/2026/new.txt", false),
            ("Photos/changed.txt", true),
            ("Photos/longer.txt", true),
            ("notes.txt", false),
        ]
    );
    assert_eq!(plan.unchanged, 1);
    assert_eq!(plan.bytes, 4 + 11 + 3 + 4);
    assert_eq!(plan.folders.len(), 1);
    assert_eq!(plan.folders[0].relative, "Photos/2026");
    assert_eq!(plan.folders[0].parent, ParentRef::Existing(photos));
    assert_eq!(
        plan.known.get(&photos),
        Some(&(root, LogicalName::new("Photos").unwrap()))
    );
}

#[test]
fn what_cannot_be_copied_is_named_and_what_is_ignored_is_counted() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    bed.node(root, "file-here", None);
    bed.node(root, "folder-here", Some("x"));
    bed.local("file-here", "x");
    bed.local("folder-here/inside.txt", "x");
    bed.local("~$draft.docx", "x");
    bed.local("half.part", "x");

    let plan = bed.plan();
    assert_eq!(
        skipped(&plan),
        vec![("file-here", "kind_clash"), ("folder-here", "kind_clash")]
    );
    assert_eq!(plan.ignored, 2);
    assert!(plan.items.is_empty() && plan.folders.is_empty());
}

/// Two names that differ only in case exist on Linux, never on Windows.
#[cfg(unix)]
#[test]
fn two_local_names_the_archive_takes_for_one_are_both_left_out() {
    let bed = Bed::new();
    bed.local("Album/a.txt", "x");
    bed.local("album/b.txt", "x");
    let plan = bed.plan();
    assert_eq!(
        skipped(&plan),
        vec![("Album", "name_clash"), ("album", "name_clash")]
    );
    assert!(plan.items.is_empty() && plan.folders.is_empty());
}

#[test]
fn what_is_already_queued_is_not_listed_again() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let edited = bed.node(root, "edited.txt", Some("old"));
    let pending_folder = NodeId::new_random();
    let folder_operation = OperationId::new_random();
    let claim = |operation, created, edited, name: &str| PendingClaim {
        operation,
        created,
        edited,
        place: Some((root, LogicalName::new(name).unwrap())),
    };
    bed.view.pending = vec![
        claim(
            OperationId::new_random(),
            Some((NodeId::new_random(), false)),
            None,
            "queued.txt",
        ),
        claim(
            folder_operation,
            Some((pending_folder, true)),
            None,
            "Waiting",
        ),
        PendingClaim {
            operation: OperationId::new_random(),
            created: None,
            edited: Some(edited),
            place: None,
        },
    ];
    bed.local("queued.txt", "x");
    bed.local("edited.txt", "new");
    bed.local("Waiting/inside.txt", "x");

    let plan = bed.plan();
    assert_eq!(plan.queued, 2);
    assert_eq!(paths(&plan), vec![("Waiting/inside.txt", false)]);
    assert!(plan.folders.is_empty());
    assert_eq!(
        plan.items[0].parent,
        ParentRef::Pending {
            node: pending_folder,
            operation: folder_operation
        }
    );
}

#[test]
fn a_name_in_the_trash_is_marked_and_the_target_must_be_a_folder() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    bed.view.trashed = vec![(root, LogicalName::new("back.txt").unwrap())];
    bed.local("back.txt", "x");
    assert_eq!(
        bed.plan().items[0].change,
        Change::New { was_trashed: true }
    );

    let file = bed.node(root, "file", Some("x"));
    for target in [file, NodeId::new_random()] {
        assert_eq!(
            bed.scan(target, &HashCache::new()).unwrap_err(),
            ScanError::TargetMissing
        );
    }
}

#[test]
fn an_unchanged_file_is_not_read_again() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    bed.node(root, "same.txt", Some("same"));
    bed.local("same.txt", "same");
    let (plan, mut cache) = bed.scan(root, &HashCache::new()).unwrap();
    assert_eq!((plan.unchanged, cache.len()), (1, 1));
    // A remembered hash that differs shows it is trusted as it is.
    cache.get_mut("same.txt").unwrap().sha256 = Hash256::from_bytes([0; 32]);
    let (plan, _) = bed.scan(root, &cache).unwrap();
    assert_eq!(paths(&plan), vec![("same.txt", true)]);
}

#[test]
fn a_target_still_on_its_way_takes_the_files() {
    let mut bed = Bed::new();
    let (node, operation) = (NodeId::new_random(), OperationId::new_random());
    bed.view.pending = vec![PendingClaim {
        operation,
        created: Some((node, true)),
        edited: None,
        place: Some((bed.view.root, LogicalName::new("Pictures").unwrap())),
    }];
    bed.local("a.txt", "x");
    let (plan, _) = bed.scan(node, &HashCache::new()).unwrap();
    assert_eq!(plan.items[0].parent, ParentRef::Pending { node, operation });
}

#[test]
fn a_check_can_be_interrupted() {
    let bed = Bed::new();
    bed.local("a.txt", "x");
    let error = build(
        bed.dir.path(),
        bed.view.root,
        &bed.view,
        &HashCache::new(),
        &Seen::new(),
        &Exclusions::default(),
        &AtomicBool::new(true),
        &mut |_| (),
    )
    .unwrap_err();
    assert_eq!(error, ScanError::Cancelled);
}

fn changes(plan: &Plan) -> Vec<(&str, Change)> {
    let mut changes: Vec<_> = plan
        .items
        .iter()
        .map(|item| (item.relative.as_str(), item.change))
        .collect();
    changes.sort_by_key(|change| change.0);
    changes
}

#[test]
fn a_renamed_or_moved_file_is_not_uploaded_again() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let folder = bed.node(root, "album", None);
    let renamed = bed.node(root, "old.txt", Some("first"));
    let moved = bed.node(root, "photo.jpg", Some("second!"));
    bed.local("album/keep.txt", "x");
    let kept = bed.node(folder, "keep.txt", Some("x"));
    bed.local("new.txt", "first");
    bed.local("album/photo.jpg", "second!");
    bed.seen = Seen::from([
        ("old.txt".to_owned(), (renamed, digest("first"))),
        ("photo.jpg".to_owned(), (moved, digest("second!"))),
    ]);

    let plan = bed.plan();

    let revision = Revision::ONE;
    assert_eq!(
        changes(&plan),
        [
            (
                "album/photo.jpg",
                Change::Moved {
                    node: moved,
                    revision
                }
            ),
            (
                "new.txt",
                Change::Renamed {
                    node: renamed,
                    revision
                }
            ),
        ]
    );
    assert_eq!(plan.bytes, 0);
    // Remembered until the rename is applied, so that it is found again.
    assert_eq!(plan.seen.get("old.txt"), Some(&(renamed, digest("first"))));
    assert_eq!(plan.seen.get("album/keep.txt"), Some(&(kept, digest("x"))));
}

#[test]
fn what_is_not_surely_a_rename_is_uploaded() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    bed.node(root, "never-here.txt", Some("aaaa"));
    let one = bed.node(root, "one.txt", Some("same!"));
    let two = bed.node(root, "two.txt", Some("same!"));
    let twice = bed.node(root, "twice.txt", Some("copied"));
    bed.local("a.txt", "aaaa");
    bed.local("b.txt", "same!");
    bed.local("c.txt", "copied");
    bed.local("d.txt", "copied");
    bed.seen = [
        ("one.txt", one, "same!"),
        ("two.txt", two, "same!"),
        ("twice.txt", twice, "copied"),
    ]
    .map(|(path, node, content)| (path.to_owned(), (node, digest(content))))
    .into();

    let plan = bed.plan();

    assert!(
        plan.items
            .iter()
            .all(|item| matches!(item.change, Change::New { .. }))
    );
    assert_eq!(plan.items.len(), 4);
}

fn digest(content: &str) -> Hash256 {
    Hash256::from_bytes(Sha256::digest(content.as_bytes()).into())
}

#[test]
fn a_file_that_differed_here_was_not_renamed_from_that_path() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    bed.node(root, "a.txt", Some("archived"));
    // The PC had another content at a.txt: nothing was remembered for it.
    bed.local("a.txt", "local edit");
    let first = bed.plan();
    assert!(!first.seen.contains_key("a.txt"));
    bed.seen = first.seen;
    fs::remove_file(bed.dir.path().join("a.txt")).unwrap();
    bed.local("b.txt", "archived");

    assert!(matches!(bed.plan().items[0].change, Change::New { .. }));
}

#[test]
fn many_identical_files_are_never_paired() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    for index in 0..2000 {
        let name = format!("old-{index}");
        let node = bed.node(root, &name, Some(""));
        bed.seen.insert(name, (node, digest("")));
        bed.local(&format!("new-{index}"), "");
    }

    let plan = bed.plan();

    assert!(
        plan.items
            .iter()
            .all(|item| matches!(item.change, Change::New { .. }))
    );
}

#[test]
fn a_file_still_here_under_another_spelling_is_not_gone() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let node = bed.node(root, "Report.txt", Some("report"));
    bed.seen = Seen::from([("Report.txt".to_owned(), (node, digest("report")))]);
    bed.local("report.txt", "report");
    bed.local("backup.txt", "report");

    let plan = bed.plan();

    assert!(
        plan.items
            .iter()
            .all(|item| matches!(item.change, Change::New { .. }))
    );
}

#[test]
fn another_file_with_the_same_content_is_not_taken_for_the_one_seen() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    bed.node(root, "a.txt", Some("same"));
    let trashed = NodeId::new_random();
    bed.seen = Seen::from([("a.txt".to_owned(), (trashed, digest("same")))]);
    bed.local("b.txt", "same");

    assert!(matches!(bed.plan().items[0].change, Change::New { .. }));
}

// Two spellings are two files only where names keep their case.
#[cfg(target_os = "linux")]
#[test]
fn a_name_held_by_files_left_out_is_not_gone_either() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let node = bed.node(root, "Report.txt", Some("report"));
    bed.seen = Seen::from([("Report.txt".to_owned(), (node, digest("report")))]);
    // Two spellings the archive takes for one: both are left out.
    bed.local("report.txt", "one");
    bed.local("REPORT.txt", "two");
    bed.local("backup.txt", "report");

    let plan = bed.plan();

    assert!(
        plan.items
            .iter()
            .all(|item| matches!(item.change, Change::New { .. }))
    );
}

// Two spellings are two files only where names keep their case.
#[cfg(target_os = "linux")]
#[test]
fn nothing_below_a_folder_left_out_is_gone() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let album = bed.node(root, "Album", None);
    let photo = bed.node(album, "photo.jpg", Some("photo"));
    bed.seen = Seen::from([("Album/photo.jpg".to_owned(), (photo, digest("photo")))]);
    // Two folders the archive takes for one: neither is looked into.
    bed.local("album/photo.jpg", "photo");
    bed.local("ALBUM/other.jpg", "other");
    bed.local("copy.jpg", "photo");

    let plan = bed.plan();

    assert!(
        plan.items
            .iter()
            .all(|item| matches!(item.change, Change::New { .. }))
    );
}

fn exclusions(folders: &[&str], extensions: &[&str]) -> Exclusions {
    let texts = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>()
    };
    Exclusions::new(&texts(folders), &texts(extensions)).unwrap()
}

#[test]
fn what_the_user_leaves_out_is_counted_and_not_uploaded() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let cache = bed.node(root, "Cache", None);
    bed.node(cache, "kept.bin", Some("in the archive"));
    bed.local("cache/kept.bin", "changed here");
    bed.local("cache/deep/new.bin", "x");
    bed.local("album/disk.ISO", "x");
    bed.local("album/photo.jpg", "x");
    bed.exclude = exclusions(&["Cache"], &["iso"]);

    let plan = bed.plan();
    assert_eq!(paths(&plan), vec![("album/photo.jpg", false)]);
    // The folder once, and the file.
    assert_eq!(plan.excluded, 2);
    assert_eq!(plan.folders.len(), 1);
    assert!(plan.skipped.is_empty());

    bed.exclude = Exclusions::default();
    let plan = bed.plan();
    assert_eq!(
        paths(&plan),
        vec![
            ("album/disk.ISO", false),
            ("album/photo.jpg", false),
            ("cache/deep/new.bin", false),
            ("cache/kept.bin", true),
        ]
    );
}

#[test]
fn what_is_left_out_is_not_renamed_in_the_archive() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let raw = bed.node(root, "raw", None);
    bed.node(raw, "a.bin", Some("first"));
    bed.node(root, "b.iso", Some("second"));
    bed.local("raw/a.bin", "first");
    bed.local("b.iso", "second");
    bed.seen = bed.plan().seen;
    // Both left out, then both renamed on this PC to names that are not.
    bed.exclude = exclusions(&["raw"], &["iso"]);
    fs::rename(bed.dir.path().join("raw"), bed.dir.path().join("other")).unwrap();
    fs::rename(bed.dir.path().join("b.iso"), bed.dir.path().join("b.img")).unwrap();

    let plan = bed.plan();
    assert!(
        plan.items
            .iter()
            .all(|item| matches!(item.change, Change::New { .. }))
    );
    assert_eq!(paths(&plan), vec![("b.img", false), ("other/a.bin", false)]);
}
