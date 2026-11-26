use super::*;
use crate::{
    connection, migrations,
    tests::{metadata, seed},
    transactions,
};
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

fn at(second: u32) -> Timestamp {
    Timestamp::parse(&format!("2026-11-26T10:00:{second:02}Z")).unwrap()
}

#[test]
fn content_resolves_the_current_version_and_orders_copies_by_promise() {
    let (mut conn, seed, _dir) = catalog();
    let file = metadata(&seed, "report.pdf");
    transactions::file(&mut conn, &file).unwrap();
    for (message, state) in [(30, "missing"), (10, "unknown"), (20, "available")] {
        conn.execute(
            "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,?5)",
            params![seed.vault_id.as_bytes(), file.blob_id.as_bytes(), seed.chat_id, message, state],
        )
        .unwrap();
    }
    // A copy in another chat is never offered.
    conn.execute(
        "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,-999,5,'available')",
        params![seed.vault_id.as_bytes(), file.blob_id.as_bytes()],
    )
    .unwrap();
    let content = node_content(&conn, seed.vault_id, file.node_id).unwrap();
    assert_eq!(content.blob_id, file.blob_id);
    assert_eq!((content.size, content.sha256), (file.size, file.sha256));
    let order: Vec<_> = content
        .copies
        .iter()
        .map(|c| (c.locator.message_id.get(), c.availability))
        .collect();
    assert_eq!(
        order,
        vec![
            (20, RemoteAvailability::Available),
            (10, RemoteAvailability::Unknown),
            (30, RemoteAvailability::Missing)
        ]
    );
    let locator = content.copies[1].locator;
    mark_remote(
        &conn,
        seed.vault_id,
        locator,
        RemoteAvailability::Missing,
        &at(1),
    )
    .unwrap();
    let again = blob_content(&conn, seed.vault_id, file.blob_id).unwrap();
    assert_eq!(again.copies[0].locator.message_id.get(), 20);
    assert!(matches!(
        node_content(&conn, seed.vault_id, seed.root_id),
        Err(CatalogError::NotFound)
    ));
}

#[test]
fn cache_entries_round_trip_touch_monotonically_and_order_by_age() {
    let (mut conn, seed, _dir) = catalog();
    let files: Vec<_> = (0..3)
        .map(|n| metadata(&seed, &format!("file-{n}")))
        .collect();
    for (n, file) in files.iter().enumerate() {
        let mut file = file.clone();
        file.sha256 = Hash256::from_bytes([n as u8 + 10; 32]);
        transactions::file(&mut conn, &file).unwrap();
        cache_put(
            &conn,
            seed.vault_id,
            &CacheEntry {
                blob_id: file.blob_id,
                path: format!("blobs/{}", file.blob_id),
                size: file.size,
                verified_at: Some(at(n as u32)),
                last_access: at(10 - n as u32),
                pinned: false,
                state: CacheState::Verified,
            },
        )
        .unwrap();
    }
    let order: Vec<_> = cache_list(&conn, seed.vault_id)
        .unwrap()
        .into_iter()
        .map(|e| e.blob_id)
        .collect();
    assert_eq!(
        order,
        vec![files[2].blob_id, files[1].blob_id, files[0].blob_id]
    );
    cache_touch(
        &mut conn,
        seed.vault_id,
        &[(files[2].blob_id, at(30)), (files[0].blob_id, at(1))],
    )
    .unwrap();
    let first = cache_get(&conn, seed.vault_id, files[0].blob_id)
        .unwrap()
        .unwrap();
    assert_eq!(first.last_access, at(10), "older touch ignored");
    let order: Vec<_> = cache_list(&conn, seed.vault_id)
        .unwrap()
        .into_iter()
        .map(|e| e.blob_id)
        .collect();
    assert_eq!(order[2], files[2].blob_id);
    cache_remove(&conn, seed.vault_id, files[1].blob_id).unwrap();
    assert!(
        cache_get(&conn, seed.vault_id, files[1].blob_id)
            .unwrap()
            .is_none()
    );
    let mut bad = first;
    for path in ["../escape", "blobs\\x", "", "C:blob", "a//b"] {
        bad.path = path.into();
        assert!(matches!(
            cache_put(&conn, seed.vault_id, &bad),
            Err(CatalogError::InvalidOptions)
        ));
    }
}
