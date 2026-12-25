use super::*;
use crate::{connection, migrations, tests::seed, transactions};
use std::time::Duration;

fn catalog() -> (Connection, crate::VaultSeed, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = connection::open(
        &dir.path().join("catalog.sqlite3"),
        Duration::from_millis(30),
    )
    .unwrap();
    migrations::migrate(
        &mut conn,
        &dir.path().join("backups"),
        Duration::from_secs(10),
        0,
    )
    .unwrap();
    let seed = seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    (conn, seed, dir)
}

/// An operation of `kind` in `state`, with an event frozen at `seq` if any.
fn operation(
    conn: &Connection,
    vault: VaultId,
    kind: &str,
    state: &str,
    seq: Option<i64>,
) -> OperationId {
    let id = OperationId::new_random();
    conn.execute(
        "INSERT INTO operations(operation_id,vault_id,kind,payload_json,state,created_at) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            id.as_uuid().as_bytes(),
            vault.as_bytes(),
            kind,
            format!("{{\"kind\":\"{kind}\"}}"),
            state,
            format!("2026-12-12T10:00:{:02}Z", conn.query_row("SELECT COUNT(*) FROM operations", [], |r| r.get::<_, i64>(0)).unwrap())
        ],
    )
    .unwrap();
    if let Some(seq) = seq {
        conn.execute(
            "INSERT INTO outbox(operation_id,vault_id,seq,event_id,prev_hash,event_hash,event_bytes,state) VALUES(?1,?2,?3,?4,?5,?6,?7,'applied')",
            params![
                id.as_uuid().as_bytes(),
                vault.as_bytes(),
                seq,
                OperationId::new_random().as_uuid().as_bytes(),
                [0_u8; 32],
                [seq as u8; 32],
                format!("event {seq}").into_bytes()
            ],
        )
        .unwrap();
    }
    id
}

#[test]
fn the_queue_is_counted_by_kind_and_a_lost_fork_leaves_out_its_branch_and_the_queue() {
    let (conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    let before = operation(&conn, vault, "dir_create", "complete", Some(1));
    let lost = operation(&conn, vault, "node_rename", "complete", Some(2));
    let in_flight = operation(&conn, vault, "node_move", "event_sending", Some(3));
    let upload = operation(&conn, vault, "file_create", "data_sending", None);
    let rename = operation(&conn, vault, "node_rename", "queued", None);
    let _cancelled = operation(&conn, vault, "node_trash", "cancelled", None);

    // Only the operations with no event yet, and not finished, are queued.
    assert_eq!(
        queued_by_kind(&conn, vault).unwrap(),
        vec![("file_create".to_owned(), 1), ("node_rename".to_owned(), 1)]
    );
    // A restored version sends no file (#115): not counted as an upload.
    for (id, data) in [
        (&b"restored-version"[..], "none"),
        (b"uploaded-version", "upload"),
    ] {
        conn.execute(
            "INSERT INTO operations(operation_id,vault_id,kind,payload_json,state,created_at) VALUES(?1,?2,'file_version_add',?3,'queued','2026-12-12T10:00:00Z')",
            params![id, vault.as_bytes(), format!(r#"{{"data":{{"kind":"{data}"}}}}"#)],
        )
        .unwrap();
    }
    let counted = queued_by_kind(&conn, vault).unwrap();
    assert!(counted.contains(&("file_version_restore".to_owned(), 1)));
    assert!(counted.contains(&("file_version_add".to_owned(), 1)));
    conn.execute(
        "UPDATE operations SET state='cancelled' WHERE kind='file_version_add'",
        [],
    )
    .unwrap();
    // Nothing is left out while no fork was lost.
    assert!(collect(&conn, vault).unwrap().is_empty());

    conn.execute(
        "INSERT INTO forks(vault_id,seq,kept_message_id,lost) VALUES(?1,2,40,1)",
        [vault.as_bytes()],
    )
    .unwrap();
    let left = collect(&conn, vault).unwrap();
    let ids: Vec<_> = left
        .iter()
        .map(|item| (item.operation_id, item.sent))
        .collect();
    assert_eq!(
        ids,
        vec![
            (lost, true),
            (in_flight, true),
            (upload, false),
            (rename, false)
        ]
    );
    assert!(!ids.iter().any(|(id, _)| *id == before));
    assert_eq!(left[0].event_bytes.as_deref(), Some(b"event 2".as_slice()));
    assert_eq!(left[0].payload_json, "{\"kind\":\"node_rename\"}");

    // The rebuilt catalog keeps them, once.
    let (mut rebuilt, _rebuilt_dir) = {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = connection::open(
            &dir.path().join("catalog.sqlite3"),
            Duration::from_millis(30),
        )
        .unwrap();
        migrations::migrate(
            &mut conn,
            &dir.path().join("backups"),
            Duration::from_secs(10),
            0,
        )
        .unwrap();
        transactions::create_vault(&mut conn, &seed).unwrap();
        (conn, dir)
    };
    record(&mut rebuilt, vault, &left, "2026-12-12T11:00:00Z").unwrap();
    record(&mut rebuilt, vault, &left, "2026-12-12T11:05:00Z").unwrap();
    assert_eq!(count(&rebuilt, vault).unwrap(), 4);
}

fn left(id: OperationId, kind: &str, sent: bool) -> LeftOut {
    LeftOut {
        operation_id: id,
        kind: kind.to_owned(),
        payload_json: format!("{{\"kind\":\"{kind}\"}}"),
        sent,
        event_bytes: sent.then(|| b"event".to_vec()),
    }
}

#[test]
fn the_list_keeps_the_order_drops_what_was_applied_and_expires_after_a_week() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    let (folder, upload, rename, old) = (
        OperationId::new_random(),
        OperationId::new_random(),
        OperationId::new_random(),
        OperationId::new_random(),
    );
    record(
        &mut conn,
        vault,
        &[left(old, "node_trash", false)],
        "2026-12-01T09:00:00Z",
    )
    .unwrap();
    record(
        &mut conn,
        vault,
        &[
            left(folder, "dir_create", true),
            left(upload, "file_create", false),
            left(rename, "node_rename", false),
        ],
        "2026-12-12T11:00:00Z",
    )
    .unwrap();
    // The rebuilt catalog applied the folder's event: never expected, so it
    // is dropped and reported.
    conn.execute(
        "INSERT INTO applied_events(vault_id,seq,event_id,operation_id,event_hash,prev_hash,message_id) VALUES(?1,1,?2,?3,?4,?5,10)",
        params![
            vault.as_bytes(),
            OperationId::new_random().as_uuid().as_bytes(),
            folder.as_uuid().as_bytes(),
            [1_u8; 32],
            [0_u8; 32]
        ],
    )
    .unwrap();

    assert_eq!(
        expire(&mut conn, vault, "2026-12-05T11:00:00Z").unwrap(),
        vec![old]
    );
    let listed = list(&mut conn, vault).unwrap();
    assert_eq!(listed.applied, vec![folder]);
    let ids: Vec<_> = listed.entries.iter().map(|e| e.operation_id).collect();
    assert_eq!(ids, vec![upload, rename], "a week old is gone, order kept");
    assert_eq!(listed.entries[0].kind, "file_create");
    assert_eq!(listed.entries[0].left_at, "2026-12-12T11:00:00Z");
    assert_eq!(count(&conn, vault).unwrap(), 2);

    assert_eq!(remove(&mut conn, vault, &[upload, folder]).unwrap(), 1);
    let ids: Vec<_> = list(&mut conn, vault)
        .unwrap()
        .entries
        .iter()
        .map(|e| e.operation_id)
        .collect();
    assert_eq!(ids, vec![rename]);
}
