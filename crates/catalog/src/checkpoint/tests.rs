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

/// #65: the estimate used for the cadence of automatic checkpoints stays
/// close to the records a snapshot really writes.
#[test]
fn the_size_estimate_is_close_to_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let seed = seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    assert!(estimated_size(&conn, seed.vault_id).unwrap() < 1_000);
    for f in 0..20 {
        let folder = NodeId::new_random();
        let name = LogicalName::new(format!("folder {f}")).unwrap();
        transactions::directory(&mut conn, seed.vault_id, folder, seed.root_id, &name).unwrap();
        for i in 0..10 {
            let mut file = metadata(&seed, &format!("file {f}-{i}.txt"));
            file.parent_id = folder;
            file.sha256 = Hash256::from_bytes([u8::try_from(f * 10 + i).unwrap(); 32]);
            transactions::file(&mut conn, &file).unwrap();
        }
    }
    let estimate = estimated_size(&conn, seed.vault_id).unwrap();
    let records = dir.path().join("records.jsonl");
    snapshot_records(&mut conn, seed.vault_id, &records).unwrap();
    let real = std::fs::metadata(&records).unwrap().len();
    let ratio = estimate as f64 / real as f64;
    assert!(
        (0.8..1.25).contains(&ratio),
        "estimate {estimate}, real {real}"
    );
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

#[test]
fn a_rebuilt_catalog_keeps_only_the_checkpoints_still_on_its_history() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = open(dir.path());
    let seed = seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    let vault = seed.vault_id;
    // The rebuild started from the checkpoint at 3 and applied 4 and 5.
    for seq in [4_u8, 5] {
        conn.execute(
            "INSERT INTO applied_events(vault_id,seq,event_id,operation_id,event_hash,prev_hash,message_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                vault.as_bytes(),
                i64::from(seq),
                OperationId::new_random().as_bytes(),
                OperationId::new_random().as_bytes(),
                [seq; 32],
                [seq - 1; 32],
                i64::from(seq) * 10
            ],
        )
        .unwrap();
    }
    conn.execute("UPDATE vaults SET head_seq=5", []).unwrap();
    let record = |seq: u64, head: u8, state: &str, root: Option<i64>| CheckpointRecord {
        checkpoint_id: CheckpointId::new_random(),
        seq,
        head_hash: Hash256::from_bytes([head; 32]),
        root: root.and_then(MessageId::new),
        state: state.to_owned(),
        created_at: Timestamp::parse("2026-12-12T10:00:00Z").unwrap(),
    };
    let before = record(2, 2, "complete", Some(20));
    let started = record(3, 3, "complete", Some(30));
    let applied = record(4, 4, "complete", Some(40));
    let records = vec![
        before.clone(),
        started.clone(),
        applied.clone(),
        record(5, 9, "complete", Some(50)), // the branch set aside
        record(7, 7, "complete", Some(70)), // beyond the head
        record(4, 4, "failed", Some(41)),   // never completed
        record(2, 2, "complete", None),     // no root to start from
    ];

    assert_eq!(keep_checkpoints(&mut conn, vault, &records, 3).unwrap(), 3);
    let mut kept: Vec<_> = checkpoints(&conn, vault)
        .unwrap()
        .into_iter()
        .map(|c| c.checkpoint_id)
        .collect();
    kept.sort();
    let mut expected = vec![
        before.checkpoint_id,
        started.checkpoint_id,
        applied.checkpoint_id,
    ];
    expected.sort();
    assert_eq!(kept, expected);
    // Without a trusted start, only those matching an applied event stay.
    let other = tempfile::tempdir().unwrap();
    let mut fresh = open(other.path());
    transactions::create_vault(&mut fresh, &seed).unwrap();
    assert_eq!(
        keep_checkpoints(&mut fresh, vault, &records, 0).unwrap(),
        0,
        "head 0: nothing applied yet"
    );
}
