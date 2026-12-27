use super::*;
use crate::{
    VaultSeed, connection, content, migrations,
    tests::{metadata, seed},
    transactions,
};
use std::time::Duration;

fn catalog() -> (Connection, VaultSeed, tempfile::TempDir) {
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
    Timestamp::parse(&format!("2026-12-27T10:00:{second:02}Z")).unwrap()
}

/// A file of 5 bytes, whole in document `messages[0]` or in several parts.
fn add(conn: &mut Connection, seed: &VaultSeed, name: &str, messages: &[i64]) {
    let mut file = metadata(seed, name);
    file.sha256 = Hash256::from_bytes([messages[0] as u8; 32]);
    transactions::file(conn, &file).unwrap();
    for (index, message) in messages.iter().enumerate() {
        if messages.len() == 1 {
            conn.execute("INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,'available')",
                params![seed.vault_id.as_bytes(), file.blob_id.as_bytes(), seed.chat_id, message]).unwrap();
        } else {
            conn.execute("INSERT INTO blob_parts(vault_id,blob_id,part_index,size,sha256,chat_id,message_id,availability) VALUES(?1,?2,?3,2,?4,?5,?6,'available')",
                params![seed.vault_id.as_bytes(), file.blob_id.as_bytes(), index as i64 + 1, [9_u8; 32], seed.chat_id, message]).unwrap();
        }
    }
}

fn place(seed: &VaultSeed, message: i64) -> RemoteLocator {
    RemoteLocator {
        chat_id: ChatId::new(seed.chat_id).unwrap(),
        message_id: MessageId::new(message).unwrap(),
    }
}

fn messages(found: &[StoredDocument]) -> Vec<i64> {
    found.iter().map(|d| d.locator.message_id.get()).collect()
}

#[test]
fn a_presence_check_tells_missing_unchecked_and_later_files_apart() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    for (name, ids) in [
        ("a.txt", &[10][..]),
        ("b.txt", &[11]),
        ("c.txt", &[12]),
        ("film.mkv", &[13, 14]),
    ] {
        add(&mut conn, &seed, name, ids);
    }
    let before = status(&mut conn, vault).unwrap();
    assert_eq!((before.files, before.bytes), (4, 19));
    assert!(before.presence.is_none() && before.content.is_none());
    assert_eq!(before.presence_unchecked, 0, "nothing was asked yet");

    begin_run(&mut conn, vault, CheckKind::Presence, &at(1)).unwrap();
    mark_seen(
        &mut conn,
        vault,
        &[10, 13].map(|id| place(&seed, id)),
        &at(2),
    )
    .unwrap();
    // One part gone: the whole film is.
    content::mark_remote(
        &conn,
        vault,
        place(&seed, 14),
        RemoteAvailability::Missing,
        &at(2),
    )
    .unwrap();
    content::mark_remote(
        &conn,
        vault,
        place(&seed, 11),
        RemoteAvailability::Missing,
        &at(2),
    )
    .unwrap();
    finish_run(
        &mut conn,
        vault,
        CheckKind::Presence,
        at(1).as_str(),
        14,
        &at(3),
        "{}",
    )
    .unwrap();
    // Added after the check: neither seen nor left out by it.
    add(&mut conn, &seed, "later.txt", &[20]);

    let after = status(&mut conn, vault).unwrap();
    assert_eq!(after.missing.names, ["b.txt", "film.mkv"]);
    assert_eq!(after.presence_unchecked, 1, "c.txt");
    let run = after.presence.unwrap();
    assert_eq!((run.files, run.finished_unix), (1, Some(1_798_365_603)));
}

#[test]
fn a_content_check_goes_on_from_where_it_stopped() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    add(&mut conn, &seed, "a.txt", &[10]);
    add(&mut conn, &seed, "b.txt", &[11]);
    add(&mut conn, &seed, "film.mkv", &[12, 13]);
    begin_run(&mut conn, vault, CheckKind::Content, &at(1)).unwrap();
    let left = |conn: &Connection, since: u32| {
        messages(
            &documents(
                conn,
                vault,
                0,
                i64::MAX,
                Some(at(since).as_str()),
                false,
                100,
            )
            .unwrap(),
        )
    };
    assert_eq!(left(&conn, 1), [10, 11, 12, 13]);
    record_content(&conn, vault, place(&seed, 10), false, &at(2)).unwrap();
    record_content(&conn, vault, place(&seed, 11), true, &at(2)).unwrap();
    record_content(&conn, vault, place(&seed, 12), false, &at(2)).unwrap();
    assert_eq!(left(&conn, 1), [13]);
    let stopped = status(&mut conn, vault).unwrap();
    assert_eq!(stopped.damaged.names, ["b.txt"]);
    assert_eq!((stopped.verified, stopped.content_unchecked), (1, 1));
    assert_eq!(stopped.content_unchecked_bytes, 2, "the other part");

    record_content(&conn, vault, place(&seed, 13), false, &at(3)).unwrap();
    assert_eq!(status(&mut conn, vault).unwrap().verified, 2);

    // A new whole check reads everything again; what is known damaged stays
    // so until it is read again.
    begin_run(&mut conn, vault, CheckKind::Content, &at(5)).unwrap();
    assert_eq!(left(&conn, 5), [10, 11, 12, 13]);
    let again = status(&mut conn, vault).unwrap();
    assert_eq!((again.verified, again.content_unchecked), (0, 2));
    assert_eq!(again.damaged.count, 1);

    // Missing files are not downloaded and are not "to check".
    content::mark_remote(
        &conn,
        vault,
        place(&seed, 10),
        RemoteAvailability::Missing,
        &at(6),
    )
    .unwrap();
    assert_eq!(left(&conn, 5), [11, 12, 13]);
    assert_eq!(status(&mut conn, vault).unwrap().content_unchecked, 1);
}

#[test]
fn an_empty_file_needs_no_document() {
    let (mut conn, seed, _dir) = catalog();
    let mut file = metadata(&seed, "empty.txt");
    file.size = 0;
    transactions::file(&mut conn, &file).unwrap();
    begin_run(&mut conn, seed.vault_id, CheckKind::Presence, &at(1)).unwrap();
    finish_run(
        &mut conn,
        seed.vault_id,
        CheckKind::Presence,
        at(1).as_str(),
        0,
        &at(1),
        "{}",
    )
    .unwrap();
    let found = status(&mut conn, seed.vault_id).unwrap();
    assert_eq!((found.missing.count, found.content_unchecked), (0, 0));
    assert_eq!(found.presence.unwrap().files, 1);
}

#[test]
fn a_second_good_copy_keeps_the_file_whole() {
    let (mut conn, seed, _dir) = catalog();
    add(&mut conn, &seed, "a.txt", &[10]);
    conn.execute("INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) SELECT vault_id,blob_id,chat_id,30,'available' FROM remote_objects", []).unwrap();
    begin_run(&mut conn, seed.vault_id, CheckKind::Content, &at(1)).unwrap();
    record_content(&conn, seed.vault_id, place(&seed, 10), true, &at(2)).unwrap();
    assert_eq!(
        status(&mut conn, seed.vault_id).unwrap().damaged.count,
        1,
        "until the other copy is read"
    );
    record_content(&conn, seed.vault_id, place(&seed, 30), false, &at(2)).unwrap();
    let found = status(&mut conn, seed.vault_id).unwrap();
    assert_eq!((found.damaged.count, found.verified), (0, 1));
}

#[test]
fn a_copy_that_cannot_be_read_is_not_a_missing_file() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    add(&mut conn, &seed, "a.txt", &[10]);
    content::mark_remote(
        &conn,
        vault,
        place(&seed, 10),
        RemoteAvailability::Inaccessible,
        &at(1),
    )
    .unwrap();
    let found = status(&mut conn, vault).unwrap();
    assert_eq!((found.missing.count, found.content_unchecked), (0, 1));
    let left = documents(&conn, vault, 0, 10, Some(at(1).as_str()), false, 9).unwrap();
    assert_eq!(messages(&left), [10], "it is still to be compared");
}

#[test]
fn a_new_run_counts_nothing_of_the_same_second_or_of_a_later_clock() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    add(&mut conn, &seed, "a.txt", &[10]);
    add(&mut conn, &seed, "b.txt", &[11]);
    begin_run(&mut conn, vault, CheckKind::Content, &at(5)).unwrap();
    record_content(&conn, vault, place(&seed, 10), false, &at(5)).unwrap();
    record_content(&conn, vault, place(&seed, 11), false, &at(9)).unwrap();
    assert_eq!(status(&mut conn, vault).unwrap().verified, 2);
    begin_run(&mut conn, vault, CheckKind::Content, &at(5)).unwrap();
    assert_eq!(status(&mut conn, vault).unwrap().verified, 0);
    // The clock goes back while it runs: what it compares still counts.
    record_content(&conn, vault, place(&seed, 10), false, &at(1)).unwrap();
    assert_eq!(status(&mut conn, vault).unwrap().verified, 1);
}

#[test]
fn documents_come_from_either_end_within_the_run() {
    let (mut conn, seed, _dir) = catalog();
    add(&mut conn, &seed, "film.mkv", &[10, 13]);
    add(&mut conn, &seed, "a.txt", &[11]);
    add(&mut conn, &seed, "b.txt", &[12]);
    add(&mut conn, &seed, "later.txt", &[20]);
    let vault = seed.vault_id;
    assert_eq!(newest(&conn, vault).unwrap(), 20);
    let page = |after, through, newest_first, limit| {
        messages(&documents(&conn, vault, after, through, None, newest_first, limit).unwrap())
    };
    assert_eq!(page(0, 13, false, 9), [10, 11, 12, 13]);
    assert_eq!(page(0, 13, true, 2), [13, 12]);
    assert_eq!(page(0, 11, true, 2), [11, 10]);
}

/// Both once took time with the square of the files: 20 s for these.
#[test]
fn ten_thousand_files_are_read_in_a_moment() {
    let (mut conn, seed, _dir) = catalog();
    let file = metadata(&seed, "many.txt");
    transactions::file(&mut conn, &file).unwrap();
    conn.execute_batch("BEGIN").unwrap();
    let (vault, chat) = (seed.vault_id.as_bytes(), seed.chat_id);
    for index in 1..=10_000_i64 {
        let mut id = [7_u8; 16];
        id[..8].copy_from_slice(&index.to_be_bytes());
        let mut hash = [0_u8; 32];
        hash[..8].copy_from_slice(&index.to_be_bytes());
        conn.execute(
            "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,5)",
            params![vault, id, hash],
        )
        .unwrap();
        conn.execute("INSERT INTO versions(vault_id,version_id,node_id,blob_id,created_at) VALUES(?1,?2,?3,?2,?4)",
            params![vault, id, file.node_id.as_bytes(), at(1).as_str()]).unwrap();
        conn.execute("INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,'available')",
            params![vault, id, chat, index]).unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();
    let started = std::time::Instant::now();
    let found = status(&mut conn, seed.vault_id).unwrap();
    assert_eq!(found.bytes, 50_000);
    finish_run(
        &mut conn,
        seed.vault_id,
        CheckKind::Presence,
        at(1).as_str(),
        10_000,
        &at(2),
        "{}",
    )
    .unwrap();
    for after in 0..100 {
        documents(
            &conn,
            seed.vault_id,
            after * 100,
            10_000,
            Some("2026"),
            false,
            200,
        )
        .unwrap();
    }
    let took = started.elapsed();
    assert!(took < Duration::from_secs(8), "{took:?}");
    println!("checks over 10000 files: {took:?}");
}

#[test]
fn a_presence_run_begun_again_leaves_the_counts_of_the_one_before() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    add(&mut conn, &seed, "a.txt", &[10]);
    add(&mut conn, &seed, "b.txt", &[11]);
    begin_run(&mut conn, vault, CheckKind::Presence, &at(1)).unwrap();
    mark_seen(&mut conn, vault, &[place(&seed, 10)], &at(1)).unwrap();
    finish_run(
        &mut conn,
        vault,
        CheckKind::Presence,
        at(1).as_str(),
        11,
        &at(1),
        "{}",
    )
    .unwrap();
    let before = status(&mut conn, vault).unwrap();
    assert_eq!(
        (
            before.presence.as_ref().unwrap().files,
            before.presence_unchecked
        ),
        (1, 1)
    );
    // Begun in the same second, one file looked at, then stopped.
    begin_run(&mut conn, vault, CheckKind::Presence, &at(1)).unwrap();
    mark_seen(&mut conn, vault, &[place(&seed, 11)], &at(1)).unwrap();
    assert_eq!(status(&mut conn, vault).unwrap(), before);
}
