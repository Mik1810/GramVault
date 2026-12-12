use super::*;
use gramvault_domain::{BlobId, Revision, VaultId, VersionId};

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
    assert_eq!(kind(&changes[3].action), "other", "never made again");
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
