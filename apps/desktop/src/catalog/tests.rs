use super::*;
use gramvault_catalog::{Catalog, CatalogOptions, FileMetadata, VaultSeed};
use gramvault_domain::{BlobId, Hash256, LogicalName, VaultPolicy, WriterId};
use gramvault_platform::lock::WriterLock;
use gramvault_protocol::scalars::Timestamp;

/// Measurement for #27, not a check: what the window waits for besides SQL.
/// `GRAMVAULT_BENCH_DATA` names a data root holding a catalog made by
/// catalog-bench (its widest folder is opened).
///
///     GRAMVAULT_BENCH_DATA=<root> cargo test --release -p gramvault-desktop measure_ -- --ignored --nocapture
#[test]
#[ignore = "measurement (#27), run by hand"]
fn measure_a_page_of_the_widest_folder() {
    use std::time::{Duration, Instant};
    let root = PathBuf::from(std::env::var("GRAMVAULT_BENCH_DATA").expect("GRAMVAULT_BENCH_DATA"));
    let mut browser = Browser::new(root);
    let source = browser.sources().unwrap().remove(0);
    let request = |folder, sort: &str, cursor| ViewRequest {
        source: source.clone(),
        folder,
        prefix: None,
        cursor,
        trash: false,
        sort: Some(sort.into()),
        descending: false,
        first: Vec::new(),
    };
    // The folder with the most entries among the root's children.
    let top = browser.view(request(None, "name", None)).unwrap();
    let folders: Vec<_> = top
        .entries
        .iter()
        .filter(|e| e.kind == "folder")
        .map(|e| e.id)
        .collect();
    let wide = folders
        .into_iter()
        .max_by_key(|&id| {
            browser
                .view(request(Some(id), "name", None))
                .unwrap()
                .total
                .unwrap_or(0)
        })
        .unwrap();
    println!("| Pagina di 200 righe | Lettura e conversione ms (p50) | JSON ms (p50) | JSON KiB |");
    println!("| --- | --- | --- | --- |");
    for sort in ["name", "size", "uploaded"] {
        let (mut read, mut json, mut bytes) = (Vec::new(), Vec::new(), 0);
        for _ in 0..50 {
            let start = Instant::now();
            let view = browser.view(request(Some(wide), sort, None)).unwrap();
            read.push(start.elapsed());
            let start = Instant::now();
            bytes = serde_json::to_vec(&view).unwrap().len();
            json.push(start.elapsed());
        }
        let p50 = |mut v: Vec<Duration>| {
            v.sort_unstable();
            v[v.len() / 2].as_secs_f64() * 1000.0
        };
        println!(
            "| per {sort} | {:.2} | {:.2} | {:.1} |",
            p50(read),
            p50(json),
            bytes as f64 / 1024.0
        );
        // The next page carries no total: the difference is the count.
        let mut next_page = Vec::new();
        for _ in 0..50 {
            let first = browser.view(request(Some(wide), sort, None)).unwrap();
            let start = Instant::now();
            browser.view(request(Some(wide), sort, first.next)).unwrap();
            next_page.push(start.elapsed());
        }
        println!(
            "| per {sort}, pagina successiva | {:.2} | | |",
            p50(next_page)
        );
        // The pieces of a first page, timed inside the reader.
        let key = match sort {
            "size" => SortKey::Size,
            "uploaded" => SortKey::Uploaded,
            _ => SortKey::Name,
        };
        let open = browser.open.as_mut().unwrap();
        let vault = open.source.vault;
        let (mut page, mut count, mut crumbs) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..20 {
            let start = Instant::now();
            open.reader
                .children(
                    ChildrenQuery {
                        sort: key,
                        ..ChildrenQuery::new(vault, wide)
                    },
                    None,
                )
                .unwrap();
            page.push(start.elapsed());
            let start = Instant::now();
            open.reader.child_count(vault, wide).unwrap();
            count.push(start.elapsed());
            let start = Instant::now();
            open.reader.breadcrumb(vault, wide).unwrap();
            crumbs.push(start.elapsed());
        }
        println!(
            "| per {sort}: query {:.2}, conteggio {:.2}, percorso {:.2} | | | |",
            p50(page),
            p50(count),
            p50(crumbs)
        );
    }
}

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
            first: Vec::new(),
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
            recipient_sha256: None,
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
    for index in 0..230 {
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
    let other_source = Source {
        account: "1".into(),
        vault: VaultId::new_random(),
    };
    let other_root = NodeId::new_random();
    let other_paths = AppPaths::for_vault(dir.path(), 1, other_source.vault.as_uuid()).unwrap();
    other_paths.create_directories().unwrap();
    let other_writer = Catalog::open_with_guard(
        CatalogOptions::new(
            other_paths.catalog.join("catalog.sqlite3"),
            other_paths.backups,
        ),
        WriterLock::acquire(&other_paths.vault_root).unwrap(),
    )
    .unwrap();
    other_writer
        .handle()
        .create_local_vault(VaultSeed {
            vault_id: other_source.vault,
            account_id: 1,
            chat_id: -100124,
            root_id: other_root,
            writer_id: WriterId::new_random(),
            genesis_hash: Hash256::from_bytes([2; 32]),
            policy: VaultPolicy::default(),
            recipient_sha256: None,
        })
        .await
        .unwrap();
    other_writer.close().unwrap();
    let mut browser = Browser::new(dir.path().to_owned());
    let source = Source {
        account: i64::MAX.to_string(),
        vault,
    };
    assert_eq!(
        browser.sources().unwrap(),
        [other_source.clone(), source.clone()]
    );
    let request = |folder, prefix, cursor| ViewRequest {
        source: source.clone(),
        folder,
        prefix,
        cursor,
        trash: false,
        sort: None,
        descending: false,
        first: Vec::new(),
    };
    let folders = |parent, cursor| FolderRequest {
        source: source.clone(),
        parent,
        cursor,
        first: Vec::new(),
    };
    let first = browser.view(request(None, None, None)).unwrap();
    assert_eq!(first.path[0].id, root);
    assert_eq!(first.entries.len(), 200);
    assert_eq!(first.entries[0].id, docs);
    // Load both sidebar pages before asking for the next central page.
    let branch = browser.folders(folders(root, None)).unwrap();
    assert_eq!(branch.entries.len(), 200);
    assert!(matches!(
        browser.folders(folders(root, first.next)),
        Err(CatalogError::StaleCursor)
    ));
    assert!(matches!(
        browser.view(request(None, None, branch.next)),
        Err(CatalogError::StaleCursor)
    ));
    let rest = browser.folders(folders(root, branch.next)).unwrap();
    assert_eq!(rest.entries.len(), 31);
    assert_eq!(rest.entries[0].name, "Item-199");
    assert_eq!(rest.entries.last().unwrap().name, "Item-229");
    assert!(rest.next.is_none());
    assert!(
        branch
            .entries
            .iter()
            .chain(&rest.entries)
            .all(|entry| entry.kind == "folder")
    );
    // Documenti has a PDF but no subfolders.
    assert!(
        browser
            .folders(folders(docs, None))
            .unwrap()
            .entries
            .is_empty()
    );
    // The size of a folder, whole even beyond what a JavaScript number holds.
    let sizes = |folders| SizesRequest {
        source: source.clone(),
        folders,
    };
    let item = branch.entries[1].id;
    // One at a time: a slow machine may answer for fewer than asked.
    for (id, bytes, files) in [(docs, "9007199254740993", 1), (item, "0", 0)] {
        let bytes = bytes.into();
        assert_eq!(
            browser.folder_sizes(sizes(vec![id])).unwrap(),
            FolderSizes {
                sizes: vec![FolderSize { id, bytes, files }],
                read: 1
            }
        );
    }
    assert!(matches!(
        browser.folder_sizes(sizes(vec![docs; 201])),
        Err(CatalogError::InvalidOptions)
    ));
    // Late, for another archive: the sidebar and the central pane keep
    // their cursors.
    let more = browser.folders(folders(root, None)).unwrap().next;
    assert!(
        browser
            .folder_sizes(SizesRequest {
                source: other_source.clone(),
                folders: vec![docs],
            })
            .unwrap()
            .sizes
            .is_empty()
    );
    assert_eq!(
        browser.folders(folders(root, more)).unwrap().entries.len(),
        31
    );
    // A delayed sidebar read for an archive other than the one in the
    // central pane must not reset that pane's cursor.
    assert!(
        browser
            .folders(FolderRequest {
                source: other_source,
                parent: other_root,
                cursor: None,
                first: Vec::new(),
            })
            .unwrap()
            .entries
            .is_empty()
    );
    // Named as the first, it is only there, in the list as in the sidebar,
    // whatever the order and the page it would be in.
    let named = || vec!["Messaggi salvati".into(), "ITEM-229".into()];
    for descending in [false, true] {
        let page = |cursor| ViewRequest {
            descending,
            first: named(),
            ..request(None, None, cursor)
        };
        let start = browser.view(page(None)).unwrap();
        let rest = browser.view(page(start.next)).unwrap();
        let names: Vec<_> = start.entries.iter().chain(&rest.entries).collect();
        assert_eq!(names[0].name, "Item-229");
        let then = if descending { "Item-228" } else { "Documenti" };
        assert_eq!(names[1].name, then);
        assert_eq!(names.len(), 231);
        assert_eq!(start.total, Some(231));
        assert_eq!(names.iter().filter(|e| e.name == "Item-229").count(), 1);
    }
    let page = |parent, cursor| FolderRequest {
        first: named(),
        ..folders(parent, cursor)
    };
    let start = browser.folders(page(root, None)).unwrap();
    let rest = browser.folders(page(root, start.next)).unwrap();
    assert_eq!(start.entries[0].name, "Item-229");
    assert_eq!(start.entries.len() + rest.entries.len(), 231);
    assert_eq!(rest.entries.last().unwrap().name, "Item-228");
    assert!(
        browser
            .folders(page(docs, None))
            .unwrap()
            .entries
            .is_empty()
    );
    // Only what has nothing inside is empty.
    assert_eq!(first.path[0].empty, Some(false));
    assert_eq!(first.entries[0].empty, Some(false));
    assert_eq!(first.entries[1].empty, Some(true));
    assert_eq!(branch.entries[0].empty, Some(false));
    assert_eq!(branch.entries[1].empty, Some(true));
    let first = browser.view(request(None, None, None)).unwrap();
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
    assert_eq!(folder.entries[0].empty, None);
    assert_eq!(folder.path[1].empty, Some(false));
    assert_eq!(folder.entries[0].version_id, Some(version));
    assert_eq!(folder.entries[0].bytes.as_deref(), Some("9007199254740993"));
    assert_eq!(folder.entries[0].availability, Some("unknown"));
    let search = browser
        .view(request(None, Some("e\u{301}S".into()), None))
        .unwrap();
    assert_eq!(search.entries.len(), 1);
    assert_eq!(search.entries[0].name, "Ésempio.pdf");
    assert_eq!(search.entries[0].parent_id, Some(docs));
    assert_eq!(search.entries[0].highlight, Some([0, 2]));
    assert_eq!(search.inside_from, None);
    // Names that contain the text further on follow those that start with it.
    let search = browser.view(request(None, Some("D".into()), None)).unwrap();
    assert_eq!(
        search
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.highlight))
            .collect::<Vec<_>>(),
        [("Documenti", Some([0, 1])), ("Ésempio.pdf", Some([9, 10]))]
    );
    assert_eq!(search.inside_from, Some(1));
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
    use rusqlite::functions::FunctionFlags;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    // Same definition as the catalog connection: the schema triggers use it.
    raw.create_scalar_function("gv_name_key", 1, flags, |ctx| {
        let text: String = ctx.get(0)?;
        LogicalName::new(text)
            .map(|name| name.key().as_str().to_owned())
            .map_err(|error| rusqlite::Error::UserFunctionError(Box::new(error)))
    })
    .unwrap();
    raw.create_scalar_function("gv_search_key", 1, flags, |ctx| {
        let name: Option<String> = ctx.get(0)?;
        Ok(name.as_deref().map(gramvault_domain::search_key::fold))
    })
    .unwrap();
    // The index for sorting by type uses it too.
    raw.create_scalar_function("gv_extension", 1, flags, |ctx| {
        let key: String = ctx.get(0)?;
        Ok(match key.rfind('.') {
            Some(dot) if dot > 0 => key[dot + 1..].to_owned(),
            _ => String::new(),
        })
    })
    .unwrap();
    let before = browser.folders(folders(root, None)).unwrap();
    let old_tail = browser.folders(folders(root, before.next)).unwrap();
    assert_eq!(old_tail.entries.len(), 32); // Nuovo was added above.
    raw.execute(
        "UPDATE nodes SET name='Z-Documenti',name_key='z-documenti',revision=revision+1 WHERE node_id=?1",
        [docs.as_bytes()],
    )
    .unwrap();
    assert!(matches!(
        browser.folders(folders(root, before.next)),
        Err(CatalogError::StaleCursor)
    ));
    let refreshed = browser.folders(folders(root, None)).unwrap();
    let tail = browser.folders(folders(root, refreshed.next)).unwrap();
    let all: Vec<_> = refreshed.entries.iter().chain(&tail.entries).collect();
    assert_eq!(all.len(), 232);
    assert_eq!(all.iter().filter(|entry| entry.id == docs).count(), 1);
    assert_eq!(all.last().unwrap().name, "Z-Documenti");
    assert_eq!(all.last().unwrap().id, docs);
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
    let trash_search = browser
        .view(ViewRequest {
            trash: true,
            ..request(None, Some("docu".into()), None)
        })
        .unwrap();
    assert_eq!(
        trash_search
            .entries
            .iter()
            .map(|entry| (entry.id, entry.highlight))
            .collect::<Vec<_>>(),
        [(docs, Some([2, 6]))]
    );
    assert_eq!(trash_search.inside_from, Some(0));
    let active = browser.view(request(None, None, None)).unwrap();
    assert!(active.entries.iter().all(|entry| entry.id != docs));
    // STORAGE-03: while a realignment replaces this catalog the window lets
    // it go and reads answer busy; once it is over they work again.
    browser.hold(Some(vault));
    assert!(matches!(
        browser.view(request(None, None, None)),
        Err(gramvault_catalog::CatalogError::Busy)
    ));
    assert!(matches!(
        browser.folders(folders(root, None)),
        Err(gramvault_catalog::CatalogError::Busy)
    ));
    assert!(matches!(
        browser.folder_sizes(sizes(vec![docs])),
        Err(gramvault_catalog::CatalogError::Busy)
    ));
    browser.hold(None);
    assert_eq!(
        browser.view(request(None, None, None)).unwrap().path[0].id,
        root
    );
    drop(browser);
    writer.close().unwrap();
}

#[test]
fn an_upload_is_placed_where_its_confirmed_row_will_be() {
    use gramvault_catalog::{PendingUpload, queries::order::FileOrder};

    let file = |name: &str| {
        let id = NodeId::new_random();
        let order = FileOrder::of_upload(SortKey::Name, &LogicalName::new(name).unwrap(), None, id);
        (id, order)
    };
    let upload = |name: &str| PendingUpload {
        node_id: NodeId::new_random(),
        name: name.into(),
        size: Some(7),
    };
    let page = [file("b.txt"), file("d.txt")];
    // Between two rows of the page: before the later one.
    let placed = super::place_uploads(
        vec![upload("c.txt")],
        SortKey::Name,
        false,
        None,
        &page,
        true,
    );
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].before, Some(page[1].0));
    assert_eq!(placed[0].bytes.as_deref(), Some("7"));
    // Past this page's last file while more pages follow: not on this page.
    assert!(
        super::place_uploads(
            vec![upload("x.txt")],
            SortKey::Name,
            false,
            None,
            &page,
            true
        )
        .is_empty()
    );
    // On the last page it goes at the end.
    let last = super::place_uploads(
        vec![upload("x.txt")],
        SortKey::Name,
        false,
        None,
        &page,
        false,
    );
    assert_eq!(last[0].before, None);
    // Before the end of the pages already shown: it belongs to one of those.
    let end = file("a.txt").1;
    assert!(
        super::place_uploads(
            vec![upload("0.txt")],
            SortKey::Name,
            false,
            Some(&end),
            &page,
            false
        )
        .is_empty()
    );
    // Descending: "c" comes before "b".
    let down = [file("d.txt"), file("b.txt")];
    let placed = super::place_uploads(
        vec![upload("c.txt")],
        SortKey::Name,
        true,
        None,
        &down,
        false,
    );
    assert_eq!(placed[0].before, Some(down[1].0));
}
