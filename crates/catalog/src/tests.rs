use super::*;
use gramvault_domain::{
    commands::{Action, Command},
    *,
};
use gramvault_protocol::scalars::Timestamp;
use rusqlite::{Connection, TransactionBehavior, params};
use std::{sync::atomic::AtomicBool, time::Duration};

struct Fixture {
    conn: Connection,
    seed: VaultSeed,
    dir: tempfile::TempDir,
}
pub(crate) fn seed() -> VaultSeed {
    VaultSeed {
        vault_id: VaultId::new_random(),
        account_id: 1,
        chat_id: -100123,
        root_id: NodeId::new_random(),
        writer_id: WriterId::new_random(),
        genesis_hash: Hash256::from_bytes([1; 32]),
        policy: VaultPolicy::default(),
    }
}
fn fresh(version: u32) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = connection::open(
        &dir.path().join("catalog.sqlite3"),
        Duration::from_millis(30),
    )
    .unwrap();
    migrations::migrate_to(
        &mut conn,
        &dir.path().join("backups"),
        Duration::from_secs(10),
        0,
        version,
        None,
    )
    .unwrap();
    let seed = seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    Fixture { conn, seed, dir }
}
fn metadata(seed: &VaultSeed, name: &str) -> FileMetadata {
    FileMetadata {
        vault_id: seed.vault_id,
        node_id: NodeId::new_random(),
        parent_id: seed.root_id,
        name: LogicalName::new(name).unwrap(),
        version_id: VersionId::new_random(),
        blob_id: BlobId::new_random(),
        sha256: Hash256::from_bytes([2; 32]),
        size: 5,
        created_at: Timestamp::parse("2026-11-06T00:00:00Z").unwrap(),
    }
}
fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}
fn backup_reader(path: &std::path::Path) -> Connection {
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    connection::register_functions(&c).unwrap();
    c
}

#[test]
fn empty_database_has_all_tables_and_effective_durability_settings() {
    let f = fresh(2);
    let info = queries::info(&f.conn, &f.dir.path().join("catalog.sqlite3")).unwrap();
    assert_eq!(info.schema_version, 2);
    assert!(info.foreign_keys);
    assert_eq!(info.journal_mode, "wal");
    assert_eq!(info.synchronous, 2);
    assert_eq!(info.busy_timeout_ms, 30);
    assert_eq!(info.wal_autocheckpoint, 1000);
    let tables: i64 = f
        .conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 16);
    let strict:i64=f.conn.query_row("SELECT count(*) FROM pragma_table_list WHERE schema='main' AND name NOT LIKE 'sqlite_%' AND strict=1",[],|r|r.get(0)).unwrap();
    assert_eq!(strict, 16);
    queries::integrity(&f.conn).unwrap();
    let mut st = f
        .conn
        .prepare("SELECT name FROM pragma_table_info('blobs') ORDER BY cid")
        .unwrap();
    let columns = st
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(columns, ["vault_id", "blob_id", "sha256", "size"]);
}

#[test]
fn file_node_current_version_and_blob_commit_atomically_and_survive_reopen() {
    let mut f = fresh(2);
    let file = metadata(&f.seed, "CAFÉ.pdf");
    transactions::file(&mut f.conn, &file).unwrap();
    assert_eq!(count(&f.conn, "nodes"), 2);
    assert_eq!(count(&f.conn, "versions"), 1);
    assert_eq!(count(&f.conn, "blobs"), 1);
    queries::integrity(&f.conn).unwrap();
    let path = f.dir.path().join("catalog.sqlite3");
    drop(f.conn);
    let conn = connection::open(&path, Duration::from_millis(30)).unwrap();
    let node = queries::get_node(&conn, f.seed.vault_id, file.node_id)
        .unwrap()
        .unwrap();
    assert_eq!(node.name.as_ref().unwrap().key().as_str(), "café.pdf");
    let bytes: i64 = conn
        .query_row("SELECT size FROM blobs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bytes, 5);
    assert!(
        queries::get_node(&conn, VaultId::new_random(), file.node_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn failure_after_blob_and_node_insert_rolls_back_everything() {
    let mut f = fresh(2);
    let file = metadata(&f.seed, "failed");
    assert!(transactions::file_inner(&mut f.conn, &file, true).is_err());
    assert_eq!(count(&f.conn, "nodes"), 1);
    assert_eq!(count(&f.conn, "versions"), 0);
    assert_eq!(count(&f.conn, "blobs"), 0);
    queries::integrity(&f.conn).unwrap();
}

#[test]
fn same_blob_can_back_two_files_but_cannot_change_its_content() {
    let mut f = fresh(2);
    let one = metadata(&f.seed, "one");
    transactions::file(&mut f.conn, &one).unwrap();
    let mut two = metadata(&f.seed, "two");
    two.blob_id = one.blob_id;
    transactions::file(&mut f.conn, &two).unwrap();
    assert_eq!(count(&f.conn, "blobs"), 1);
    assert_eq!(count(&f.conn, "versions"), 2);
    let mut bad = metadata(&f.seed, "bad");
    bad.blob_id = one.blob_id;
    bad.size = 6;
    assert!(matches!(
        transactions::file(&mut f.conn, &bad),
        Err(CatalogError::Domain(DomainError::IntegrityMismatch))
    ));
    assert_eq!(count(&f.conn, "nodes"), 3);
    let duplicate = metadata(&f.seed, "duplicate-content");
    assert!(transactions::file(&mut f.conn, &duplicate).is_err());
    assert_eq!(count(&f.conn, "blobs"), 1);
}

#[test]
fn sql_rejects_duplicate_names_root_and_wrong_hash_uuid_or_revision() {
    let mut f = fresh(2);
    let node = NodeId::new_random();
    transactions::directory(
        &mut f.conn,
        f.seed.vault_id,
        node,
        f.seed.root_id,
        &LogicalName::new("CAFÉ").unwrap(),
    )
    .unwrap();
    let insert = "INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision) VALUES(?1,?2,?3,'dir',?4,?5,?6)";
    assert!(
        f.conn
            .execute(
                insert,
                params![
                    f.seed.vault_id.as_bytes(),
                    NodeId::new_random().as_bytes(),
                    f.seed.root_id.as_bytes(),
                    "cafe\u{301}",
                    "café",
                    1
                ]
            )
            .is_err()
    );
    assert!(
        f.conn
            .execute(
                insert,
                params![
                    f.seed.vault_id.as_bytes(),
                    NodeId::new_random().as_bytes(),
                    f.seed.root_id.as_bytes(),
                    "safe",
                    "WRONG",
                    1
                ]
            )
            .is_err()
    );
    assert!(
        f.conn
            .execute(
                insert,
                params![
                    f.seed.vault_id.as_bytes(),
                    NodeId::new_random().as_bytes(),
                    f.seed.root_id.as_bytes(),
                    "safe",
                    "safe",
                    0
                ]
            )
            .is_err()
    );
    assert!(
        f.conn
            .execute(
                insert,
                params![
                    f.seed.vault_id.as_bytes(),
                    &[1_u8; 15][..],
                    f.seed.root_id.as_bytes(),
                    "safe",
                    "safe",
                    1
                ]
            )
            .is_err()
    );
    assert!(
        f.conn
            .execute(
                "INSERT INTO nodes(vault_id,node_id,kind,revision) VALUES(?1,?2,'dir',1)",
                params![f.seed.vault_id.as_bytes(), NodeId::new_random().as_bytes()]
            )
            .is_err()
    );
    assert!(
        f.conn
            .execute(
                "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,0)",
                params![
                    f.seed.vault_id.as_bytes(),
                    BlobId::new_random().as_bytes(),
                    &[0_u8; 31][..]
                ]
            )
            .is_err()
    );
    assert!(
        f.conn
            .execute("UPDATE nodes SET revision=2 WHERE parent_id IS NULL", [])
            .is_err()
    );
    assert!(
        f.conn
            .execute("DELETE FROM nodes WHERE parent_id IS NULL", [])
            .is_err()
    );
    queries::integrity(&f.conn).unwrap();
}

#[test]
fn foreign_vault_and_current_version_of_another_node_are_rejected() {
    let mut f = fresh(2);
    let other = seed();
    transactions::create_vault(&mut f.conn, &other).unwrap();
    assert!(f.conn.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision) VALUES(?1,?2,?3,'dir','wrong','wrong',1)",params![other.vault_id.as_bytes(),NodeId::new_random().as_bytes(),f.seed.root_id.as_bytes()]).is_err());
    let one = metadata(&f.seed, "one");
    transactions::file(&mut f.conn, &one).unwrap();
    let mut two = metadata(&f.seed, "two");
    two.blob_id = one.blob_id;
    transactions::file(&mut f.conn, &two).unwrap();
    assert!(
        f.conn
            .execute(
                "UPDATE nodes SET current_version_id=?1 WHERE vault_id=?2 AND node_id=?3",
                params![
                    two.version_id.as_bytes(),
                    f.seed.vault_id.as_bytes(),
                    one.node_id.as_bytes()
                ]
            )
            .is_err()
    );
    assert!(f.conn.execute("UPDATE nodes SET kind='dir',current_version_id=NULL WHERE vault_id=?1 AND node_id=?2",params![f.seed.vault_id.as_bytes(),one.node_id.as_bytes()]).is_err());
    assert!(
        f.conn
            .execute(
                "INSERT INTO remote_objects VALUES(?1,?2,-100123,100,'available',NULL)",
                params![other.vault_id.as_bytes(), one.blob_id.as_bytes()]
            )
            .is_err()
    );
    queries::integrity(&f.conn).unwrap();
}

#[test]
fn migration_upgrade_backs_up_committed_wal_data() {
    let mut f = fresh(1);
    f.conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let id = NodeId::new_random();
    transactions::directory(
        &mut f.conn,
        f.seed.vault_id,
        id,
        f.seed.root_id,
        &LogicalName::new("in-wal").unwrap(),
    )
    .unwrap();
    assert!(
        queries::info(&f.conn, &f.dir.path().join("catalog.sqlite3"))
            .unwrap()
            .wal_bytes
            > 0
    );
    let saved = migrations::migrate(
        &mut f.conn,
        &f.dir.path().join("backups"),
        Duration::from_secs(10),
        0,
    )
    .unwrap()
    .unwrap();
    assert_eq!(migrations::validate_history(&f.conn).unwrap(), 2);
    let backup = backup_reader(&saved);
    assert_eq!(migrations::validate_history(&backup).unwrap(), 1);
    assert_eq!(count(&backup, "nodes"), 2);
    assert_eq!(
        queries::get_node(&backup, f.seed.vault_id, id)
            .unwrap()
            .unwrap()
            .name
            .unwrap()
            .as_str(),
        "in-wal"
    );
    queries::integrity(&backup).unwrap();
}

#[test]
fn migration_failure_restores_previous_schema_and_retry_succeeds() {
    let mut f = fresh(1);
    let backups = f.dir.path().join("backups");
    assert!(
        migrations::migrate_to(
            &mut f.conn,
            &backups,
            Duration::from_secs(10),
            0,
            2,
            Some(2)
        )
        .is_err()
    );
    assert_eq!(migrations::validate_history(&f.conn).unwrap(), 1);
    assert_eq!(count(&f.conn, "nodes"), 1);
    assert_eq!(
        f.conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='operations'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    migrations::migrate(&mut f.conn, &backups, Duration::from_secs(10), 0).unwrap();
    assert_eq!(migrations::validate_history(&f.conn).unwrap(), 2);
}

#[test]
fn initial_migration_failure_leaves_no_half_schema() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn =
        connection::open(&dir.path().join("db.sqlite3"), Duration::from_millis(30)).unwrap();
    assert!(
        migrations::migrate_to(
            &mut conn,
            &dir.path().join("backups"),
            Duration::from_secs(10),
            0,
            2,
            Some(2)
        )
        .is_err()
    );
    assert_eq!(migrations::validate_history(&conn).unwrap(), 0);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn mismatched_checksum_and_missing_ledger_are_rejected() {
    let f = fresh(2);
    f.conn
        .execute(
            "UPDATE schema_migrations SET checksum=zeroblob(32) WHERE version=1",
            [],
        )
        .unwrap();
    assert!(matches!(
        migrations::validate_history(&f.conn),
        Err(CatalogError::MigrationHistory)
    ));
    let f = fresh(2);
    f.conn
        .execute("DELETE FROM schema_migrations WHERE version=1", [])
        .unwrap();
    assert!(matches!(
        migrations::validate_history(&f.conn),
        Err(CatalogError::MigrationHistory)
    ));
}

#[test]
fn newer_and_foreign_databases_are_not_adopted_or_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foreign.sqlite3");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE private_data(value); INSERT INTO private_data VALUES(42);")
        .unwrap();
    drop(conn);
    assert!(matches!(
        connection::open(&path, Duration::from_millis(30)),
        Err(CatalogError::ForeignDatabase)
    ));
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);
    assert!(matches!(
        connection::open(&path, Duration::from_millis(30)),
        Err(CatalogError::NewerSchema { found: 99, .. })
    ));
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        conn.query_row("SELECT value FROM private_data", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        42
    );
    assert_eq!(
        conn.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
}

#[test]
fn backup_disk_reserve_and_timeout_fail_without_schema_changes() {
    let mut f = fresh(1);
    let backups = f.dir.path().join("backups");
    assert!(matches!(
        migrations::migrate(&mut f.conn, &backups, Duration::from_secs(10), u64::MAX),
        Err(CatalogError::DiskBudget)
    ));
    assert_eq!(migrations::validate_history(&f.conn).unwrap(), 1);
    assert!(migrations::migrate(&mut f.conn, &backups, Duration::ZERO, 0).is_err());
    assert_eq!(migrations::validate_history(&f.conn).unwrap(), 1);
    assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 0);
}

#[test]
fn sql_tree_pages_all_children_and_applies_domain_rules_in_a_snapshot() {
    let mut f = fresh(2);
    for n in 0..260 {
        transactions::directory(
            &mut f.conn,
            f.seed.vault_id,
            NodeId::new_random(),
            f.seed.root_id,
            &LogicalName::new(format!("dir-{n}")).unwrap(),
        )
        .unwrap();
    }
    let view = SqlTreeView::new(&f.conn, f.seed.vault_id);
    assert_eq!(
        view.children(f.seed.root_id)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .len(),
        260
    );
    let node = NodeId::new_random();
    let command = Command {
        operation_id: OperationId::new_random(),
        vault_id: f.seed.vault_id,
        action: Action::CreateDirectory {
            node_id: node,
            parent_id: f.seed.root_id,
            name: LogicalName::new("DIR-0").unwrap(),
        },
    };
    assert!(matches!(
        queries::validate(&mut f.conn, &command, &AtomicBool::new(false)),
        Err(CatalogError::Domain(DomainError::NameConflict { .. }))
    ));
}

#[test]
fn actual_children_and_search_queries_use_indexes_without_temp_sort() {
    let f = fresh(2);
    let cases = [
        (
            queries::CHILDREN_FIRST,
            vec![
                rusqlite::types::Value::Blob(f.seed.vault_id.into_bytes().to_vec()),
                rusqlite::types::Value::Blob(f.seed.root_id.into_bytes().to_vec()),
                10.into(),
            ],
        ),
        (
            queries::CHILDREN_NEXT,
            vec![
                rusqlite::types::Value::Blob(f.seed.vault_id.into_bytes().to_vec()),
                rusqlite::types::Value::Blob(f.seed.root_id.into_bytes().to_vec()),
                "a".to_owned().into(),
                rusqlite::types::Value::Blob(NodeId::new_random().into_bytes().to_vec()),
                10.into(),
            ],
        ),
        (
            queries::SEARCH_RANGE,
            vec![
                rusqlite::types::Value::Blob(f.seed.vault_id.into_bytes().to_vec()),
                "a".to_owned().into(),
                "b".to_owned().into(),
                10.into(),
            ],
        ),
    ];
    for (sql, values) in cases {
        let mut stmt = f
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let plan = stmt
            .query_map(rusqlite::params_from_iter(values.iter()), |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join(" ");
        assert!(plan.contains("INDEX"), "{plan}");
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        let mut actual = f.conn.prepare(sql).unwrap();
        assert!(
            actual
                .query(rusqlite::params_from_iter(values.iter()))
                .unwrap()
                .next()
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn job_operations_cannot_cross_vault_even_by_reassigning_their_owner() {
    let mut f = fresh(2);
    let other = seed();
    transactions::create_vault(&mut f.conn, &other).unwrap();
    let operation = OperationId::new_random();
    let job = OperationId::new_random();
    let item = OperationId::new_random();
    f.conn.execute("INSERT INTO operations(operation_id,vault_id,kind,payload_json,state,created_at) VALUES(?1,?2,'dir_create','{}','queued','2026-11-06')", params![operation.as_bytes(),f.seed.vault_id.as_bytes()]).unwrap();
    f.conn
        .execute(
            "INSERT INTO jobs(job_id,vault_id,kind,state) VALUES(?1,?2,'import','queued')",
            params![job.as_bytes(), other.vault_id.as_bytes()],
        )
        .unwrap();
    assert!(f.conn.execute("INSERT INTO job_items(job_id,item_id,operation_id,state) VALUES(?1,?2,?3,'queued')",params![job.as_bytes(),item.as_bytes(),operation.as_bytes()]).is_err());
    assert!(
        f.conn
            .execute(
                "UPDATE jobs SET vault_id=?1 WHERE job_id=?2",
                params![f.seed.vault_id.as_bytes(), job.as_bytes()]
            )
            .is_err()
    );
    assert!(
        f.conn
            .execute(
                "UPDATE operations SET vault_id=?1 WHERE operation_id=?2",
                params![other.vault_id.as_bytes(), operation.as_bytes()]
            )
            .is_err()
    );
    queries::integrity(&f.conn).unwrap();
}

#[test]
fn sqlite_contention_returns_busy_with_finite_timeout_then_recovers() {
    let mut f = fresh(2);
    let other = connection::open(
        &f.dir.path().join("catalog.sqlite3"),
        Duration::from_millis(10),
    )
    .unwrap();
    let tx = f
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let error = other
        .execute("UPDATE vaults SET head_seq=head_seq", [])
        .unwrap_err();
    assert_eq!(
        error.sqlite_error().unwrap().code,
        rusqlite::ErrorCode::DatabaseBusy
    );
    drop(tx);
    other
        .execute("UPDATE vaults SET head_seq=head_seq", [])
        .unwrap();
}
