use super::{navigation::*, *};
use crate::{
    connection, migrations,
    transactions::{self, VaultSeed},
};
use rusqlite::{TransactionBehavior, params};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

struct Fixture {
    conn: Connection,
    state: NavigationState,
    seed: VaultSeed,
    dir: tempfile::TempDir,
}
fn fresh() -> Fixture {
    fresh_at(migrations::SCHEMA_VERSION)
}
fn fresh_at(schema: u32) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let mut conn =
        connection::open(&dir.path().join("test.sqlite3"), Duration::from_millis(100)).unwrap();
    migrations::migrate_to(
        &mut conn,
        &dir.path().join("backups"),
        Duration::from_secs(10),
        0,
        schema,
        None,
    )
    .unwrap();
    let seed = crate::tests::seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    Fixture {
        conn,
        state: NavigationState::new(),
        seed,
        dir,
    }
}
fn add(f: &mut Fixture, parent: NodeId, name: &str) -> NodeId {
    let id = NodeId::new_random();
    transactions::directory(
        &mut f.conn,
        f.seed.vault_id,
        id,
        parent,
        &LogicalName::new(name).unwrap(),
    )
    .unwrap();
    id
}
fn children(
    f: &mut Fixture,
    query: children::ChildrenQuery,
    cursor: Option<PageCursor>,
) -> Result<CatalogPage, CatalogError> {
    children::list(&mut f.conn, &mut f.state, query, cursor)
}
fn search(
    f: &mut Fixture,
    query: search::SearchQuery,
    cursor: Option<PageCursor>,
) -> Result<CatalogPage, CatalogError> {
    search::find(&mut f.conn, &mut f.state, query, cursor)
}

#[test]
fn prefix_bounds_cover_scalar_boundaries_and_unicode_search_keys() {
    for (p, upper) in [
        ("", None),
        ("a", Some("b")),
        ("a\u{10ffff}", Some("b")),
        ("\u{10ffff}", None),
        ("\u{10ffff}\u{10ffff}", None),
        ("\u{d7ff}", Some("\u{e000}")),
        ("\u{ffff}", Some("\u{10000}")),
    ] {
        assert_eq!(search::prefix_successor(p).as_deref(), upper);
    }
    assert_eq!(search::SearchPrefix::new("E\u{301}").unwrap().as_str(), "é");
    assert_eq!(search::SearchPrefix::new("ΟΣ").unwrap().as_str(), "οσ");
    // The accent sorts before the Greek ypogegrammeni in NFD. Its
    // position must be fixed before folding the ypogegrammeni into iota.
    assert_eq!(
        search::SearchPrefix::new("Α\u{0345}\u{0301}")
            .unwrap()
            .as_str(),
        "άι"
    );
    assert!(search::SearchPrefix::new(&"a".repeat(1025)).is_err());
    assert!(PageSize::new(0).is_err());
    assert!(PageSize::new(1001).is_err());
}

#[test]
fn folded_search_finds_sigma_and_expansions_without_changing_name_equivalence() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let vault = f.seed.vault_id;
    let greek = add(&mut f, root, "ΟΣΑ");
    let expanded = add(&mut f, root, "Straße");
    let spelled = add(&mut f, root, "Strasse");
    let accented = add(&mut f, root, "Café");
    let plain = add(&mut f, root, "Cafe");
    for (prefix, id) in [
        ("ΟΣ", greek),
        ("οσ", greek),
        ("ος", greek),
        ("cafe\u{301}", accented),
        ("cafe", plain),
    ] {
        let query = search::SearchQuery::new(vault, prefix).unwrap();
        let page = search(&mut f, query, None).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.node.id)
                .collect::<Vec<_>>(),
            [id],
            "{prefix}"
        );
    }

    let mut query = search::SearchQuery::new(vault, "STRASSE").unwrap();
    query.limit = PageSize::new(1).unwrap();
    let first = search(&mut f, query.clone(), None).unwrap();
    assert_eq!(first.items[0].node.id, spelled);
    let second = search(&mut f, query, first.next).unwrap();
    assert_eq!(second.items[0].node.id, expanded);
    assert!(second.next.is_none());
    assert_ne!(
        LogicalName::new("Straße").unwrap().key(),
        LogicalName::new("Strasse").unwrap().key()
    );

    let renamed = LogicalName::new("Σχέδιο").unwrap();
    f.conn
        .execute(
            "UPDATE nodes SET name=?1,name_key=?2,revision=revision+1 WHERE node_id=?3",
            params![renamed.as_str(), renamed.key().as_str(), greek.as_bytes()],
        )
        .unwrap();
    assert!(
        search(&mut f, search::SearchQuery::new(vault, "ΟΣ").unwrap(), None)
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        search(&mut f, search::SearchQuery::new(vault, "σχ").unwrap(), None)
            .unwrap()
            .items[0]
            .node
            .id,
        greek
    );
}

fn ids(page: &CatalogPage) -> Vec<NodeId> {
    page.items.iter().map(|item| item.node.id).collect()
}

/// Every page of `query`, with the position where each page's second group starts.
fn pages(f: &mut Fixture, query: &search::SearchQuery) -> (Vec<NodeId>, Vec<Option<usize>>) {
    let (mut seen, mut marks, mut cursor) = (Vec::new(), Vec::new(), None);
    loop {
        let page = search(f, query.clone(), cursor).unwrap();
        seen.extend(ids(&page));
        marks.push(page.inside_from);
        cursor = page.next;
        if cursor.is_none() {
            return (seen, marks);
        }
    }
}

#[test]
fn inside_search_lists_names_that_start_with_the_text_before_the_rest() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let vault = f.seed.vault_id;
    let folder = add(&mut f, root, "Documenti");
    let firma = add(&mut f, root, "Firma");
    let file = add(&mut f, folder, "File di prova");
    let bonifico = add(&mut f, root, "Bonifico marzo");
    let verifica = add(&mut f, folder, "Verifica");
    // Starts with the text and contains it again: listed once, first.
    let fifi = add(&mut f, root, "Fifi");
    let literal = add(&mut f, root, "100%_fi");
    let strasse = add(&mut f, root, "Große Straße");
    let other = add(&mut f, root, "Altro");

    let plain = search(&mut f, search::SearchQuery::new(vault, "fi").unwrap(), None).unwrap();
    assert_eq!(ids(&plain), [fifi, file, firma], "prefix only, as before");
    assert_eq!(plain.inside_from, None);

    let mut query = search::SearchQuery::new(vault, "FI").unwrap();
    query.inside = true;
    let all = search(&mut f, query.clone(), None).unwrap();
    let expected = [fifi, file, firma, literal, bonifico, verifica];
    assert_eq!(ids(&all), expected);
    assert_eq!(all.inside_from, Some(3));
    assert!(all.next.is_none());

    // The second group starts inside a page, then fills the next one.
    query.limit = PageSize::new(2).unwrap();
    assert_eq!(
        pages(&mut f, &query),
        (expected.to_vec(), vec![None, Some(1), Some(0)])
    );
    // The first group fills a page exactly: the next page starts the second.
    query.limit = PageSize::new(3).unwrap();
    assert_eq!(
        pages(&mut f, &query),
        (expected.to_vec(), vec![None, Some(0)])
    );

    // A cursor belongs to its kind of search.
    query.limit = PageSize::new(2).unwrap();
    let inside_cursor = search(&mut f, query.clone(), None).unwrap().next;
    let mut prefix_only = search::SearchQuery::new(vault, "FI").unwrap();
    prefix_only.limit = PageSize::new(2).unwrap();
    assert!(matches!(
        search(&mut f, prefix_only, inside_cursor),
        Err(CatalogError::InvalidCursor)
    ));

    for (text, found) in [
        ("%_F", vec![literal]),
        ("_", vec![literal]),
        ("STRASSE", vec![strasse]),
        ("ße", vec![strasse]),
        ("zzz", vec![]),
    ] {
        let mut query = search::SearchQuery::new(vault, text).unwrap();
        query.inside = true;
        assert_eq!(ids(&search(&mut f, query, None).unwrap()), found, "{text}");
    }

    let renamed = LogicalName::new("Profilo").unwrap();
    f.conn
        .execute(
            "UPDATE nodes SET name=?1,name_key=?2,revision=revision+1 WHERE node_id=?3",
            params![renamed.as_str(), renamed.key().as_str(), other.as_bytes()],
        )
        .unwrap();
    query.limit = PageSize::default();
    assert_eq!(
        ids(&search(&mut f, query, None).unwrap()),
        [fifi, file, firma, literal, bonifico, other, verifica]
    );
}

#[test]
fn inside_search_uses_the_v1_key_before_the_migration_and_the_ordered_index() {
    let mut f = fresh_at(16);
    let root = f.seed.root_id;
    let firma = add(&mut f, root, "Firma");
    let bonifico = add(&mut f, root, "Bonifico");
    let mut query = search::SearchQuery::new(f.seed.vault_id, "FI").unwrap();
    query.inside = true;
    let page = search(&mut f, query, None).unwrap();
    assert_eq!(ids(&page), [firma, bonifico]);
    assert_eq!(page.inside_from, Some(1));

    let mut f = fresh();
    let root = f.seed.root_id;
    add(&mut f, root, "a");
    add(&mut f, root, "ba");
    let mut all = search::SearchQuery::new(f.seed.vault_id, "").unwrap();
    all.limit = PageSize::new(1).unwrap();
    let cursor = search(&mut f, all, None).unwrap().next.unwrap();
    for after in [false, true] {
        let mut q = PageSql::new(f.seed.vault_id, Visibility::Active, KindFilter::Any);
        q.inside("a", search::SearchOrder::Folded);
        let q = q.finish_search(
            PageSize::new(10).unwrap(),
            after.then_some(&cursor),
            search::SearchOrder::Folded,
        );
        let mut stmt = f
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {}", q.sql))
            .unwrap();
        let plan = stmt
            .query_map(rusqlite::params_from_iter(q.values.iter()), |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join("\n");
        assert!(plan.contains("USING INDEX ix_nodes_search"), "{plan}");
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        assert!(!plan.contains("SCAN n"), "{plan}");
    }
}

#[test]
fn legacy_reader_can_search_before_migration_and_reloads_the_order_afterwards() {
    let mut f = fresh_at(16);
    let root = f.seed.root_id;
    let vault = f.seed.vault_id;
    let node = add(&mut f, root, "ΟΣΑ");
    add(&mut f, root, "document");
    let path = f.dir.path().join("test.sqlite3");
    let mut reader = crate::CatalogReader::open(&path).unwrap();
    let mut all = search::SearchQuery::new(vault, "").unwrap();
    all.limit = PageSize::new(1).unwrap();
    let cursor = reader.search(all.clone(), None).unwrap().next;
    assert!(cursor.is_some());
    let greek = search::SearchQuery::new(vault, "ΟΣ").unwrap();
    assert!(reader.search(greek.clone(), None).unwrap().items.is_empty());
    assert_eq!(migrations::validate_history(&f.conn).unwrap(), 16);

    migrations::migrate(
        &mut f.conn,
        &f.dir.path().join("backups"),
        Duration::from_secs(10),
        0,
    )
    .unwrap();
    assert!(matches!(
        reader.search(all, cursor),
        Err(CatalogError::InvalidCursor | CatalogError::StaleCursor)
    ));
    let result = reader.search(greek, None).unwrap();
    assert_eq!(result.items[0].node.id, node);
    assert_eq!(
        result.items[0].node.name.as_ref().unwrap().key().as_str(),
        "οσα"
    );
}

#[test]
fn children_keyset_and_unicode_search_have_no_skips_at_equal_keys() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let a = add(&mut f, root, "A");
    let b = add(&mut f, root, "B");
    add(&mut f, a, "École");
    add(&mut f, b, "E\u{301}COLE");
    add(&mut f, a, "\u{10ffff}a");
    add(&mut f, b, "\u{10ffff}b");
    let mut query = search::SearchQuery::new(f.seed.vault_id, "é").unwrap();
    query.limit = PageSize::new(1).unwrap();
    let first = search(&mut f, query.clone(), None).unwrap();
    assert_eq!(first.items.len(), 1);
    let second = search(&mut f, query, first.next).unwrap();
    assert_eq!(second.items.len(), 1);
    assert!(second.next.is_none());
    assert_ne!(first.items[0].node.id, second.items[0].node.id);
    assert_eq!(
        first.items[0].node.name.as_ref().unwrap().key(),
        second.items[0].node.name.as_ref().unwrap().key()
    );
    assert!(first.items[0].node.id.as_bytes() < second.items[0].node.id.as_bytes());
    let query = search::SearchQuery::new(f.seed.vault_id, "\u{10ffff}").unwrap();
    assert_eq!(search(&mut f, query, None).unwrap().items.len(), 2);
    let mut query = children::ChildrenQuery::new(f.seed.vault_id, root);
    query.limit = PageSize::new(1).unwrap();
    let first = children(&mut f, query.clone(), None).unwrap();
    assert_eq!(first.items[0].node.id, a);
    let second = children(&mut f, query, first.next).unwrap();
    assert_eq!(second.items[0].node.id, b);
    assert!(second.next.is_none());
    let all = search::SearchQuery::new(f.seed.vault_id, "").unwrap();
    assert_eq!(search(&mut f, all, None).unwrap().items.len(), 6);
}

#[test]
fn folder_listings_show_folders_before_files_across_pages() {
    let mut f = fresh();
    let root = f.seed.root_id;
    // Names interleave folders and files: "a.txt" < "B" < "c.txt" < "D".
    for (index, name) in ["a.txt", "c.txt", "e.txt"].into_iter().enumerate() {
        let mut file = crate::tests::metadata(&f.seed, name);
        file.sha256 = Hash256::from_bytes([index as u8 + 10; 32]);
        transactions::file(&mut f.conn, &file).unwrap();
    }
    add(&mut f, root, "D");
    add(&mut f, root, "B");
    let names = |page: &CatalogPage| {
        page.items
            .iter()
            .map(|item| item.node.name.as_ref().unwrap().as_str().to_owned())
            .collect::<Vec<_>>()
    };
    let vault = f.seed.vault_id;
    let all = children(&mut f, children::ChildrenQuery::new(vault, root), None).unwrap();
    assert_eq!(names(&all), ["B", "D", "a.txt", "c.txt", "e.txt"]);
    // Pages of 2: the folders fill the first one exactly, so the second
    // starts the files; a page of 3 mixes the last folder and a file.
    for size in [1, 2, 3, 4] {
        let mut query = children::ChildrenQuery::new(f.seed.vault_id, root);
        query.limit = PageSize::new(size).unwrap();
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let page = children(&mut f, query.clone(), cursor).unwrap();
            assert!(page.items.len() <= usize::from(size));
            seen.extend(names(&page));
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(
            seen,
            ["B", "D", "a.txt", "c.txt", "e.txt"],
            "page size {size}"
        );
    }
}

#[test]
fn files_sort_by_type_size_and_date_in_both_directions_across_pages() {
    let mut f = fresh();
    let root = f.seed.root_id;
    // name, size, upload second
    let files = [
        ("b.txt", 30, 3),
        ("a.pdf", 10, 5),
        ("c.pdf", 20, 1),
        ("d.zip", 40, 4),
        ("e", 5, 2),
    ];
    for (index, (name, size, second)) in files.into_iter().enumerate() {
        let mut file = crate::tests::metadata(&f.seed, name);
        file.sha256 = Hash256::from_bytes([index as u8 + 20; 32]);
        file.size = size;
        file.created_at =
            gramvault_protocol::scalars::Timestamp::parse(&format!("2026-11-06T00:00:0{second}Z"))
                .unwrap();
        transactions::file(&mut f.conn, &file).unwrap();
    }
    add(&mut f, root, "Z");
    add(&mut f, root, "A");
    let vault = f.seed.vault_id;
    let mut listed = |sort: SortKey, descending: bool, size: u16| {
        let mut query = children::ChildrenQuery::new(vault, root);
        query.sort = sort;
        query.descending = descending;
        query.limit = PageSize::new(size).unwrap();
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let page = children(&mut f, query.clone(), cursor).unwrap();
            seen.extend(
                page.items
                    .iter()
                    .map(|item| item.node.name.as_ref().unwrap().as_str().to_owned()),
            );
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        seen
    };
    for size in [1, 2, 3, 10] {
        // Folders first, by name; reversed only with the name order.
        assert_eq!(
            listed(SortKey::Name, true, size),
            ["Z", "A", "e", "d.zip", "c.pdf", "b.txt", "a.pdf"]
        );
        // Type: no extension first, then pdf, txt, zip; same type by name.
        assert_eq!(
            listed(SortKey::Type, false, size),
            ["A", "Z", "e", "a.pdf", "c.pdf", "b.txt", "d.zip"]
        );
        assert_eq!(
            listed(SortKey::Size, true, size),
            ["A", "Z", "d.zip", "b.txt", "c.pdf", "a.pdf", "e"]
        );
        assert_eq!(
            listed(SortKey::Uploaded, false, size),
            ["A", "Z", "c.pdf", "e", "b.txt", "d.zip", "a.pdf"]
        );
    }
}

#[test]
fn cursors_bind_scope_filters_limit_and_snapshot_including_restart() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let a = add(&mut f, root, "A");
    add(&mut f, root, "B");
    let mut query = children::ChildrenQuery::new(f.seed.vault_id, root);
    query.limit = PageSize::new(1).unwrap();
    let cursor = children(&mut f, query.clone(), None).unwrap().next.unwrap();
    for changed in [
        children::ChildrenQuery {
            parent_id: a,
            ..query.clone()
        },
        children::ChildrenQuery {
            visibility: Visibility::All,
            ..query.clone()
        },
        children::ChildrenQuery {
            kind: KindFilter::Files,
            ..query.clone()
        },
        children::ChildrenQuery {
            limit: PageSize::new(2).unwrap(),
            ..query.clone()
        },
    ] {
        assert!(matches!(
            children(&mut f, changed, Some(cursor.clone())),
            Err(CatalogError::InvalidCursor)
        ));
    }
    let all = search::SearchQuery::new(f.seed.vault_id, "").unwrap();
    assert!(matches!(
        search(&mut f, all, Some(cursor.clone())),
        Err(CatalogError::InvalidCursor)
    ));
    // A rolled-back write must not invalidate an otherwise valid page.
    f.conn
        .execute_batch("BEGIN; UPDATE vaults SET head_seq=head_seq+1; ROLLBACK;")
        .unwrap();
    assert_eq!(
        children(&mut f, query.clone(), Some(cursor.clone()))
            .unwrap()
            .items
            .len(),
        1
    );
    add(&mut f, root, "0-before-cursor");
    assert!(matches!(
        children(&mut f, query.clone(), Some(cursor.clone())),
        Err(CatalogError::StaleCursor)
    ));
    let current = children(&mut f, query.clone(), None).unwrap().next.unwrap();
    f.state = NavigationState::new();
    assert!(matches!(
        children(&mut f, query, Some(current)),
        Err(CatalogError::StaleCursor)
    ));
}

#[test]
fn empty_search_is_paginated_and_sql_wildcards_are_literal_characters() {
    let mut f = fresh();
    let root = f.seed.root_id;
    for name in ["%_alpha", "a%_beta", "_alpha"] {
        add(&mut f, root, name);
    }
    for prefix in ["%", "_", "a%_"] {
        let query = search::SearchQuery::new(f.seed.vault_id, prefix).unwrap();
        let page = search(&mut f, query, None).unwrap();
        assert_eq!(page.items.len(), 1);
        assert!(
            page.items[0]
                .node
                .name
                .as_ref()
                .unwrap()
                .key()
                .as_str()
                .starts_with(prefix)
        );
    }
    let mut query = search::SearchQuery::new(f.seed.vault_id, "").unwrap();
    query.limit = PageSize::new(1).unwrap();
    let mut cursor = None;
    let mut ids = HashSet::new();
    loop {
        let page = search(&mut f, query.clone(), cursor).unwrap();
        assert_eq!(page.items.len(), 1);
        assert!(ids.insert(page.items[0].node.id));
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(ids.len(), 3);
}

#[test]
fn another_connection_and_head_only_updates_invalidate_pages() {
    let mut f = fresh();
    let root = f.seed.root_id;
    add(&mut f, root, "A");
    add(&mut f, root, "B");
    let mut query = children::ChildrenQuery::new(f.seed.vault_id, root);
    query.limit = PageSize::new(1).unwrap();
    let cursor = children(&mut f, query.clone(), None).unwrap().next.unwrap();
    let other = connection::open(
        &f.dir.path().join("test.sqlite3"),
        Duration::from_millis(100),
    )
    .unwrap();
    other
        .execute(
            "UPDATE vaults SET head_seq=1 WHERE vault_id=?1",
            [f.seed.vault_id.as_bytes()],
        )
        .unwrap();
    assert!(matches!(
        children(&mut f, query.clone(), Some(cursor)),
        Err(CatalogError::StaleCursor)
    ));
    let cursor = children(&mut f, query.clone(), None).unwrap().next.unwrap();
    other.execute("UPDATE nodes SET name='Z',name_key='z',revision=revision+1 WHERE vault_id=?1 AND name='A'",[f.seed.vault_id.as_bytes()]).unwrap();
    assert!(matches!(
        children(&mut f, query, Some(cursor)),
        Err(CatalogError::StaleCursor)
    ));
}

#[test]
fn current_version_join_has_one_row_and_metadata_availability_changes_invalidate() {
    let mut f = fresh();
    let mut file = crate::tests::metadata(&f.seed, "file.pdf");
    transactions::file(&mut f.conn, &file).unwrap();
    let old = file.version_id;
    file.version_id = VersionId::new_random();
    file.blob_id = BlobId::new_random();
    file.size = 999;
    file.sha256 = Hash256::from_bytes([9; 32]);
    let tx = f.conn.transaction().unwrap();
    tx.execute(
        "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,?4)",
        params![
            file.vault_id.as_bytes(),
            file.blob_id.as_bytes(),
            file.sha256.as_bytes(),
            999
        ],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO versions VALUES(?1,?2,?3,?4,'2026-11-06T00:00:00Z')",
        params![
            file.vault_id.as_bytes(),
            file.version_id.as_bytes(),
            file.node_id.as_bytes(),
            file.blob_id.as_bytes()
        ],
    )
    .unwrap();
    tx.execute(
        "UPDATE nodes SET current_version_id=?1 WHERE vault_id=?2 AND node_id=?3",
        params![
            file.version_id.as_bytes(),
            file.vault_id.as_bytes(),
            file.node_id.as_bytes()
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    assert_ne!(old, file.version_id);
    let root = f.seed.root_id;
    add(&mut f, root, "z-folder");
    let mut query = children::ChildrenQuery::new(f.seed.vault_id, root);
    query.limit = PageSize::new(1).unwrap();
    // Folders come first in a listing: the file is on the second page.
    let page = children(&mut f, query.clone(), None).unwrap();
    assert_eq!(
        page.items[0].node.name.as_ref().unwrap().as_str(),
        "z-folder"
    );
    let files = children(&mut f, query.clone(), page.next.clone()).unwrap();
    let row = &files.items[0];
    assert_eq!(row.size, Some(999));
    assert_eq!(row.current_version_id, Some(file.version_id));
    assert_eq!(row.availability, Some(RemoteAvailability::Unknown));
    for (id, status) in [(1, "missing"), (2, "available"), (3, "available")] {
        f.conn.execute("INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,-100123,?3,?4)",params![file.vault_id.as_bytes(),file.blob_id.as_bytes(),id,status]).unwrap();
    }
    assert!(matches!(
        children(&mut f, query.clone(), page.next),
        Err(CatalogError::StaleCursor)
    ));
    query.kind = KindFilter::Files;
    let page = children(&mut f, query, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].availability,
        Some(RemoteAvailability::Available)
    );
    let mut all = search::SearchQuery::new(f.seed.vault_id, "").unwrap();
    all.kind = KindFilter::Files;
    assert_eq!(search(&mut f, all, None).unwrap().items.len(), 1);
}

#[test]
fn filters_missing_parent_and_vault_scope_are_enforced() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let a = add(&mut f, root, "A");
    add(&mut f, root, "B");
    f.conn
        .execute(
            "UPDATE nodes SET deleted_at='2026-11-06' WHERE node_id=?1",
            [a.as_bytes()],
        )
        .unwrap();
    let query = children::ChildrenQuery::new(f.seed.vault_id, root);
    assert_eq!(
        children(&mut f, query.clone(), None).unwrap().items.len(),
        1
    );
    assert_eq!(
        children(
            &mut f,
            children::ChildrenQuery {
                visibility: Visibility::Trashed,
                ..query.clone()
            },
            None
        )
        .unwrap()
        .items[0]
            .node
            .id,
        a
    );
    assert_eq!(
        children(
            &mut f,
            children::ChildrenQuery {
                visibility: Visibility::All,
                ..query.clone()
            },
            None
        )
        .unwrap()
        .items
        .len(),
        2
    );
    assert!(matches!(
        children(
            &mut f,
            children::ChildrenQuery {
                parent_id: NodeId::new_random(),
                ..query
            },
            None
        ),
        Err(CatalogError::NotFound)
    ));
    let file = crate::tests::metadata(&f.seed, "file");
    transactions::file(&mut f.conn, &file).unwrap();
    let query = children::ChildrenQuery::new(f.seed.vault_id, file.node_id);
    assert!(matches!(
        children(&mut f, query, None),
        Err(CatalogError::Domain(DomainError::ParentNotDirectory { .. }))
    ));
    let other = crate::tests::seed();
    transactions::create_vault(&mut f.conn, &other).unwrap();
    let query = search::SearchQuery::new(other.vault_id, "").unwrap();
    assert!(search(&mut f, query, None).unwrap().items.is_empty());
    let query = children::ChildrenQuery::new(other.vault_id, root);
    assert!(matches!(
        children(&mut f, query, None),
        Err(CatalogError::NotFound)
    ));
}

#[test]
fn breadcrumb_cache_refreshes_after_ancestor_rename_move_and_trash() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let a = add(&mut f, root, "A");
    let b = add(&mut f, a, "B");
    let c = add(&mut f, b, "C");
    let d = add(&mut f, root, "D");
    let first = ancestors::path(&mut f.conn, &mut f.state, f.seed.vault_id, c).unwrap();
    assert_eq!(
        first.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![root, a, b, c]
    );
    let cached = ancestors::path(&mut f.conn, &mut f.state, f.seed.vault_id, c).unwrap();
    assert_eq!(first.snapshot, cached.snapshot);
    f.conn.execute("UPDATE nodes SET name='Renamed',name_key='renamed',parent_id=?1,revision=revision+1 WHERE node_id=?2",params![d.as_bytes(),b.as_bytes()]).unwrap();
    let moved = ancestors::path(&mut f.conn, &mut f.state, f.seed.vault_id, c).unwrap();
    assert_ne!(first.snapshot, moved.snapshot);
    assert_eq!(
        moved.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![root, d, b, c]
    );
    assert_eq!(moved.nodes[2].name.as_ref().unwrap().as_str(), "Renamed");
    f.conn
        .execute(
            "UPDATE nodes SET deleted_at='2026-11-06' WHERE node_id=?1",
            [b.as_bytes()],
        )
        .unwrap();
    assert!(
        ancestors::path(&mut f.conn, &mut f.state, f.seed.vault_id, c)
            .unwrap()
            .nodes[2]
            .trashed
    );
    assert_eq!(
        ancestors::path(&mut f.conn, &mut f.state, f.seed.vault_id, root)
            .unwrap()
            .nodes
            .len(),
        1
    );
}

#[test]
fn breadcrumb_detects_cycles_and_depth_overflow_instead_of_looping() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let a = add(&mut f, root, "A");
    let b = add(&mut f, a, "B");
    f.conn
        .execute(
            "UPDATE nodes SET parent_id=?1 WHERE node_id=?2",
            params![b.as_bytes(), a.as_bytes()],
        )
        .unwrap();
    assert!(matches!(
        ancestors::path(&mut f.conn, &mut f.state, f.seed.vault_id, b),
        Err(CatalogError::Corrupt)
    ));
    f.conn
        .execute(
            "UPDATE nodes SET parent_id=?1 WHERE node_id=?2",
            params![root.as_bytes(), a.as_bytes()],
        )
        .unwrap();
    // Simulate metadata imported without the application's depth validation.
    let tx = f.conn.transaction().unwrap();
    let mut parent = b;
    for i in 0..256 {
        let id = NodeId::new_random();
        let name = format!("depth-{i}");
        tx.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision) VALUES(?1,?2,?3,'dir',?4,?4,1)",params![f.seed.vault_id.as_bytes(),id.as_bytes(),parent.as_bytes(),name]).unwrap();
        parent = id;
    }
    tx.commit().unwrap();
    assert!(matches!(
        ancestors::path(&mut f.conn, &mut f.state, f.seed.vault_id, parent),
        Err(CatalogError::Corrupt)
    ));
}

#[test]
fn actual_joined_queries_use_ordered_indexes_for_first_and_later_pages() {
    let mut f = fresh();
    let root = f.seed.root_id;
    add(&mut f, root, "a");
    add(&mut f, root, "b");
    let mut query = children::ChildrenQuery::new(f.seed.vault_id, root);
    query.limit = PageSize::new(1).unwrap();
    let cursor = children(&mut f, query, None).unwrap().next.unwrap();
    let mut query = search::SearchQuery::new(f.seed.vault_id, "").unwrap();
    query.limit = PageSize::new(1).unwrap();
    let search_cursor = search(&mut f, query, None).unwrap().next.unwrap();
    for visibility in [Visibility::Active, Visibility::Trashed, Visibility::All] {
        for prefix in [None, Some(""), Some("a"), Some("\u{10ffff}")] {
            for after in [false, true] {
                let mut q = PageSql::new(f.seed.vault_id, visibility, KindFilter::Any);
                let limit = PageSize::new(10).unwrap();
                let q = if let Some(prefix) = prefix {
                    q.prefix(
                        search::SearchPrefix::new(prefix).unwrap().as_str(),
                        search::SearchOrder::Folded,
                    );
                    q.finish_search(
                        limit,
                        after.then_some(&search_cursor),
                        search::SearchOrder::Folded,
                    )
                } else {
                    q.parent(f.seed.root_id);
                    q.finish_sorted(limit, after.then_some(&cursor), SortKey::Name, false)
                };
                let mut stmt = f
                    .conn
                    .prepare(&format!("EXPLAIN QUERY PLAN {}", q.sql))
                    .unwrap();
                let plan = stmt
                    .query_map(rusqlite::params_from_iter(q.values.iter()), |r| {
                        r.get::<_, String>(3)
                    })
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap()
                    .join("\n");
                assert!(plan.contains("SEARCH n USING INDEX"), "{plan}");
                assert!(!plan.contains("TEMP B-TREE"), "{plan}");
                assert!(!plan.contains("SCAN n"), "{plan}");
                if prefix.is_some() {
                    assert!(plan.contains("USING INDEX ix_nodes_search"), "{plan}");
                    if after || prefix.is_some_and(|p| !p.is_empty()) {
                        assert!(
                            plan.contains("search_key>?")
                                || plan.contains("(search_key,name_key,node_id)>(?,?,?)"),
                            "{plan}"
                        );
                    }
                } else if after {
                    assert!(
                        plan.contains("name_key>?") || plan.contains("(name_key,node_id)>(?,?)"),
                        "cursor must seek into the index: {plan}"
                    );
                }
            }
        }
    }
}

#[test]
fn paginates_one_hundred_thousand_children_with_bounded_pages() {
    let mut f = fresh();
    let start = Instant::now();
    let tx = f
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let blob = BlobId::new_random();
    tx.execute(
        "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,123)",
        params![f.seed.vault_id.as_bytes(), blob.as_bytes(), [7u8; 32]],
    )
    .unwrap();
    tx.execute("INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,-100123,1,'available')",params![f.seed.vault_id.as_bytes(),blob.as_bytes()]).unwrap();
    {
        let mut stmt=tx.prepare("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision,current_version_id) VALUES(?1,?2,?3,'file',?4,?4,1,?5)").unwrap();
        let mut version = tx
            .prepare("INSERT INTO versions VALUES(?1,?2,?3,?4,'2026-11-06T00:00:00Z')")
            .unwrap();
        for i in 0u64..100_000 {
            let mut bytes = [4; 16];
            bytes[8..].copy_from_slice(&i.to_be_bytes());
            let mut version_bytes = [5; 16];
            version_bytes[8..].copy_from_slice(&i.to_be_bytes());
            let name = format!("item-{i:06}");
            stmt.execute(params![
                f.seed.vault_id.as_bytes(),
                bytes,
                f.seed.root_id.as_bytes(),
                name,
                version_bytes
            ])
            .unwrap();
            version
                .execute(params![
                    f.seed.vault_id.as_bytes(),
                    version_bytes,
                    bytes,
                    blob.as_bytes()
                ])
                .unwrap();
        }
    }
    tx.commit().unwrap();
    let seeded = start.elapsed();
    let browsing = Instant::now();
    let mut query = children::ChildrenQuery::new(f.seed.vault_id, f.seed.root_id);
    query.limit = PageSize::new(997).unwrap();
    let mut cursor = None;
    let mut ids = HashSet::new();
    let mut seen = 0;
    loop {
        let page = children(&mut f, query.clone(), cursor).unwrap();
        assert!(page.items.len() <= 997);
        for item in page.items {
            assert_eq!(item.size, Some(123));
            assert_eq!(item.availability, Some(RemoteAvailability::Available));
            assert_eq!(item.node.name.unwrap().as_str(), format!("item-{seen:06}"));
            assert!(ids.insert(item.node.id));
            seen += 1;
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, 100_000);
    let mut query = search::SearchQuery::new(f.seed.vault_id, "item-099").unwrap();
    query.limit = PageSize::new(1000).unwrap();
    let page = search(&mut f, query, None).unwrap();
    assert_eq!(page.items.len(), 1000);
    assert!(page.next.is_none());
    eprintln!(
        "100k catalog: seed={seeded:?}, browse+search={:?}",
        browsing.elapsed()
    );
}

#[test]
fn migration_v2_to_v3_preserves_nodes_and_generation_changes_transactionally() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn =
        connection::open(&dir.path().join("db.sqlite3"), Duration::from_secs(1)).unwrap();
    migrations::migrate_to(
        &mut conn,
        &dir.path().join("backups"),
        Duration::from_secs(10),
        0,
        2,
        None,
    )
    .unwrap();
    let seed = crate::tests::seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    let saved = migrations::migrate(
        &mut conn,
        &dir.path().join("backups"),
        Duration::from_secs(10),
        0,
    )
    .unwrap();
    assert!(saved.unwrap().is_file());
    let mut state = NavigationState::new();
    let (first, _) = state.snapshot(&conn, seed.vault_id).unwrap();
    assert_eq!(first.generation(), 0);
    conn.execute_batch("BEGIN; UPDATE vaults SET head_seq=1; ROLLBACK;")
        .unwrap();
    assert_eq!(state.snapshot(&conn, seed.vault_id).unwrap().0, first);
    conn.execute_batch("UPDATE catalog_generation SET generation=9223372036854775807;")
        .unwrap();
    assert!(conn.execute("UPDATE vaults SET head_seq=1", []).is_err());
    assert_eq!(super::vault(&conn, seed.vault_id).unwrap().head_seq, 0);
}

#[test]
fn the_order_of_a_file_outside_sqlite_matches_the_listing() {
    use super::order::FileOrder;
    let mut f = fresh();
    let root = f.seed.root_id;
    let files = [
        ("b.txt", 30, 3),
        ("A.pdf", 10, 5),
        ("c.pdf", 20, 1),
        ("d.zip", 40, 4),
        ("e", 5, 2),
        ("Èlan.txt", 30, 6),
    ];
    for (index, (name, size, second)) in files.into_iter().enumerate() {
        let mut file = crate::tests::metadata(&f.seed, name);
        file.sha256 = Hash256::from_bytes([index as u8 + 40; 32]);
        file.size = size;
        file.created_at =
            gramvault_protocol::scalars::Timestamp::parse(&format!("2026-11-06T00:00:0{second}Z"))
                .unwrap();
        transactions::file(&mut f.conn, &file).unwrap();
    }
    add(&mut f, root, "Z");
    let vault = f.seed.vault_id;
    for sort in [
        SortKey::Name,
        SortKey::Type,
        SortKey::Size,
        SortKey::Uploaded,
    ] {
        for descending in [false, true] {
            let mut query = children::ChildrenQuery::new(vault, root);
            query.sort = sort;
            query.descending = descending;
            let page = children(&mut f, query, None).unwrap();
            let orders: Vec<FileOrder> = page
                .items
                .iter()
                .filter_map(|item| FileOrder::of_entry(sort, item))
                .collect();
            assert_eq!(orders.len(), files.len(), "{sort:?}");
            for pair in orders.windows(2) {
                assert!(
                    pair[1].comes_after(&pair[0], descending),
                    "{sort:?} descending={descending}"
                );
            }
        }
    }
    // A file still uploading is newer than every confirmed one.
    let name = LogicalName::new("new.txt").unwrap();
    let upload = FileOrder::of_upload(SortKey::Uploaded, &name, Some(1), NodeId::new_random());
    let mut query = children::ChildrenQuery::new(vault, root);
    query.sort = SortKey::Uploaded;
    let page = children(&mut f, query, None).unwrap();
    for item in &page.items {
        if let Some(order) = FileOrder::of_entry(SortKey::Uploaded, item) {
            assert!(upload.comes_after(&order, false));
        }
    }
}

#[test]
fn a_folder_size_counts_the_current_files_at_any_depth() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let vault = f.seed.vault_id;
    let photos = add(&mut f, root, "Photos");
    let summer = add(&mut f, photos, "Summer");
    let deep = add(&mut f, summer, "Deep");
    let empty = add(&mut f, root, "Empty");
    let put = |f: &mut Fixture, parent, name: &str, size| {
        let mut file = crate::tests::metadata(&f.seed, name);
        file.parent_id = parent;
        file.size = size;
        transactions::file(&mut f.conn, &file).unwrap();
        file.node_id
    };
    put(&mut f, root, "outside", 1_000);
    put(&mut f, photos, "a", 1);
    let trashed = put(&mut f, summer, "b", 20);
    put(&mut f, deep, "c", 300);
    put(&mut f, deep, "zero", 0);
    let sizes = |f: &Fixture, folders: &[NodeId]| {
        folder_size::sizes(&f.conn, vault, folders, Duration::MAX)
            .unwrap()
            .sizes
            .into_iter()
            .map(|size| (size.node_id, size.files, size.bytes))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sizes(&f, &[empty, photos, summer, root]),
        [
            (empty, 0, 0),
            (photos, 4, 321),
            (summer, 3, 320),
            (root, 5, 1_321)
        ]
    );
    // Out of time: one folder is read all the same, the others are not.
    let short = folder_size::sizes(&f.conn, vault, &[summer, root], Duration::ZERO).unwrap();
    assert_eq!((short.read, short.sizes.len()), (1, 1));
    assert_eq!(short.sizes[0].node_id, summer);
    let trash = |f: &Fixture, node: NodeId| {
        f.conn
            .execute(
                "UPDATE nodes SET deleted_at='2026-11-06T00:00:00Z' WHERE node_id=?1",
                [node.as_bytes()],
            )
            .unwrap();
    };
    trash(&f, trashed);
    assert_eq!(sizes(&f, &[photos]), [(photos, 3, 301)]);
    // A trashed folder takes everything below it away, and has no size.
    trash(&f, deep);
    assert_eq!(
        sizes(&f, &[photos, deep, summer]),
        [(photos, 1, 1), (summer, 0, 0)]
    );
    // Not a folder of this archive, or a file: left out.
    assert_eq!(sizes(&f, &[NodeId::new_random(), trashed]), []);
}

#[test]
fn a_folder_size_follows_the_current_version_and_reads_only_indexes() {
    let mut f = fresh();
    let vault = f.seed.vault_id;
    let root = f.seed.root_id;
    let folder = add(&mut f, root, "Docs");
    let mut file = crate::tests::metadata(&f.seed, "report");
    file.parent_id = folder;
    file.size = 10;
    transactions::file(&mut f.conn, &file).unwrap();
    // A second version, larger: only that one counts.
    let (blob, version) = (BlobId::new_random(), VersionId::new_random());
    f.conn
        .execute(
            "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,70)",
            params![vault.as_bytes(), blob.as_bytes(), [9u8; 32]],
        )
        .unwrap();
    f.conn
        .execute(
            "INSERT INTO versions(vault_id,version_id,node_id,blob_id,created_at) VALUES(?1,?2,?3,?4,'2026-11-07T00:00:00Z')",
            params![vault.as_bytes(), version.as_bytes(), file.node_id.as_bytes(), blob.as_bytes()],
        )
        .unwrap();
    f.conn
        .execute(
            "UPDATE nodes SET current_version_id=?1 WHERE node_id=?2",
            params![version.as_bytes(), file.node_id.as_bytes()],
        )
        .unwrap();
    let size = folder_size::sizes(&f.conn, vault, &[folder], Duration::MAX)
        .unwrap()
        .sizes[0];
    assert_eq!((size.files, size.bytes), (1, 70));

    let mut stmt = f
        .conn
        .prepare(&format!("EXPLAIN QUERY PLAN {}", folder_size::SQL))
        .unwrap();
    let plan = stmt
        .query_map(params![vault.as_bytes(), folder.as_bytes()], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("SEARCH n USING INDEX ix_nodes_children_dirs (vault_id=? AND parent_id=?)"),
        "{plan}"
    );
    assert!(
        plan.contains("SEARCH n USING INDEX ix_nodes_children_size (vault_id=? AND parent_id=?)"),
        "{plan}"
    );
}
