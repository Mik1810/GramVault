use super::*;
use crate::{
    connection, migrations,
    tests::{metadata, seed},
    transactions,
};
use gramvault_domain::LogicalName;
use std::time::Duration;

fn catalog() -> (Connection, crate::VaultSeed, tempfile::TempDir) {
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
        migrations::SCHEMA_VERSION,
        None,
    )
    .unwrap();
    let seed = seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    (conn, seed, dir)
}

fn dir(conn: &mut Connection, seed: &crate::VaultSeed, parent: NodeId, name: &str) -> NodeId {
    let id = NodeId::new_random();
    transactions::directory(
        conn,
        seed.vault_id,
        id,
        parent,
        &LogicalName::new(name).unwrap(),
    )
    .unwrap();
    id
}

fn at(second: u32) -> Timestamp {
    Timestamp::parse(&format!("2026-11-26T10:00:{second:02}Z")).unwrap()
}

#[test]
fn purge_plan_takes_trashed_subtrees_children_first() {
    let (mut conn, seed, _dir) = catalog();
    let a = dir(&mut conn, &seed, seed.root_id, "a");
    let b = dir(&mut conn, &seed, a, "b");
    let kept = dir(&mut conn, &seed, seed.root_id, "kept");
    let trash = |conn: &Connection, node: NodeId| {
        conn.execute(
            "UPDATE nodes SET deleted_at='2026-11-01T00:00:00Z' WHERE vault_id=?1 AND node_id=?2",
            params![seed.vault_id.as_bytes(), node.as_bytes()],
        )
        .unwrap();
    };
    trash(&conn, b);
    trash(&conn, a);
    let order: Vec<NodeId> = purge_plan(&conn, seed.vault_id, None)
        .unwrap()
        .into_iter()
        .map(|(node, _)| node)
        .collect();
    assert_eq!(order, vec![b, a]);
    let only_b: Vec<NodeId> = purge_plan(&conn, seed.vault_id, Some(&[b]))
        .unwrap()
        .into_iter()
        .map(|(node, _)| node)
        .collect();
    assert_eq!(only_b, vec![b]);
    // Only nodes in the trash can be purged.
    assert!(purge_plan(&conn, seed.vault_id, Some(&[kept])).is_err());
    assert!(matches!(
        purge_plan(&conn, seed.vault_id, Some(&[NodeId::new_random()])),
        Err(CatalogError::NotFound)
    ));
}

#[test]
fn active_subtree_lists_children_before_parents_and_skips_trashed() {
    let (mut conn, seed, _dir) = catalog();
    let a = dir(&mut conn, &seed, seed.root_id, "a");
    let b = dir(&mut conn, &seed, a, "b");
    let mut file = metadata(&seed, "f");
    file.parent_id = b;
    transactions::file(&mut conn, &file).unwrap();
    let old = dir(&mut conn, &seed, a, "old");
    conn.execute(
        "UPDATE nodes SET deleted_at='2026-11-01T00:00:00Z' WHERE vault_id=?1 AND node_id=?2",
        params![seed.vault_id.as_bytes(), old.as_bytes()],
    )
    .unwrap();
    let order = active_subtree(&conn, seed.vault_id, a).unwrap();
    assert_eq!(order, vec![file.node_id, b, a]);
    assert!(!order.contains(&old));
    assert!(matches!(
        active_subtree(&conn, seed.vault_id, old),
        Err(CatalogError::NotFound)
    ));
}

#[test]
fn jobs_persist_their_plan_progress_and_lease() {
    let (mut conn, seed, _dir) = catalog();
    let a = dir(&mut conn, &seed, seed.root_id, "a");
    let b = dir(&mut conn, &seed, a, "b");
    let job_id = JobId::new_random();
    let job = create(
        &mut conn,
        seed.vault_id,
        &NewJob {
            job_id,
            kind: JobKind::Trash,
            root: a,
            source_job: None,
            created_at: at(1),
            items: vec![b, a],
        },
    )
    .unwrap();
    assert_eq!(
        (job.state, job.root, job.kind),
        (JobState::Queued, a, JobKind::Trash)
    );
    // The active job is the lease on its root.
    assert!(matches!(
        create(
            &mut conn,
            seed.vault_id,
            &NewJob {
                job_id: JobId::new_random(),
                kind: JobKind::Trash,
                root: a,
                source_job: None,
                created_at: at(2),
                items: vec![a],
            },
        ),
        Err(CatalogError::TransferOccupied)
    ));
    assert_eq!(active(&conn, seed.vault_id).unwrap().len(), 1);
    let plan = items(&conn, seed.vault_id, job_id).unwrap();
    assert_eq!(
        plan.iter().map(|i| i.node_id).collect::<Vec<_>>(),
        vec![b, a]
    );
    assert!(plan.iter().all(|i| i.state == ItemState::Queued));

    // Operation IDs must reference real operations and are set once.
    let op = OperationId::new_random();
    assert!(
        update_item(
            &conn,
            seed.vault_id,
            job_id,
            b,
            Some(op),
            ItemState::Running,
            None
        )
        .is_err()
    );
    update_item(
        &conn,
        seed.vault_id,
        job_id,
        b,
        None,
        ItemState::Skipped,
        None,
    )
    .unwrap();
    let paused = set_state(
        &conn,
        seed.vault_id,
        job_id,
        JobState::Paused,
        Some("plan_changed"),
    )
    .unwrap();
    assert_eq!(paused.reason.as_deref(), Some("plan_changed"));
    assert!(
        set_state(
            &conn,
            seed.vault_id,
            job_id,
            JobState::Running,
            Some("bad reason")
        )
        .is_err()
    );
    let done = set_state(&conn, seed.vault_id, job_id, JobState::Complete, None).unwrap();
    assert_eq!(done.reason, None);
    assert!(matches!(
        set_state(&conn, seed.vault_id, job_id, JobState::Running, None),
        Err(CatalogError::InvalidTransition)
    ));
    assert!(active(&conn, seed.vault_id).unwrap().is_empty());
    assert_eq!(
        last_trash(&conn, seed.vault_id, a).unwrap().unwrap().job_id,
        job_id
    );
    assert!(
        conn.execute("DELETE FROM jobs", []).is_err(),
        "audit retained"
    );
    assert!(
        conn.execute(
            "UPDATE job_items SET position=9 WHERE job_id=?1",
            [job_id.as_bytes()]
        )
        .is_err(),
        "plan immutable"
    );
}
