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
    holds: Vec<Hold>,
    exclude: Exclusions,
}

impl Bed {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            vault: VaultId::new_random(),
            seen: Seen::new(),
            holds: Vec::new(),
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
            &self.holds,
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
        source: None,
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
            source: None,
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
        source: None,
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
        &[],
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

fn given_up(contents: &[&str]) -> Vec<(u64, Hash256)> {
    contents
        .iter()
        .map(|content| (content.len() as u64, digest(content)))
        .collect()
}

impl Bed {
    /// `node`, restored to what the archive has now, gave up `contents`.
    fn hold(&mut self, node: NodeId, path: &str, contents: &[&str]) -> VersionId {
        let entry = self.view.tree.iter().find(|entry| entry.node.id == node);
        let version = entry.unwrap().version_id.unwrap();
        self.holds.push(Hold {
            node,
            version,
            replaced: given_up(contents),
            path: Some(path.to_owned()),
        });
        version
    }
}

#[test]
fn a_restored_file_is_left_alone_until_it_changes_here() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let node = bed.node(root, "notes.txt", Some("old"));
    let version = bed.hold(node, "notes.txt", &["new", "much newer"]);

    // Of the size of the archive's content or of another.
    for content in ["new", "much newer"] {
        bed.local("notes.txt", content);
        let plan = bed.plan();
        assert_eq!(plan.held, ["notes.txt"]);
        assert!(plan.items.is_empty() && plan.skipped.is_empty());
        assert_eq!((plan.unchanged, plan.bytes), (0, 0));
        assert!(plan.released.is_empty() && plan.seen.is_empty());
    }
    for (content, modified) in [("own", true), ("another size", true), ("old", false)] {
        bed.local("notes.txt", content);
        let plan = bed.plan();
        assert_eq!(!plan.items.is_empty(), modified, "{content}");
        assert_eq!(plan.unchanged, u64::from(!modified));
        assert_eq!(plan.released, [version], "{content}");
        assert!(plan.held.is_empty());
    }
}

#[test]
fn a_hold_counts_only_for_the_version_the_archive_has_now() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let node = bed.node(root, "notes.txt", Some("old"));
    bed.local("notes.txt", "new");
    // The restore never got there, or a newer version came after it.
    bed.hold(node, "notes.txt", &["new"]);
    bed.holds[0].version = VersionId::new_random();
    let plan = bed.plan();
    assert_eq!(paths(&plan), [("notes.txt", true)]);
    assert!(plan.held.is_empty() && plan.released.is_empty());
    // One in force beside it does count.
    bed.hold(node, "notes.txt", &["new"]);
    assert_eq!(bed.plan().held, ["notes.txt"]);
}

#[test]
fn a_held_file_is_read_again_even_when_it_looks_the_same() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let node = bed.node(root, "notes.txt", Some("old"));
    bed.hold(node, "notes.txt", &["new"]);
    bed.local("notes.txt", "own");
    let mut cache = bed.scan(root, &HashCache::new()).unwrap().1;
    cache.get_mut("notes.txt").unwrap().sha256 = digest("new");
    let (plan, cache) = bed.scan(root, &cache).unwrap();
    assert_eq!(paths(&plan), [("notes.txt", true)]);
    assert_eq!(cache["notes.txt"].sha256, digest("own"));
}

#[test]
fn a_hold_ends_only_for_a_file_surely_gone() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let album = bed.node(root, "Album", None);
    let gone = bed.node(album, "gone.txt", Some("old"));
    let gone = bed.hold(gone, "Album/gone.txt", &["new"]);
    let out = bed.node(root, "Out", None);
    let left_out = bed.node(out, "kept.txt", Some("old"));
    bed.hold(left_out, "Out/kept.txt", &["new"]);
    let disk = bed.node(root, "disk.iso", Some("old"));
    bed.hold(disk, "disk.iso", &["new"]);
    // A folder in the place of a file, and a file in that of a folder.
    let clash = bed.node(root, "clash", Some("old"));
    bed.hold(clash, "clash", &["new"]);
    let above = bed.node(root, "above", None);
    let below = bed.node(above, "below.txt", Some("old"));
    bed.hold(below, "above/below.txt", &["new"]);
    bed.exclude = exclusions(&["Out"], &["iso"]);
    bed.local("Album/other.txt", "other");
    bed.local("clash/file.txt", "x");
    bed.local("above", "a file");
    assert_eq!(bed.plan().released, [gone]);

    // The folder empty, as a disk not mounted, then gone.
    fs::remove_file(bed.dir.path().join("Album/other.txt")).unwrap();
    assert!(bed.plan().released.is_empty());
    fs::remove_dir_all(bed.dir.path().join("Album")).unwrap();
    assert_eq!(bed.plan().released, [gone]);
    for name in ["clash", "above"] {
        let path = bed.dir.path().join(name);
        fs::remove_dir_all(&path)
            .or_else(|_| fs::remove_file(&path))
            .unwrap();
    }
    assert!(bed.plan().released.is_empty(), "nothing here at all");
}

#[test]
fn a_held_file_moved_in_the_archive_is_still_held_when_it_comes_back() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let node = bed.node(root, "notes.txt", Some("old"));
    let other = bed.node(root, "Other", None);
    bed.hold(node, "notes.txt", &["new"]);
    bed.local("notes.txt", "new");
    let place = |bed: &mut Bed, parent| {
        let entry = bed.view.tree.iter_mut().find(|e| e.node.id == node);
        entry.unwrap().node.parent_id = Some(parent);
    };
    place(&mut bed, other);
    let moved = bed.plan();
    assert!(moved.released.is_empty(), "not at its new place here");
    bed.local("Other/notes.txt", "another file");
    assert!(bed.plan().released.is_empty());
    place(&mut bed, root);
    assert_eq!(bed.plan().held, ["notes.txt"]);
}

/// The file cannot be read while another program writes it again.
#[cfg(windows)]
#[test]
fn a_held_file_that_cannot_be_read_stays_held_whatever_its_size() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut bed = Bed::new();
    let root = bed.view.root;
    let node = bed.node(root, "notes.txt", Some("old"));
    bed.hold(node, "notes.txt", &["new"]);
    bed.local("notes.txt", "a size not known");
    let open = fs::OpenOptions::new()
        .write(true)
        .share_mode(0)
        .open(bed.dir.path().join("notes.txt"))
        .unwrap();
    let plan = bed.plan();
    assert_eq!(skipped(&plan), [("notes.txt", "unreadable")]);
    assert!(plan.released.is_empty() && plan.items.is_empty());
    drop(open);
    assert_eq!(bed.plan().released.len(), 1);
}

#[test]
fn a_restore_over_another_gives_up_both_contents() {
    let node = NodeId::new_random();
    let [first, second, failed, third] = [(); 4].map(|()| VersionId::new_random());
    let contents = given_up(&["b", "a", "c"]);
    let mut memory = super::super::Memory::default();
    // B given up for A, then A for C: the PC may still have B.
    memory.hold(node, first, VersionId::new_random(), contents[0], None);
    memory.hold(node, failed, first, contents[1], None);
    memory.hold(node, second, first, contents[1], None);
    assert_eq!(memory.holds.len(), 3, "the one in force stays");
    assert_eq!(memory.holds[2].replaced, [contents[1], contents[0]]);
    memory.hold(node, third, second, contents[2], None);
    assert_eq!(
        memory.holds[3].replaced,
        [contents[2], contents[1], contents[0]]
    );
    // Not from a hold of another file, nor from one not in force.
    memory.hold(NodeId::new_random(), first, second, contents[2], None);
    assert_eq!(memory.holds.last().unwrap().replaced, [contents[2]]);
}

/// Told apart only where names differ by case.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_spelled_otherwise_here_does_not_look_gone() {
    let mut bed = Bed::new();
    let root = bed.view.root;
    let album = bed.node(root, "Album", None);
    let node = bed.node(album, "notes.txt", Some("old"));
    bed.hold(node, "Album/notes.txt", &["new"]);
    bed.local("album/notes.txt", "new");
    bed.local("other.txt", "other");
    assert_eq!(bed.plan().held, ["album/notes.txt"]);
    fs::remove_file(bed.dir.path().join("album/notes.txt")).unwrap();
    assert!(bed.plan().released.is_empty());
}

#[cfg(windows)]
#[test]
fn a_computer_that_is_gone_does_not_make_its_files_look_gone() {
    let told = |code| not_there(&std::io::Error::from_raw_os_error(code));
    assert!(told(2) && told(3));
    assert!(!told(15) && !told(53) && !told(67) && !told(64));
}
