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

fn seen(seed: &crate::VaultSeed, id: i64, marker: MarkerType) -> Observation {
    Observation {
        locator: RemoteLocator {
            chat_id: ChatId::new(seed.chat_id).unwrap(),
            message_id: MessageId::new(id).unwrap(),
        },
        marker,
        operation_id: None,
        validation: Validation::Unvalidated,
    }
}

#[test]
fn pages_and_cursor_advance_together_and_only_backwards() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    let started = begin(&mut conn, vault, MessageId::new(10)).unwrap();
    assert_eq!((started.cursor, started.complete), (0, false));
    let page = |ids: &[i64]| -> Vec<Observation> {
        ids.iter()
            .map(|id| seen(&seed, *id, MarkerType::External))
            .collect()
    };
    let state = record_page(
        &mut conn,
        vault,
        started.generation,
        &page(&[10, 9]),
        MessageId::new(9),
        false,
    )
    .unwrap();
    assert_eq!(state.cursor, 9);
    // A cursor that does not move backwards is refused and records nothing.
    assert!(matches!(
        record_page(
            &mut conn,
            vault,
            started.generation,
            &page(&[8]),
            MessageId::new(9),
            false
        ),
        Err(CatalogError::InvalidCursor)
    ));
    assert_eq!(
        list(&conn, vault, MarkerType::External, None, 0, 100)
            .unwrap()
            .len(),
        2
    );
    // Messages newer than the upper bound belong to the next catch-up.
    assert!(
        record_page(
            &mut conn,
            vault,
            started.generation,
            &page(&[11]),
            MessageId::new(8),
            false
        )
        .is_err()
    );
    // Overlapping pages do not duplicate observations.
    record_page(
        &mut conn,
        vault,
        started.generation,
        &page(&[9, 8, 7]),
        MessageId::new(7),
        false,
    )
    .unwrap();
    let all = list(&conn, vault, MarkerType::External, None, 0, 100).unwrap();
    assert_eq!(
        all.iter()
            .map(|o| o.locator.message_id.get())
            .collect::<Vec<_>>(),
        vec![7, 8, 9, 10]
    );
    let done = record_page(&mut conn, vault, started.generation, &[], None, true).unwrap();
    assert!(done.complete);
    assert!(matches!(
        record_page(&mut conn, vault, started.generation, &[], None, false),
        Err(CatalogError::StaleCursor)
    ));
    let next = begin(&mut conn, vault, MessageId::new(12)).unwrap();
    assert_eq!((next.generation, next.cursor, next.complete), (2, 0, false));
    assert!(
        begin(&mut conn, vault, None).unwrap().complete,
        "empty channel"
    );
}

#[test]
fn observations_filter_by_marker_and_validation_oldest_first() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    let started = begin(&mut conn, vault, MessageId::new(5)).unwrap();
    let observations = vec![
        seen(&seed, 5, MarkerType::Event),
        seen(&seed, 4, MarkerType::External),
        seen(&seed, 3, MarkerType::Event),
        seen(&seed, 2, MarkerType::Invalid),
    ];
    record_page(
        &mut conn,
        vault,
        started.generation,
        &observations,
        MessageId::new(2),
        false,
    )
    .unwrap();
    let events = list(
        &conn,
        vault,
        MarkerType::Event,
        Some(Validation::Unvalidated),
        0,
        10,
    )
    .unwrap();
    assert_eq!(
        events
            .iter()
            .map(|o| o.locator.message_id.get())
            .collect::<Vec<_>>(),
        vec![3, 5]
    );
    set_validation(&conn, vault, events[0].locator, Validation::Valid).unwrap();
    let pending = list(
        &conn,
        vault,
        MarkerType::Event,
        Some(Validation::Unvalidated),
        0,
        10,
    )
    .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        list(&conn, vault, MarkerType::Event, None, 3, 10)
            .unwrap()
            .len(),
        1
    );
}

/// PERF-02: only a message the registry holds with the same operation is
/// settled without reading it; anything else stays to be read.
#[test]
fn registered_events_are_settled_only_with_the_same_message_and_operation() {
    let (mut conn, seed, _dir) = catalog();
    let vault = seed.vault_id;
    let [seven, eight, other, nine] = [(); 4].map(|()| OperationId::new_random());
    let event = |id: i64, operation: OperationId| Observation {
        operation_id: Some(operation),
        ..seen(&seed, id, MarkerType::Event)
    };
    let started = begin(&mut conn, vault, MessageId::new(9)).unwrap();
    record_page(
        &mut conn,
        vault,
        started.generation,
        &[
            event(9, nine),
            event(8, other),
            event(7, seven),
            seen(&seed, 6, MarkerType::External),
        ],
        MessageId::new(6),
        true,
    )
    .unwrap();
    // The registry knows message 7 with its operation and message 8 with
    // another one; message 9 is not registered.
    for (seq, message, operation) in [(1_i64, 7_i64, seven), (2, 8, eight)] {
        conn.execute(
            "INSERT INTO applied_events(vault_id,seq,event_id,operation_id,event_hash,prev_hash,message_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                vault.as_bytes(),
                seq,
                gramvault_domain::EventId::new_random().as_uuid().as_bytes(),
                operation.as_uuid().as_bytes(),
                [seq as u8; 32],
                [0_u8; 32],
                message
            ],
        )
        .unwrap();
    }
    assert_eq!(settle_registered_events(&conn, vault).unwrap(), 1);
    let pending = list(
        &conn,
        vault,
        MarkerType::Event,
        Some(Validation::Unvalidated),
        0,
        10,
    )
    .unwrap();
    assert_eq!(
        pending
            .iter()
            .map(|o| o.locator.message_id.get())
            .collect::<Vec<_>>(),
        vec![8, 9]
    );
    assert_eq!(settle_registered_events(&conn, vault).unwrap(), 0);
}
