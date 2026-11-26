use super::*;
use gramvault_app::{
    cache::{BlobCache, CacheConfig},
    folders::{MANIFEST, Manifest, Outcome, export_folder, verify_export},
    transfers::DownloadService,
};
use gramvault_catalog::FileMetadata;

async fn put_file(rig: &Rig, parent: NodeId, name: &str, bytes: &[u8]) -> (NodeId, RemoteLocator) {
    let SendOutcome::Confirmed(locator) = rig
        .fake
        .send_document(Document {
            chat: rig.chat(),
            caption: format!("fixture {name}"),
            source: DocumentSource::Control(bytes.to_vec()),
        })
        .await
    else {
        panic!("fixture document not confirmed");
    };
    let node = NodeId::new_random();
    let blob = BlobId::new_random();
    rig.catalog
        .handle()
        .materialize_file(FileMetadata {
            vault_id: rig.seed.vault_id,
            node_id: node,
            parent_id: parent,
            name: LogicalName::new(name).unwrap(),
            version_id: VersionId::new_random(),
            blob_id: blob,
            sha256: Hash256::from_bytes(Sha256::digest(bytes).into()),
            size: bytes.len() as u64,
            created_at: time(),
        })
        .await
        .unwrap();
    Connection::open(rig.path("catalog.sqlite3"))
        .unwrap()
        .execute(
            "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,'unknown')",
            rusqlite::params![
                rig.seed.vault_id.as_bytes(),
                blob.as_bytes(),
                rig.seed.chat_id,
                locator.message_id.get()
            ],
        )
        .unwrap();
    (node, locator)
}

async fn put_dir(rig: &Rig, parent: NodeId, name: &str) -> NodeId {
    let id = NodeId::new_random();
    rig.catalog
        .handle()
        .materialize_directory(
            rig.seed.vault_id,
            id,
            parent,
            LogicalName::new(name).unwrap(),
        )
        .await
        .unwrap();
    id
}

fn downloads(rig: &Rig) -> DownloadService {
    let cache = BlobCache::open(
        rig.catalog.handle(),
        rig.seed.vault_id,
        CacheConfig {
            root: rig.path("cache"),
            open_copies: rig.path("open-copies"),
            budget_bytes: 1 << 20,
        },
    )
    .unwrap();
    DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache)
}

#[tokio::test]
async fn folder_export_is_a_verifiable_tree_with_mapped_names_and_partial_results() {
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    let nested = put_dir(&rig, docs, "nested").await;
    put_dir(&rig, docs, "empty").await;
    put_file(&rig, docs, "report.txt", b"report bytes\n").await;
    put_file(&rig, nested, "deep.bin", &[7; 300]).await;
    put_file(&rig, docs, "a:b.txt", b"colon\n").await;
    put_file(&rig, docs, "CON.txt", b"device\n").await;
    // Collides with the mapped name of "a:b.txt" (case-insensitive names
    // are already unique in the catalog).
    put_file(&rig, docs, "A_B.txt", b"underscore\n").await;
    put_file(&rig, docs, "gramvault-export.json", b"user file\n").await;
    let (_, lost) = put_file(&rig, docs, "lost.txt", b"gone\n").await;
    rig.fake.delete(lost);

    let out = rig.path("export-target");
    fs::create_dir(&out).unwrap();
    fs::create_dir(out.join("Docs")).unwrap(); // an existing folder is never merged
    let service = downloads(&rig);
    let report = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert_eq!(report.root, out.join("Docs (1)"));
    assert!(
        !report.complete,
        "the missing copy makes the export partial"
    );
    assert_eq!(report.summary.failed, 1);
    assert_eq!(report.summary.renamed, 4);
    let root = &report.root;
    assert_eq!(
        fs::read(root.join("report.txt")).unwrap(),
        b"report bytes\n"
    );
    assert_eq!(
        fs::read(root.join("nested/deep.bin")).unwrap(),
        vec![7; 300]
    );
    assert!(root.join("empty").is_dir());
    assert_eq!(fs::read(root.join("a_b.txt")).unwrap(), b"colon\n");
    assert_eq!(fs::read(root.join("A_B (1).txt")).unwrap(), b"underscore\n");
    assert_eq!(fs::read(root.join("_CON.txt")).unwrap(), b"device\n");
    assert!(root.join("gramvault-export (1).json").is_file());

    let manifest: Manifest =
        serde_json::from_slice(&fs::read(root.join(MANIFEST)).unwrap()).unwrap();
    let head = rig.catalog.handle().vault(rig.seed.vault_id).await.unwrap();
    assert_eq!(
        (manifest.head_seq, manifest.head_hash),
        (head.head_seq, head.head_hash)
    );
    assert_eq!(manifest.root_node_id, docs);
    let lost_entry = manifest
        .entries
        .iter()
        .find(|e| e.path == "lost.txt")
        .unwrap();
    assert_eq!(lost_entry.outcome, Outcome::Missing);
    let mapped = manifest
        .entries
        .iter()
        .find(|e| e.path == "a_b.txt")
        .unwrap();
    assert_eq!(mapped.original_name.as_deref(), Some("a:b.txt"));

    // Offline check from the manifest alone: no catalog, no Telegram.
    drop(service);
    let verified = verify_export(root).unwrap();
    assert!(verified.mismatched.is_empty(), "{:?}", verified.mismatched);
    assert_eq!(verified.incomplete, vec!["lost.txt".to_string()]);
    assert_eq!(verified.verified, manifest.summary.ok);
    fs::write(root.join("nested/deep.bin"), [8; 300]).unwrap();
    assert_eq!(
        verify_export(root).unwrap().mismatched,
        vec!["nested/deep.bin".to_string()]
    );
}
