//! One catalog per schema is kept in the repository, in
//! tests/fixtures/catalog/schema-<N>: schema 11 made by GramVault 0.3.0,
//! schemas 12 (files in parts) and 13 (their upload one part at a time, #87)
//! by the versions that introduced them, and schemas 14 through 22
//! (encrypted archives, key observations, the download queue, Unicode search,
//! no local cache, the fork rule, the changes left out, the downloads of
//! earlier versions and the archive checks) with a protocol 1 archive. Every later version must open each one, migrate it when its
//! schema is newer and find the same archive (#83).
//!
//! A file is made once, by the ignored test below, and never regenerated
//! for a later version: changing it would hide exactly the incompatibility it
//! exists to catch. A new schema gets a new fixture next to these and its
//! number in [FIXTURE_SCHEMAS].
//!
//!     GRAMVAULT_WRITE_CATALOG_FIXTURE=1 cargo test -p gramvault-app --test fake_remote compat_flow::write_ -- --ignored
use super::usecases_flow::{job_of, ops, run_job, settle};
use super::*;
use gramvault_app::usecases::JobProgress;
use gramvault_catalog::FileMetadata;

/// The schemas a fixture was made with, oldest first.
const FIXTURE_SCHEMAS: &[u32] = &[11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22];

fn fixture(schema: u32) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../tests/fixtures/catalog/schema-{schema}/catalog.sqlite3"
    ))
}

fn id(n: u128) -> NodeId {
    NodeId::from_uuid(uuid(0x100 + n)).unwrap()
}

/// What the archive holds once made: id, parent (None for the root), name,
/// whether it is a folder, whether it ended in the trash.
const ARCHIVE: &[(u128, Option<u128>, &str, bool, bool)] = &[
    (1, None, "Documents", true, false),
    (2, Some(1), "report.pdf", false, false),
    (3, Some(1), "notes 2026.txt", false, false),
    (4, None, "Photos", true, false),
    (5, Some(4), "2026", true, false),
    (6, Some(5), "beach.jpg", false, false),
    (7, None, "Café menù.txt", false, false),
    (8, Some(1), "readme.md", false, false),
    (9, None, "Old", true, true),
    (10, Some(9), "draft.txt", false, true),
    (11, None, "temp.bin", false, true),
];

fn content(n: u128, name: &str) -> (u64, Hash256) {
    (
        n as u64 * 1000,
        Hash256::from_bytes(Sha256::digest(name.as_bytes()).into()),
    )
}

#[tokio::test]
#[ignore = "writes the compatibility fixture: run by hand, once per schema"]
async fn write_the_catalog_fixture() {
    if std::env::var_os("GRAMVAULT_WRITE_CATALOG_FIXTURE").is_none() {
        return;
    }
    let rig = Rig::new().await;
    let handle = rig.catalog.handle();
    let vault = rig.seed.vault_id;
    let parent = |p: Option<u128>| p.map_or(rig.seed.root_id, id);
    // As found in the channel: folders and files, some names changed below.
    let made: &[(u128, Option<u128>, &str, bool)] = &[
        (1, None, "Documents", true),
        (2, Some(1), "report.pdf", false),
        (3, Some(1), "notes.txt", false),
        (4, None, "Photos", true),
        (5, Some(4), "2026", true),
        (6, Some(5), "beach.jpg", false),
        (7, None, "Café menù.txt", false),
        (8, None, "readme.md", false),
        (9, None, "Old", true),
        (10, Some(9), "draft.txt", false),
        (11, None, "temp.bin", false),
    ];
    for &(n, p, name, folder) in made {
        if folder {
            handle
                .materialize_directory(vault, id(n), parent(p), LogicalName::new(name).unwrap())
                .await
                .unwrap();
        } else {
            let (size, sha256) = content(n, name);
            handle
                .materialize_file(FileMetadata {
                    vault_id: vault,
                    node_id: id(n),
                    parent_id: parent(p),
                    name: LogicalName::new(name).unwrap(),
                    version_id: VersionId::from_uuid(uuid(0x300 + n)).unwrap(),
                    blob_id: BlobId::from_uuid(uuid(0x200 + n)).unwrap(),
                    sha256,
                    size,
                    created_at: time(),
                })
                .await
                .unwrap();
        }
    }
    // Then edited through the outbox, as the window does: events, operations
    // and a trash job end up in the catalog too.
    ops(&rig)
        .rename(id(3), LogicalName::new("notes 2026.txt").unwrap())
        .await
        .unwrap();
    settle(&rig).await;
    ops(&rig).move_to(id(8), id(1)).await.unwrap();
    settle(&rig).await;
    ops(&rig).trash(id(11)).await.unwrap();
    settle(&rig).await;
    let job = job_of(ops(&rig).trash(id(9)).await.unwrap());
    assert_eq!(run_job(&rig, job).await, JobProgress::Done);

    let schema = handle.info().await.unwrap().schema_version;
    assert_eq!(
        FIXTURE_SCHEMAS.last(),
        Some(&schema),
        "list the new schema in FIXTURE_SCHEMAS"
    );
    let path = rig.path("catalog.sqlite3");
    let Rig {
        dir, catalog, fake, ..
    } = rig;
    catalog.close().unwrap();
    drop(fake);
    let target = fixture(schema);
    assert!(!target.exists(), "an existing fixture is never regenerated");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    // SQLite's online backup: the pages as they are, WAL included, without
    // the catalog's own SQL functions that VACUUM INTO would need.
    let source =
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut copy = Connection::open(&target).unwrap();
    rusqlite::backup::Backup::new(&source, &mut copy)
        .unwrap()
        .run_to_completion(256, std::time::Duration::ZERO, None)
        .unwrap();
    // One self-contained file: reading it never leaves -wal or -shm behind.
    copy.pragma_update(None, "journal_mode", "DELETE").unwrap();
    drop(copy);
    drop(dir);
}

#[tokio::test]
async fn every_kept_catalog_opens_migrates_and_keeps_the_archive() {
    // The schema this version writes: a new catalog has it.
    let current = Rig::new()
        .await
        .catalog
        .handle()
        .info()
        .await
        .unwrap()
        .schema_version;
    assert_eq!(
        FIXTURE_SCHEMAS.last(),
        Some(&current),
        "a new schema needs its fixture"
    );
    for &schema in FIXTURE_SCHEMAS {
        opens_migrates_and_keeps_the_archive(schema, current).await;
    }
}

async fn opens_migrates_and_keeps_the_archive(schema: u32, current: u32) {
    let made_with: u32 =
        Connection::open_with_flags(fixture(schema), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
    assert_eq!(made_with, schema);
    let dir = tempfile::tempdir().unwrap();
    fs::copy(fixture(schema), dir.path().join("catalog.sqlite3")).unwrap();
    // Looked at before it is migrated.
    let listed = gramvault_catalog::CatalogReader::open(&dir.path().join("catalog.sqlite3"))
        .unwrap()
        .file_versions(VaultId::from_uuid(uuid(1)).unwrap(), id(2))
        .unwrap();
    assert_eq!(listed.versions.len(), 1);
    assert!(listed.versions[0].current);
    let catalog = Rig::open_catalog(dir.path());
    let handle = catalog.handle();
    assert_eq!(handle.info().await.unwrap().schema_version, current);
    handle.check_integrity().await.unwrap();
    if current > schema {
        let backups = fs::read_dir(dir.path().join("backups")).map_or(0, |entries| entries.count());
        assert!(backups > 0, "the migration keeps a copy of the old catalog");
    }

    let vault = VaultId::from_uuid(uuid(1)).unwrap();
    let root = NodeId::from_uuid(uuid(2)).unwrap();
    for &(n, parent, name, folder, trashed) in ARCHIVE {
        let node = handle
            .node(vault, id(n))
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{name} is missing"));
        assert_eq!(
            node.name.as_ref().map(|name| name.as_str()),
            Some(name),
            "name of {name}"
        );
        assert_eq!(node.trashed, trashed, "trash state of {name}");
        if !trashed {
            assert_eq!(
                node.parent_id,
                Some(parent.map_or(root, id)),
                "folder of {name}"
            );
        }
        if !folder && !trashed {
            let (size, sha256) = content(n, if n == 3 { "notes.txt" } else { name });
            let found = handle.node_content(vault, id(n)).await.unwrap();
            assert_eq!(
                (found.size, found.sha256),
                (size, sha256),
                "content of {name}"
            );
        }
    }

    // Still a working archive after the upgrade.
    handle
        .materialize_directory(
            vault,
            id(50),
            root,
            LogicalName::new("After the upgrade").unwrap(),
        )
        .await
        .unwrap();
    assert!(handle.node(vault, id(50)).await.unwrap().is_some());
    catalog.close().unwrap();
}
