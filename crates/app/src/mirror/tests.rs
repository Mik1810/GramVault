use super::*;
use gramvault_domain::{LogicalName, Node, Revision};

pub(crate) fn id(n: u128) -> NodeId {
    NodeId::from_uuid(uuid::Uuid::from_u128(0x52_0000 + n)).unwrap()
}

pub(crate) fn vault() -> VaultId {
    VaultId::from_uuid(uuid::Uuid::from_u128(0x52)).unwrap()
}

pub(crate) const ROOT: u128 = 0;

fn entry(n: u128, parent: u128, name: &str, kind: NodeKind, version: u128) -> TreeEntry {
    TreeEntry {
        node: Node {
            id: id(n),
            vault_id: vault(),
            parent_id: Some(id(parent)),
            name: Some(LogicalName::new(name).unwrap()),
            kind,
            revision: Revision::new(1).unwrap(),
            trashed: false,
        },
        version_id: (kind == NodeKind::File)
            .then(|| VersionId::from_uuid(uuid::Uuid::from_u128(0x5200 + version)).unwrap()),
        size: (kind == NodeKind::File).then_some(n as u64 * 10),
        sha256: None,
        uploaded_at: None,
    }
}

pub(crate) fn dir(n: u128, parent: u128, name: &str) -> TreeEntry {
    entry(n, parent, name, NodeKind::Directory, 0)
}

pub(crate) fn file(n: u128, parent: u128, name: &str) -> TreeEntry {
    entry(n, parent, name, NodeKind::File, n)
}

fn path(snapshot: &Snapshot, n: u128) -> String {
    snapshot.items[&id(n)]
        .path
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn paths_are_windows_safe_unique_per_folder_and_unreachable_nodes_are_left_out() {
    let snapshot = Snapshot::from_tree(
        id(ROOT),
        vec![
            dir(1, ROOT, "Docs"),
            file(2, 1, "report.pdf"),
            file(3, 1, "Report.PDF"),
            file(4, 1, "a:b?.txt"),
            file(5, ROOT, "con.txt"),
            file(6, 99, "orphan.txt"),
        ],
    );
    assert_eq!(path(&snapshot, 1), "Docs");
    // Windows compares names ignoring case: the second spelling is numbered.
    assert_eq!(path(&snapshot, 2), "Docs/report.pdf");
    assert_eq!(path(&snapshot, 3), "Docs/Report (1).PDF");
    assert_eq!(path(&snapshot, 4), "Docs/a_b_.txt");
    assert_eq!(path(&snapshot, 5), "_con.txt");
    assert!(
        !snapshot.items.contains_key(&id(6)),
        "a node outside the tree has no path"
    );
    assert_eq!(snapshot.items[&id(2)].size, 20);
    assert_eq!(snapshot.items[&id(1)].size, 0);
}

#[test]
fn diff_lists_removals_moves_additions_and_new_content_once() {
    let old = Snapshot::from_tree(
        id(ROOT),
        vec![
            dir(1, ROOT, "Docs"),
            file(2, 1, "a.txt"),
            dir(3, 1, "Inner"),
            file(4, 3, "deep.txt"),
            dir(5, ROOT, "Old"),
            file(6, 5, "x.txt"),
            file(7, ROOT, "b.txt"),
        ],
    );
    let mut renamed_with_content = file(7, ROOT, "c.txt");
    renamed_with_content.version_id =
        Some(VersionId::from_uuid(uuid::Uuid::from_u128(0x9999)).unwrap());
    let new = Snapshot::from_tree(
        id(ROOT),
        vec![
            // Docs renamed: its contents follow and are not listed.
            dir(1, ROOT, "Papers"),
            file(2, 1, "a.txt"),
            dir(3, 1, "Inner"),
            file(4, 3, "deep.txt"),
            // Old and what it held are gone: only the folder is listed.
            renamed_with_content,
            file(8, 1, "new.txt"),
        ],
    );
    let changes = diff(&old, &new);
    let describe: Vec<String> = changes
        .iter()
        .map(|change| match change {
            Change::Removed(item) => format!("removed {}", item.path.display()),
            Change::Moved { from, item } => {
                format!("moved {} -> {}", from.display(), item.path.display())
            }
            Change::Added(item) => format!("added {}", item.path.display()),
            Change::Updated(item) => format!("updated {}", item.path.display()),
        })
        .map(|line| line.replace('\\', "/"))
        .collect();
    assert_eq!(
        describe,
        [
            "removed Old",
            "moved Docs -> Papers",
            "moved b.txt -> c.txt",
            "added Papers/new.txt",
            "updated c.txt",
        ]
    );
}

#[test]
fn a_folder_path_leads_to_its_node_and_the_empty_path_to_the_root() {
    let snapshot = Snapshot::from_tree(
        id(ROOT),
        vec![
            dir(1, ROOT, "Docs"),
            dir(2, 1, "Inner"),
            file(3, 1, "a.txt"),
        ],
    );
    assert_eq!(snapshot.folder_at(Path::new("")), Some(id(ROOT)));
    assert_eq!(
        snapshot.folder_at(&Path::new("Docs").join("Inner")),
        Some(id(2))
    );
    assert_eq!(
        snapshot.folder_at(&Path::new("Docs").join("a.txt")),
        None,
        "a file is not a folder"
    );
    assert_eq!(snapshot.folder_at(Path::new("Nope")), None);
}

#[test]
fn an_unchanged_archive_has_no_changes() {
    let tree = || vec![dir(1, ROOT, "Docs"), file(2, 1, "a.txt")];
    let old = Snapshot::from_tree(id(ROOT), tree());
    let new = Snapshot::from_tree(id(ROOT), tree());
    assert!(diff(&old, &new).is_empty());
}

#[test]
fn hydration_requests_reach_the_driver_in_order_and_a_closed_receiver_cancels() {
    let queue = Hydrations::default();
    let first = queue.request(vault(), id(1), None);
    let second = queue.request(vault(), id(2), None);
    let taken = queue.take();
    assert_eq!(
        taken.iter().map(|request| request.node).collect::<Vec<_>>(),
        [id(1), id(2)]
    );
    assert!(queue.take().is_empty(), "each request is taken once");
    let one = Hydration::new(taken.into_iter().next().unwrap());
    assert!(one.send(HydrationEvent::Progress {
        downloaded: 1,
        total: 2
    }));
    assert_eq!(
        first.try_recv().unwrap(),
        HydrationEvent::Progress {
            downloaded: 1,
            total: 2
        }
    );
    drop(first);
    assert!(
        !one.send(HydrationEvent::Progress {
            downloaded: 2,
            total: 2
        }),
        "nobody listens: the driver drops it"
    );
    drop(second);
}

#[test]
fn archive_names_are_kept_and_updated_only_when_they_change() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("accounts/7")).unwrap();
    remember_names(
        dir.path(),
        7,
        &[(-100, "Mik's Storage".into()), (-200, "  ".into())],
    )
    .unwrap();
    let saved = saved_names(dir.path(), 7);
    assert_eq!(saved.get(&-100).map(String::as_str), Some("Mik's Storage"));
    assert!(!saved.contains_key(&-200), "a blank title is not kept");
    remember_names(dir.path(), 7, &[(-100, "Work".into())]).unwrap();
    assert_eq!(
        saved_names(dir.path(), 7).get(&-100).map(String::as_str),
        Some("Work")
    );
    assert!(
        archives(dir.path(), 7).unwrap().is_empty(),
        "no vaults folder: no archives"
    );
}
