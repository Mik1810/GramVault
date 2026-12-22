use super::*;
use gramvault_domain::{Node, VaultId, VersionId};

/// A folder of this PC and an archive made up to compare it with.
struct Bed {
    dir: tempfile::TempDir,
    vault: VaultId,
    view: SyncView,
}

impl Bed {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            vault: VaultId::new_random(),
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
        &AtomicBool::new(true),
        &mut |_| (),
    )
    .unwrap_err();
    assert_eq!(error, ScanError::Cancelled);
}
