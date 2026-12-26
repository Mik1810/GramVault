use super::*;
use gramvault_domain::{VaultId, VersionId};

fn name(text: &str) -> LogicalName {
    LogicalName::new(text).unwrap()
}

fn entry(action: Action, source: Option<&str>) -> LeftOutEntry {
    let operation_id = OperationId::new_random();
    let intention = Intention::new(
        Command {
            operation_id,
            vault_id: VaultId::new_random(),
            action,
        },
        match source {
            Some(path) => DataPlan::Upload {
                source: PathBuf::from(path),
            },
            None => DataPlan::None,
        },
    );
    LeftOutEntry {
        operation_id,
        kind: "test".into(),
        payload_json: serde_json::to_string(&intention).unwrap(),
        sent: false,
        left_at: "2026-12-12T11:00:00Z".into(),
    }
}

#[test]
fn renames_and_moves_of_a_node_made_here_fold_into_its_creation() {
    let (root, folder, file, other) = (
        NodeId::new_random(),
        NodeId::new_random(),
        NodeId::new_random(),
        NodeId::new_random(),
    );
    let create_folder = entry(
        Action::CreateDirectory {
            node_id: folder,
            parent_id: root,
            name: name("Viaggio"),
        },
        None,
    );
    let upload = entry(
        Action::CreateFile {
            node_id: file,
            parent_id: folder,
            name: name("foto.jpg"),
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
        },
        Some("/tmp/foto.jpg"),
    );
    let rename_folder = entry(
        Action::Rename {
            node_id: folder,
            expected_revision: Revision::ONE,
            name: name("Viaggio Lisbona"),
        },
        None,
    );
    let move_file = entry(
        Action::Move {
            node_id: file,
            expected_revision: Revision::ONE,
            parent_id: root,
        },
        None,
    );
    let rename_other = entry(
        Action::Rename {
            node_id: other,
            expected_revision: Revision::ONE,
            name: name("Ricette di casa.md"),
        },
        None,
    );
    let ids = [
        create_folder.operation_id,
        upload.operation_id,
        rename_folder.operation_id,
        move_file.operation_id,
        rename_other.operation_id,
    ];
    let broken = LeftOutEntry {
        payload_json: "{}".into(),
        ..entry(
            Action::Trash {
                node_id: other,
                expected_revision: Revision::ONE,
            },
            None,
        )
    };
    let changes = fold(vec![
        create_folder,
        upload,
        rename_folder,
        move_file,
        rename_other,
        broken,
    ]);

    assert_eq!(changes.len(), 4, "two folded, an unreadable one kept");
    assert!(matches!(
        &changes[0].action,
        Action::CreateDirectory { name, .. } if name.as_str() == "Viaggio Lisbona"
    ));
    assert_eq!(changes[0].folded, vec![ids[2]]);
    assert!(matches!(
        &changes[1].action,
        Action::CreateFile { parent_id, .. } if *parent_id == root
    ));
    assert_eq!(changes[1].folded, vec![ids[3]]);
    assert_eq!(
        changes[1].source.as_deref(),
        Some(std::path::Path::new("/tmp/foto.jpg"))
    );
    assert_eq!(changes[2].entry.operation_id, ids[4]);
    assert_eq!(kind(&changes[3]), "other", "never made again");
}

#[test]
fn a_taken_name_gets_a_number_before_the_extension() {
    let numbered_text = |text: &str, number, file| {
        numbered(&name(text), number, file).map(|name| name.as_str().to_owned())
    };
    assert_eq!(
        numbered_text("foto.png", 1, true).as_deref(),
        Some("foto.png")
    );
    assert_eq!(
        numbered_text("foto.png", 2, true).as_deref(),
        Some("foto (2).png")
    );
    assert_eq!(
        numbered_text("archivio.tar.gz", 3, true).as_deref(),
        Some("archivio.tar (3).gz")
    );
    assert_eq!(
        numbered_text(".bashrc", 2, true).as_deref(),
        Some(".bashrc (2)")
    );
    assert_eq!(
        numbered_text("Versione 1.2", 2, false).as_deref(),
        Some("Versione 1.2 (2)")
    );
}

#[test]
fn trashing_a_folder_made_here_waits_for_what_is_inside_it() {
    let (root, trip, day, photo, other) = (
        NodeId::new_random(),
        NodeId::new_random(),
        NodeId::new_random(),
        NodeId::new_random(),
        NodeId::new_random(),
    );
    let made_node = |parent| Made {
        node: NodeId::new_random(),
        last: OperationId::new_random(),
        revision: Revision::ONE,
        parent,
    };
    let made: HashMap<NodeId, Made> = [
        (trip, made_node(root)),
        (day, made_node(trip)),
        (photo, made_node(day)),
        (other, made_node(root)),
    ]
    .into_iter()
    .collect();
    let mut below = made_below(&made, trip);
    below.sort();
    let mut expected = vec![made[&day].last, made[&photo].last];
    expected.sort();
    assert_eq!(below, expected, "the whole subtree, not the folder itself");
    assert!(made_below(&made, photo).is_empty());
    assert!(
        made_below(&made, root).len() == 4,
        "everything made under the root"
    );
}

#[test]
fn a_restored_version_is_told_from_an_uploaded_one() {
    let version = |source| {
        let action = Action::AddFileVersion {
            node_id: NodeId::new_random(),
            expected_revision: Revision::ONE,
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
        };
        fold(vec![entry(action, source)]).remove(0)
    };
    let (restored, uploaded) = (version(None), version(Some("/tmp/notes.txt")));
    assert_eq!(kind(&restored), "restore_version");
    assert!(matches!(
        restored.action,
        Action::AddFileVersion { blob_id, .. } if restored.restored() == Some(blob_id)
    ));
    assert_eq!(kind(&uploaded), "version");
    assert_eq!(uploaded.restored(), None, "its file is still needed");
}

#[test]
fn a_restore_after_another_version_in_the_list_is_not_already_done() {
    let node = NodeId::new_random();
    let version = |node_id, source| {
        entry(
            Action::AddFileVersion {
                node_id,
                expected_revision: Revision::ONE,
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
            source,
        )
    };
    // Another file, B uploaded, then A restored: today's content is A, but
    // not once B is made again.
    let changes = fold(vec![
        version(NodeId::new_random(), Some("/tmp/other")),
        version(node, Some("/tmp/b")),
        version(node, None),
    ]);
    assert!(!content_changes_before(&changes, &changes[1], node));
    assert!(content_changes_before(&changes, &changes[2], node));
}
