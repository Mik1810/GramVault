use super::*;
use crate::{
    connection, migrations,
    tests::{metadata, seed},
    transactions,
};
use gramvault_domain::LogicalName;
use std::time::Duration;

fn open(dir: &Path) -> Connection {
    let mut conn =
        connection::open(&dir.join("catalog.sqlite3"), Duration::from_millis(30)).unwrap();
    migrations::migrate_to(
        &mut conn,
        &dir.join("backups"),
        Duration::from_secs(10),
        0,
        migrations::SCHEMA_VERSION,
        None,
    )
    .unwrap();
    conn
}

fn rows(conn: &Connection, sql: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |r| (0..columns).map(|c| r.get(c)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn records_restore_into_an_empty_catalog_and_orphans_are_refused() {
    let source_dir = tempfile::tempdir().unwrap();
    let mut source = open(source_dir.path());
    let seed = seed();
    transactions::create_vault(&mut source, &seed).unwrap();
    let folder = NodeId::new_random();
    transactions::directory(
        &mut source,
        seed.vault_id,
        folder,
        seed.root_id,
        &LogicalName::new("folder").unwrap(),
    )
    .unwrap();
    let mut file = metadata(&seed, "inside.txt");
    file.parent_id = folder;
    transactions::file(&mut source, &file).unwrap();
    let records = source_dir.path().join("records.jsonl");
    let snapshot = snapshot_records(&mut source, seed.vault_id, &records).unwrap();
    assert_eq!(snapshot.counts.nodes.get(), 3);
    assert_eq!(snapshot.genesis_hash, seed.genesis_hash);

    let target_dir = tempfile::tempdir().unwrap();
    let mut target = open(target_dir.path());
    restore_records(&mut target, &seed, 0, snapshot.head_hash, &records).unwrap();
    for sql in [
        // Size and date for sorting (schema 11) are rebuilt identical too.
        "SELECT node_id,parent_id,kind,name,name_key,revision,current_version_id,deleted_at,sort_size,sort_uploaded FROM nodes ORDER BY node_id",
        "SELECT version_id,node_id,blob_id,created_at FROM versions ORDER BY version_id",
        "SELECT blob_id,sha256,size FROM blobs ORDER BY blob_id",
    ] {
        assert_eq!(rows(&source, sql), rows(&target, sql));
    }
    let unsorted: i64 = target
        .query_row(
            "SELECT count(*) FROM nodes WHERE kind='file' AND (sort_size IS NULL OR sort_uploaded IS NULL)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        unsorted, 0,
        "every restored file can be sorted by size and date"
    );
    assert!(
        restore_records(&mut target, &seed, 0, snapshot.head_hash, &records).is_err(),
        "only into an empty catalog"
    );

    // A node whose parent is not in the snapshot cannot be placed.
    let text = std::fs::read_to_string(&records).unwrap();
    let orphan = text.replacen(
        &format!("\"parent_id\":\"{folder}\""),
        &format!("\"parent_id\":\"{}\"", NodeId::new_random()),
        1,
    );
    assert_ne!(orphan, text);
    let broken = target_dir.path().join("orphan.jsonl");
    std::fs::write(&broken, orphan).unwrap();
    let empty_dir = tempfile::tempdir().unwrap();
    let mut empty = open(empty_dir.path());
    assert!(matches!(
        restore_records(&mut empty, &seed, 0, snapshot.head_hash, &broken),
        Err(CatalogError::InvalidEvent)
    ));
    let vaults: i64 = empty
        .query_row("SELECT count(*) FROM vaults", [], |r| r.get(0))
        .unwrap();
    assert_eq!(vaults, 0, "nothing partial is kept");
}
