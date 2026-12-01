use super::*;
use gramvault_catalog::{Catalog, CatalogOptions, FileMetadata, VaultSeed};
use gramvault_domain::{BlobId, Hash256, LogicalName, VaultPolicy, WriterId};
use gramvault_platform::lock::WriterLock;
use gramvault_protocol::scalars::Timestamp;

#[test]
fn missing_root_and_unlisted_sources_do_not_create_a_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent");
    let mut browser = Browser::new(missing.clone());
    assert!(browser.sources().unwrap().is_empty());
    assert!(matches!(
        browser.view(ViewRequest {
            source: Source {
                account: "1".into(),
                vault: VaultId::new_random()
            },
            folder: None,
            prefix: None,
            cursor: None,
            trash: false,
            sort: None,
            descending: false,
        }),
        Err(CatalogError::NotFound)
    ));
    assert!(!missing.exists());
}

#[tokio::test]
async fn existing_catalog_supports_navigation_search_paging_and_stale_cursors() {
    let dir = tempfile::tempdir().unwrap();
    let root = NodeId::new_random();
    let vault = VaultId::new_random();
    let paths = AppPaths::for_vault(dir.path(), i64::MAX, vault.as_uuid()).unwrap();
    let lock = WriterLock::acquire(&paths.vault_root).unwrap();
    paths.create_directories().unwrap();
    let writer = Catalog::open_with_guard(
        CatalogOptions::new(paths.catalog.join("catalog.sqlite3"), paths.backups),
        lock,
    )
    .unwrap();
    let handle = writer.handle();
    handle
        .create_local_vault(VaultSeed {
            vault_id: vault,
            account_id: i64::MAX,
            chat_id: -100123,
            root_id: root,
            writer_id: WriterId::new_random(),
            genesis_hash: Hash256::from_bytes([1; 32]),
            policy: VaultPolicy::default(),
        })
        .await
        .unwrap();
    let docs = NodeId::new_random();
    handle
        .materialize_directory(vault, docs, root, LogicalName::new("Documenti").unwrap())
        .await
        .unwrap();
    let version = VersionId::new_random();
    handle
        .materialize_file(FileMetadata {
            vault_id: vault,
            node_id: NodeId::new_random(),
            parent_id: docs,
            name: LogicalName::new("Ésempio.pdf").unwrap(),
            version_id: version,
            blob_id: BlobId::new_random(),
            sha256: Hash256::from_bytes([2; 32]),
            size: 9_007_199_254_740_993,
            created_at: Timestamp::parse("2026-11-07T10:00:00Z").unwrap(),
        })
        .await
        .unwrap();
    for index in 0..200 {
        handle
            .materialize_directory(
                vault,
                NodeId::new_random(),
                root,
                LogicalName::new(format!("Item-{index:03}")).unwrap(),
            )
            .await
            .unwrap();
    }
    let mut browser = Browser::new(dir.path().to_owned());
    let source = Source {
        account: i64::MAX.to_string(),
        vault,
    };
    assert_eq!(browser.sources().unwrap(), std::slice::from_ref(&source));
    let request = |folder, prefix, cursor| ViewRequest {
        source: source.clone(),
        folder,
        prefix,
        cursor,
        trash: false,
        sort: None,
        descending: false,
    };
    let first = browser.view(request(None, None, None)).unwrap();
    assert_eq!(first.path[0].id, root);
    assert_eq!(first.entries.len(), 200);
    assert_eq!(first.entries[0].id, docs);
    let second = browser.view(request(None, None, first.next)).unwrap();
    assert_eq!(second.entries[0].name, "Item-199");
    assert!(second.next.is_none());
    // The first page of a longer folder carries the whole count.
    assert_eq!(first.total, Some(200 + second.entries.len() as u64));
    assert_eq!(second.total, None);
    let folder = browser.view(request(Some(docs), None, None)).unwrap();
    assert_eq!(
        folder.path.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [root, docs]
    );
    assert_eq!(folder.entries[0].version_id, Some(version));
    assert_eq!(folder.entries[0].bytes.as_deref(), Some("9007199254740993"));
    assert_eq!(folder.entries[0].availability, Some("unknown"));
    let search = browser
        .view(request(None, Some("e\u{301}S".into()), None))
        .unwrap();
    assert_eq!(search.entries.len(), 1);
    assert_eq!(search.entries[0].name, "Ésempio.pdf");
    assert_eq!(search.entries[0].parent_id, Some(docs));
    handle
        .materialize_directory(
            vault,
            NodeId::new_random(),
            root,
            LogicalName::new("Nuovo").unwrap(),
        )
        .await
        .unwrap();
    assert!(matches!(
        browser.view(request(None, None, first.next)),
        Err(CatalogError::StaleCursor)
    ));
    // The trash view ignores the folder and lists only trashed nodes.
    let trash = browser
        .view(ViewRequest {
            trash: true,
            ..request(Some(docs), None, None)
        })
        .unwrap();
    assert_eq!(
        trash.path.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [root]
    );
    assert!(trash.entries.is_empty());
    // Mark the folder as trashed the way the catalog tests do: it leaves the
    // folder listing and appears in the trash view, wherever it was.
    let raw = rusqlite::Connection::open(paths.catalog.join("catalog.sqlite3")).unwrap();
    // Same definition as the catalog connection: the schema triggers use it.
    raw.create_scalar_function(
        "gv_name_key",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let text: String = ctx.get(0)?;
            LogicalName::new(text)
                .map(|name| name.key().as_str().to_owned())
                .map_err(|error| rusqlite::Error::UserFunctionError(Box::new(error)))
        },
    )
    .unwrap();
    // The index for sorting by type uses it too.
    raw.create_scalar_function(
        "gv_extension",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let key: String = ctx.get(0)?;
            Ok(match key.rfind('.') {
                Some(dot) if dot > 0 => key[dot + 1..].to_owned(),
                _ => String::new(),
            })
        },
    )
    .unwrap();
    raw.execute(
        "UPDATE nodes SET deleted_at='2026-11-28' WHERE node_id=?1",
        [docs.as_bytes()],
    )
    .unwrap();
    let trash = browser
        .view(ViewRequest {
            trash: true,
            ..request(None, None, None)
        })
        .unwrap();
    assert_eq!(
        trash
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [docs]
    );
    let active = browser.view(request(None, None, None)).unwrap();
    assert!(active.entries.iter().all(|entry| entry.id != docs));
    drop(browser);
    writer.close().unwrap();
}
