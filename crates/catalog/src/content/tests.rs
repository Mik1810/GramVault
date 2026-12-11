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
