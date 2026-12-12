use super::*;
use crate::{
    connection, migrations,
    outbox::{
        self, DataPlan, Intention, OperationChange, OperationState, OperationUpdate, OutboxState,
    },
    transactions::{self, VaultSeed},
};
use gramvault_domain::commands::Action;
use gramvault_protocol::{
    crypto::ArchiveKey,
    scalars::{Timestamp, WireInt},
    wire::{
        BlobPart, BlobRef, DirCreate, Event, FileCreate, Mutation, NewBlob, NewPartsBlob, Stored,
    },
};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Fixture {
    conn: Connection,
    path: PathBuf,
    seed: VaultSeed,
    _dir: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self::at(migrations::SCHEMA_VERSION)
    }
    fn at(version: u32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite3");
        let mut conn = connection::open(&path, Duration::from_secs(1)).unwrap();
        migrations::migrate_to(
            &mut conn,
            dir.path(),
            Duration::from_secs(5),
            0,
            version,
            None,
        )
        .unwrap();
        let seed = crate::tests::seed();
        transactions::create_vault(&mut conn, &seed).unwrap();
        Self {
            conn,
            path,
            seed,
            _dir: dir,
        }
    }
    /// An encrypted archive (#90) whose key is `key`.
    fn encrypted(key: &ArchiveKey) -> Self {
        let mut f = Self::empty();
        f.seed.recipient_sha256 = Some(key.recipient_sha256().into());
        transactions::create_vault(&mut f.conn, &f.seed).unwrap();
        f
    }
    /// A migrated catalog with no vault yet, for a restore; its seed is a
    /// fresh protocol 1 one.
    fn empty() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite3");
        let mut conn = connection::open(&path, Duration::from_secs(1)).unwrap();
        migrations::migrate(&mut conn, dir.path(), Duration::from_secs(5), 0).unwrap();
        Self {
            conn,
            path,
            seed: crate::tests::seed(),
            _dir: dir,
        }
    }
    fn reopen(&mut self) {
        // Drop the old connection before exercising a new SQLite reader/writer.
        let old = std::mem::replace(&mut self.conn, Connection::open_in_memory().unwrap());
        drop(old);
        self.conn = connection::open(&self.path, Duration::from_secs(1)).unwrap();
    }
    fn envelope(
        &self,
        seq: u64,
        previous: gramvault_protocol::Hash256,
        mutation: Mutation,
    ) -> Event {
        Event {
            vault_id: self.seed.vault_id.into(),
            writer_id: self.seed.writer_id.into(),
            seq: WireInt::new(seq).unwrap(),
            event_id: EventId::new_random().into(),
            operation_id: OperationId::new_random().into(),
            prev_event_hash: previous,
            created_at: time(),
            mutation,
        }
    }
    fn directory(&self, seq: u64, previous: gramvault_protocol::Hash256) -> Event {
        self.envelope(
            seq,
            previous,
            Mutation::DirCreate(DirCreate {
                node_id: NodeId::new_random().into(),
                parent_id: self.seed.root_id.into(),
                name: LogicalName::new(format!("dir-{seq}")).unwrap().into(),
            }),
        )
    }
    fn apply(&mut self, event: &Event, message: i64) -> ApplyOutcome {
        let receipt = self.receipt(event.encode().unwrap().bytes, message);
        apply(
            &mut self.conn,
            &Keys::default(),
            self.seed.vault_id,
            receipt,
        )
        .unwrap()
    }
    fn receipt(&self, bytes: Vec<u8>, message: i64) -> ConfirmedEvent {
        ConfirmedEvent {
            remote: RemoteLocator {
                chat_id: ChatId::new(self.seed.chat_id).unwrap(),
                message_id: MessageId::new(message).unwrap(),
            },
            bytes,
        }
    }
    fn record(&self) -> VaultRecord {
        queries::vault(&self.conn, self.seed.vault_id).unwrap()
    }
    fn node(&self, id: NodeId) -> Option<Node> {
        queries::get_node(&self.conn, self.seed.vault_id, id).unwrap()
    }
    fn count(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}
fn time() -> Timestamp {
    Timestamp::parse("2026-11-07T10:00:00Z").unwrap()
}

#[test]
fn purge_removes_the_node_and_queues_only_content_no_one_else_uses() {
    let mut f = Fixture::new();
    let root = f.seed.root_id;
    let name = |s| LogicalName::new(s).unwrap();
    let rev = |n| Revision::new(n).unwrap();
    let blob = |id: BlobId, message: i64, bytes: &[u8]| {
        Some(BlobRef::New(NewBlob {
            blob_id: id.into(),
            size: WireInt::new(bytes.len() as u64).unwrap(),
            sha256: gramvault_protocol::sha256(bytes),
            stored: None,
            remote: RemoteLocator {
                chat_id: ChatId::new(f.seed.chat_id).unwrap(),
                message_id: MessageId::new(message).unwrap(),
            },
        }))
    };
    let (shared, own) = (BlobId::new_random(), BlobId::new_random());
    let (a, b, c) = (
        NodeId::new_random(),
        NodeId::new_random(),
        NodeId::new_random(),
    );
    let file = |node, label, blob_id| Action::CreateFile {
        node_id: node,
        parent_id: root,
        name: name(label),
        version_id: VersionId::new_random(),
        blob_id,
    };
    let actions = [
        (file(a, "a", shared), blob(shared, 10, b"shared")),
        (file(b, "b", own), blob(own, 11, b"own")),
        (
            file(c, "c", shared),
            Some(BlobRef::Existing {
                blob_id: shared.into(),
            }),
        ),
        (
            Action::Trash {
                node_id: a,
                expected_revision: rev(1),
            },
            None,
        ),
        (
            Action::Trash {
                node_id: b,
                expected_revision: rev(1),
            },
            None,
        ),
        (
            Action::Purge {
                node_id: a,
                expected_revision: rev(2),
                delete_remote: true,
            },
            None,
        ),
        (
            Action::Purge {
                node_id: b,
                expected_revision: rev(2),
                delete_remote: true,
            },
            None,
        ),
    ];
    let mut previous = f.seed.genesis_hash.into();
    for (n, (action, data)) in actions.into_iter().enumerate() {
        let seq = n as u64 + 1;
        let event = f.envelope(
            seq,
            previous,
            reducer::mutation_from_action(&action, data, &time()).unwrap(),
        );
        assert_eq!(
            f.apply(&event, 100 + seq as i64),
            ApplyOutcome::Applied { seq }
        );
        previous = event.encode().unwrap().event_hash;
        if seq == 6 {
            // `c` still uses the content of `a`: nothing leaves the channel.
            assert!(f.node(a).is_none());
            assert_eq!(f.count("SELECT count(*) FROM remote_deletions"), 0);
            assert_eq!(f.count("SELECT count(*) FROM blobs"), 2);
        }
    }
    assert!(f.node(b).is_none());
    assert!(f.node(c).is_some());
    assert_eq!(f.count("SELECT count(*) FROM blobs"), 1);
    assert_eq!(f.count("SELECT count(*) FROM versions"), 1);
    assert_eq!(f.count("SELECT count(*) FROM remote_objects"), 1);
    let queued = outbox::pending_deletions(&f.conn, f.seed.vault_id, 10).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!((queued[0].message_id, queued[0].size), (11, 3));
    assert_eq!(queued[0].blob_id, own);
    assert!(queued[0].delete_remote);
    outbox::close_deletion(&f.conn, f.seed.vault_id, 11, true).unwrap();
    assert!(
        outbox::pending_deletions(&f.conn, f.seed.vault_id, 10)
            .unwrap()
            .is_empty()
    );
    // A purge of an active node, or of a folder that still has children,
    // is refused by the domain rules before anything changes.
    let ctx = f.record().context();
    let view = queries::SqlTreeView::new(&f.conn, f.seed.vault_id);
    let refused = gramvault_domain::commands::validate(
        &gramvault_domain::commands::Command {
            operation_id: OperationId::new_random(),
            vault_id: f.seed.vault_id,
            action: Action::Purge {
                node_id: c,
                expected_revision: rev(1),
                delete_remote: false,
            },
        },
        &view,
        &ctx,
    );
    assert!(refused.is_err());
    // Purged without deleting from the channel: the content leaves the
    // archive, its row only asks to drop the local copy.
    let kept = [
        (
            Action::Trash {
                node_id: c,
                expected_revision: rev(1),
            },
            None,
        ),
        (
            Action::Purge {
                node_id: c,
                expected_revision: rev(2),
                delete_remote: false,
            },
            None,
        ),
    ];
    for (n, (action, data)) in kept.into_iter().enumerate() {
        let seq = n as u64 + 8;
        let event = f.envelope(
            seq,
            previous,
            reducer::mutation_from_action(&action, data, &time()).unwrap(),
        );
        assert_eq!(
            f.apply(&event, 100 + seq as i64),
            ApplyOutcome::Applied { seq }
        );
        previous = event.encode().unwrap().event_hash;
    }
    assert!(f.node(c).is_none());
    assert_eq!(f.count("SELECT count(*) FROM blobs"), 0);
    let queued = outbox::pending_deletions(&f.conn, f.seed.vault_id, 10).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!((queued[0].message_id, queued[0].blob_id), (10, shared));
    assert!(!queued[0].delete_remote);
}

#[test]
fn a_file_in_parts_is_applied_checkpointed_and_purged_part_by_part() {
    use crate::queries::RemoteAvailability;
    use gramvault_protocol::wire::{BlobPart, NewPartsBlob};
    let mut f = Fixture::new();
    let root = f.seed.root_id;
    let rev = |n| Revision::new(n).unwrap();
    let chat = ChatId::new(f.seed.chat_id).unwrap();
    let locator = move |message| RemoteLocator {
        chat_id: chat,
        message_id: MessageId::new(message).unwrap(),
    };
    let chunks: [&[u8]; 3] = [b"first", b"second", b"3"];
    let whole: Vec<u8> = chunks.concat();
    let parts_of = |first: i64| {
        chunks
            .iter()
            .enumerate()
            .map(|(n, bytes)| BlobPart {
                size: WireInt::new(bytes.len() as u64).unwrap(),
                sha256: gramvault_protocol::sha256(bytes),
                stored: None,
                remote: locator(first + n as i64),
            })
            .collect::<Vec<_>>()
    };
    let (blob, node) = (BlobId::new_random(), NodeId::new_random());
    let create = |blob_id: BlobId, first: i64| {
        (
            Action::CreateFile {
                node_id: node,
                parent_id: root,
                name: LogicalName::new("large.bin").unwrap(),
                version_id: VersionId::new_random(),
                blob_id,
            },
            BlobRef::NewParts(NewPartsBlob {
                blob_id: blob_id.into(),
                size: WireInt::new(whole.len() as u64).unwrap(),
                sha256: gramvault_protocol::sha256(&whole),
                parts: parts_of(first),
            }),
        )
    };
    let (action, data) = create(blob, 20);
    let one = f.envelope(
        1,
        f.seed.genesis_hash.into(),
        reducer::mutation_from_action(&action, Some(data), &time()).unwrap(),
    );
    assert_eq!(f.apply(&one, 101), ApplyOutcome::Applied { seq: 1 });
    assert_eq!(f.count("SELECT count(*) FROM remote_objects"), 0);
    assert_eq!(
        rows(
            &f.conn,
            "SELECT part_index,size,message_id,availability FROM blob_parts ORDER BY part_index"
        ),
        vec![
            (1, 5, 20, "unknown".to_owned()),
            (2, 6, 21, "unknown".to_owned()),
            (3, 1, 22, "unknown".to_owned()),
        ]
    );
    let previous = one.encode().unwrap().event_hash;

    // The channel check reads each part by its own size (P2), and the
    // report counts parts among the documents to check.
    let vault = f.seed.vault_id;
    let to_check: Vec<_> =
        crate::content::copies_to_check(&f.conn, vault, RemoteAvailability::Unknown, 0, 100)
            .unwrap()
            .into_iter()
            .map(|c| (c.locator.message_id.get(), c.size, c.blob_id))
            .collect();
    assert_eq!(to_check, vec![(20, 5, blob), (21, 6, blob), (22, 1, blob)]);
    assert_eq!(
        crate::content::recovery_counts(&f.conn, vault)
            .unwrap()
            .copies_unknown,
        3
    );
    // A part sent twice (same operation, another message) is not an orphan,
    // even on a PC that never saw the upload; unknown data still is.
    let observe = |message: i64, operation: [u8; 16]| {
        f.conn
            .execute(
                "INSERT INTO observations(vault_id,chat_id,message_id,marker_type,marker_operation_id,validation_state) VALUES(?1,?2,?3,'data',?4,'unvalidated')",
                params![vault.as_bytes(), f.seed.chat_id, message, operation],
            )
            .unwrap();
    };
    let upload = [0x42; 16];
    for message in [20, 21, 22, 23] {
        observe(message, upload);
    }
    observe(24, [0x43; 16]);
    assert_eq!(
        crate::content::recovery_counts(&f.conn, vault)
            .unwrap()
            .orphan_data,
        1
    );

    // A part that is already a document of the vault cannot be reused,
    // nor can the event message itself be one of the parts.
    for (first, message) in [(22, 102), (101, 102), (30, 31)] {
        let (action, data) = create(BlobId::new_random(), first);
        let mut taken = f.envelope(
            2,
            previous,
            reducer::mutation_from_action(&action, Some(data), &time()).unwrap(),
        );
        if let Mutation::FileCreate(v) = &mut taken.mutation {
            v.node_id = NodeId::new_random().into();
            v.name = LogicalName::new(format!("other-{first}")).unwrap().into();
        }
        assert!(
            matches!(f.apply(&taken, message), ApplyOutcome::Blocked { .. }),
            "parts from {first}, event {message}"
        );
        unblock(&f);
    }

    // The checkpoint carries the parts and a restore rebuilds them.
    let dir = tempfile::tempdir().unwrap();
    let records = dir.path().join("records.jsonl");
    let snapshot =
        crate::checkpoint::snapshot_records(&mut f.conn, f.seed.vault_id, &records).unwrap();
    assert_eq!(snapshot.counts.blob_parts.get(), 3);
    assert_eq!(snapshot.counts.remote_objects.get(), 0);
    let target_path = dir.path().join("target.sqlite3");
    let mut target = connection::open(&target_path, Duration::from_secs(1)).unwrap();
    migrations::migrate_to(
        &mut target,
        dir.path(),
        Duration::from_secs(5),
        0,
        migrations::SCHEMA_VERSION,
        None,
    )
    .unwrap();
    crate::checkpoint::restore_records(&mut target, &f.seed, 1, snapshot.head_hash, &records)
        .unwrap();
    let sql = "SELECT blob_id,part_index,size,sha256,chat_id,message_id,availability FROM blob_parts ORDER BY blob_id,part_index";
    assert_eq!(rows_raw(&f.conn, sql), rows_raw(&target, sql));

    // Availability (P2): the worst part counts in navigation, and only parts
    // that are all available let an upload of the same content reuse it.
    let shown = |f: &mut Fixture| {
        let vault = f.seed.vault_id;
        let page = crate::queries::children::list(
            &mut f.conn,
            &mut crate::queries::NavigationState::new(),
            crate::queries::children::ChildrenQuery::new(vault, root),
            None,
        )
        .unwrap();
        page.items[0].availability.unwrap()
    };
    let mark = |f: &Fixture, message: i64, state| {
        crate::content::mark_remote(&f.conn, f.seed.vault_id, locator(message), state, &time())
            .unwrap()
    };
    assert_eq!(shown(&mut f), RemoteAvailability::Unknown);
    for message in [20, 21] {
        mark(&f, message, RemoteAvailability::Available);
    }
    assert_eq!(shown(&mut f), RemoteAvailability::Unknown);
    assert!(!outbox::dedup_available(&f.conn, f.seed.vault_id, blob).unwrap());
    mark(&f, 22, RemoteAvailability::Available);
    assert_eq!(shown(&mut f), RemoteAvailability::Available);
    assert!(outbox::dedup_available(&f.conn, f.seed.vault_id, blob).unwrap());
    mark(&f, 21, RemoteAvailability::Missing);
    assert_eq!(shown(&mut f), RemoteAvailability::Missing);
    assert!(!outbox::dedup_available(&f.conn, f.seed.vault_id, blob).unwrap());

    // Purged with deletion: every part is queued with its own size.
    let mut previous = previous;
    for (seq, action) in [
        (
            2,
            Action::Trash {
                node_id: node,
                expected_revision: rev(1),
            },
        ),
        (
            3,
            Action::Purge {
                node_id: node,
                expected_revision: rev(2),
                delete_remote: true,
            },
        ),
    ] {
        let event = f.envelope(
            seq,
            previous,
            reducer::mutation_from_action(&action, None, &time()).unwrap(),
        );
        assert_eq!(
            f.apply(&event, 100 + seq as i64),
            ApplyOutcome::Applied { seq }
        );
        previous = event.encode().unwrap().event_hash;
    }
    assert_eq!(f.count("SELECT count(*) FROM blob_parts"), 0);
    assert_eq!(f.count("SELECT count(*) FROM blobs"), 0);
    let mut queued: Vec<_> = outbox::pending_deletions(&f.conn, f.seed.vault_id, 10)
        .unwrap()
        .into_iter()
        .map(|d| (d.message_id, d.size, d.blob_id, d.delete_remote))
        .collect();
    queued.sort();
    assert_eq!(
        queued,
        vec![
            (20, 5, blob, true),
            (21, 6, blob, true),
            (22, 1, blob, true)
        ]
    );
    queries::integrity(&f.conn).unwrap();
}

/// A blocked apply leaves the vault read-only; the next case starts from
/// the same state with the block cleared.
fn unblock(f: &Fixture) {
    f.conn
        .execute(
            "UPDATE vaults SET read_only_reason=NULL WHERE vault_id=?1",
            [f.seed.vault_id.as_bytes()],
        )
        .unwrap();
}

fn rows(conn: &Connection, sql: &str) -> Vec<(i64, i64, i64, String)> {
    conn.prepare(sql)
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn rows_raw(conn: &Connection, sql: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |r| (0..columns).map(|c| r.get(c)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn v1_events_with_equal_search_keys_replay_with_distinct_logical_names() {
    let mut previous = Fixture::at(16);
    // Applying reads the fork tables of schema 19 (STORAGE-03); the rest of
    // the old schema is what this test compares.
    let fork_tables = include_str!("../../migrations/0019_fork_rule.sql")
        .split("-- Archives blocked")
        .next()
        .unwrap();
    previous.conn.execute_batch(fork_tables).unwrap();
    let mut current = Fixture::empty();
    current.seed = previous.seed.clone();
    transactions::create_vault(&mut current.conn, &current.seed).unwrap();
    let root = previous.seed.root_id;
    for (seq, name) in [(1, "Straße"), (2, "Strasse")] {
        let node = NodeId::new_random();
        let event = previous.envelope(
            seq,
            previous.record().head_hash.into(),
            Mutation::DirCreate(DirCreate {
                node_id: node.into(),
                parent_id: root.into(),
                name: LogicalName::new(name).unwrap().into(),
            }),
        );
        assert_eq!(
            previous.apply(&event, seq as i64),
            ApplyOutcome::Applied { seq }
        );
        assert_eq!(
            current.apply(&event, seq as i64),
            ApplyOutcome::Applied { seq }
        );
        assert_eq!(previous.node(node), current.node(node));
    }
    assert_eq!(previous.record().head_hash, current.record().head_hash);
    let query = queries::search::SearchQuery::new(current.seed.vault_id, "strasse").unwrap();
    let page = queries::search::find(
        &mut current.conn,
        &mut queries::NavigationState::new(),
        query,
        None,
    )
    .unwrap();
    assert_eq!(page.items.len(), 2);
}

#[test]
fn every_v1_mutation_replays_with_the_same_semantic_result() {
    let mut f = Fixture::new();
    let root = f.seed.root_id;
    let dir = NodeId::new_random();
    let file = NodeId::new_random();
    let v1 = VersionId::new_random();
    let v2 = VersionId::new_random();
    let blob = BlobId::new_random();
    let name = |s| LogicalName::new(s).unwrap();
    let rev = |n| Revision::new(n).unwrap();
    let new_blob = BlobRef::New(NewBlob {
        blob_id: blob.into(),
        size: WireInt::new(42).unwrap(),
        sha256: gramvault_protocol::sha256(b"fixture"),
        stored: None,
        remote: RemoteLocator {
            chat_id: ChatId::new(f.seed.chat_id).unwrap(),
            message_id: MessageId::new(10).unwrap(),
        },
    });
    let actions = [
        (
            Action::CreateDirectory {
                node_id: dir,
                parent_id: root,
                name: name("dir"),
            },
            None,
        ),
        (
            Action::CreateFile {
                node_id: file,
                parent_id: root,
                name: name("a"),
                version_id: v1,
                blob_id: blob,
            },
            Some(new_blob),
        ),
        (
            Action::AddFileVersion {
                node_id: file,
                expected_revision: rev(1),
                version_id: v2,
                blob_id: blob,
            },
            Some(BlobRef::Existing {
                blob_id: blob.into(),
            }),
        ),
        (
            Action::Rename {
                node_id: file,
                expected_revision: rev(2),
                name: name("b"),
            },
            None,
        ),
        (
            Action::Move {
                node_id: file,
                expected_revision: rev(3),
                parent_id: dir,
            },
            None,
        ),
        (
            Action::Trash {
                node_id: file,
                expected_revision: rev(4),
            },
            None,
        ),
        (
            Action::Restore {
                node_id: file,
                expected_revision: rev(5),
                parent_id: root,
                name: name("restored"),
            },
            None,
        ),
    ];
    let mut events = Vec::new();
    let mut previous = f.seed.genesis_hash.into();
    for (n, (action, data)) in actions.into_iter().enumerate() {
        let seq = n as u64 + 1;
        let event = f.envelope(
            seq,
            previous,
            reducer::mutation_from_action(&action, data, &time()).unwrap(),
        );
        assert_eq!(
            f.apply(&event, 100 + seq as i64),
            ApplyOutcome::Applied { seq }
        );
        if seq == 6 {
            assert!(f.node(file).unwrap().trashed);
        }
        previous = event.encode().unwrap().event_hash;
        events.push(event);
    }
    let node = f.node(file).unwrap();
    assert_eq!(node.revision, rev(6));
    assert_eq!(node.parent_id, Some(root));
    assert_eq!(node.name.as_ref().unwrap().as_str(), "restored");
    let current: Vec<u8> = f
        .conn
        .query_row(
            "SELECT current_version_id FROM nodes WHERE node_id=?1",
            [file.as_bytes()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(current, v2.as_bytes());
    assert_eq!(f.count("SELECT count(*) FROM blobs"), 1);
    assert_eq!(f.count("SELECT count(*) FROM versions"), 2);
    assert_eq!(
        f.count("SELECT count(*) FROM remote_objects WHERE availability='unknown'"),
        1
    );
    let generation = f.count("SELECT generation FROM catalog_generation");
    f.reopen();
    for event in &events {
        let seq = event.seq.get();
        assert_eq!(
            f.apply(event, 200 + seq as i64),
            ApplyOutcome::AlreadyApplied { seq }
        );
    }
    assert_eq!(f.count("SELECT count(*) FROM applied_events"), 7);
    assert_eq!(
        f.count("SELECT generation FROM catalog_generation"),
        generation
    );
    assert_eq!(f.node(file).unwrap(), node);
    assert_eq!(f.record().head_hash, previous.into());
    queries::integrity(&f.conn).unwrap();
}

#[test]
fn gap_candidates_are_durable_and_only_apply_when_the_prefix_arrives() {
    let mut f = Fixture::new();
    let one = f.directory(1, f.seed.genesis_hash.into());
    let two = f.directory(2, one.encode().unwrap().event_hash);
    assert_eq!(
        f.apply(&two, 102),
        ApplyOutcome::WaitingForGap {
            expected: 1,
            received: 2,
            buffered: true
        }
    );
    assert_eq!(
        f.apply(&two, 120),
        ApplyOutcome::WaitingForGap {
            expected: 1,
            received: 2,
            buffered: true
        }
    );
    assert_eq!(f.count("SELECT count(*) FROM replay_candidates"), 1);
    f.reopen();
    assert_eq!(f.record().read_only, Some(ReadOnlyReason::EventGap));
    assert_eq!(f.record().head_seq, 0);
    let vault = f.seed.vault_id;
    assert_eq!(resume(&mut f.conn, &Keys::default(), vault).unwrap(), None);
    assert_eq!(f.apply(&one, 101), ApplyOutcome::Applied { seq: 1 });
    assert_eq!(f.record().read_only, Some(ReadOnlyReason::EventGap));
    assert_eq!(
        resume(&mut f.conn, &Keys::default(), vault).unwrap(),
        Some(ApplyOutcome::Applied { seq: 2 })
    );
    assert_eq!(f.record().read_only, None);
    assert_eq!(f.count("SELECT count(*) FROM replay_candidates"), 0);
}

#[test]
fn candidate_budget_keeps_gap_blocked_until_an_unbuffered_high_event_arrives() {
    let mut f = Fixture::new();
    let mut previous = f.seed.genesis_hash.into();
    let mut events = Vec::new();
    for seq in 1..=MAX_CANDIDATES as u64 + 2 {
        let e = f.directory(seq, previous);
        previous = e.encode().unwrap().event_hash;
        events.push(e);
    }
    for e in events.iter().skip(1).take(MAX_CANDIDATES as usize) {
        let seq = e.seq.get();
        assert_eq!(
            f.apply(e, seq as i64 + 100),
            ApplyOutcome::WaitingForGap {
                expected: 1,
                received: seq,
                buffered: true
            }
        );
    }
    let high = events.last().unwrap();
    let seq = high.seq.get();
    assert_eq!(
        f.apply(high, seq as i64 + 100),
        ApplyOutcome::WaitingForGap {
            expected: 1,
            received: seq,
            buffered: false
        }
    );
    f.apply(&events[0], 101);
    let vault = f.seed.vault_id;
    for _ in 0..MAX_CANDIDATES {
        assert!(matches!(
            resume(&mut f.conn, &Keys::default(), vault).unwrap(),
            Some(ApplyOutcome::Applied { .. })
        ));
    }
    assert_eq!(f.record().head_seq, seq - 1);
    assert_eq!(f.record().read_only, Some(ReadOnlyReason::EventGap));
    assert_eq!(
        f.apply(high, seq as i64 + 100),
        ApplyOutcome::Applied { seq }
    );
    assert_eq!(f.record().read_only, None);
}

#[test]
fn fork_is_sticky_for_operation_id_locator_and_previous_hash_conflicts() {
    for kind in 0..4 {
        let mut f = Fixture::new();
        let one = f.directory(1, f.seed.genesis_hash.into());
        f.apply(&one, 100);
        let mut other = f.directory(2, one.encode().unwrap().event_hash);
        match kind {
            0 => other.operation_id = one.operation_id,
            1 => other.event_id = one.event_id,
            2 => other.prev_event_hash = f.seed.genesis_hash.into(),
            _ => {}
        }
        let message = if kind == 3 { 100 } else { 101 };
        assert_eq!(
            f.apply(&other, message),
            ApplyOutcome::Blocked {
                reason: ReadOnlyReason::EventFork
            }
        );
        f.reopen();
        assert_eq!(f.record().head_seq, 1);
        assert_eq!(f.record().read_only, Some(ReadOnlyReason::EventFork));
        let valid = f.directory(2, one.encode().unwrap().event_hash);
        assert_eq!(
            f.apply(&valid, 102),
            ApplyOutcome::Blocked {
                reason: ReadOnlyReason::EventFork
            }
        );
        assert_eq!(f.apply(&one, 103), ApplyOutcome::AlreadyApplied { seq: 1 });
    }
}

#[test]
fn unsupported_protocol_and_wrong_writer_stop_only_the_bound_vault() {
    let mut f = Fixture::new();
    let event = f.directory(1, f.seed.genesis_hash.into());
    let bytes = event.encode().unwrap().bytes;
    let mut json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    json["protocol_version"] = 2.into();
    let vault = f.seed.vault_id;
    let mut receipt = f.receipt(serde_json::to_vec(&json).unwrap(), 101);
    receipt.remote.chat_id = ChatId::new(-777).unwrap();
    assert!(matches!(
        apply(&mut f.conn, &Keys::default(), vault, receipt),
        Err(CatalogError::InvalidEvent)
    ));
    assert_eq!(f.record().read_only, None);
    let receipt = f.receipt(serde_json::to_vec(&json).unwrap(), 101);
    assert_eq!(
        apply(&mut f.conn, &Keys::default(), vault, receipt).unwrap(),
        ApplyOutcome::Blocked {
            reason: ReadOnlyReason::UnknownProtocol
        }
    );
    assert_eq!(f.record().head_seq, 0);
    let mut f = Fixture::new();
    let mut event = f.directory(1, f.seed.genesis_hash.into());
    event.writer_id = WriterId::new_random().into();
    assert_eq!(
        f.apply(&event, 101),
        ApplyOutcome::Blocked {
            reason: ReadOnlyReason::WriterMismatch
        }
    );
}

#[test]
fn commit_failure_rolls_back_projection_ledger_head_and_local_completion() {
    let mut f = Fixture::new();
    let vault = f.seed.vault_id;
    let node = NodeId::new_random();
    let id = OperationId::new_random();
    let intent = Intention::new(
        Command {
            vault_id: vault,
            operation_id: id,
            action: Action::CreateDirectory {
                node_id: node,
                parent_id: f.seed.root_id,
                name: LogicalName::new("atomic").unwrap(),
            },
        },
        DataPlan::None,
    );
    outbox::enqueue(&mut f.conn, intent, time()).unwrap();
    let update = |revision, change| OperationUpdate {
        vault_id: vault,
        operation_id: id,
        expected_revision: revision,
        change,
    };
    outbox::change(
        &mut f.conn,
        &Keys::default(),
        update(1, OperationChange::MetadataReady),
    )
    .unwrap();
    let frozen = outbox::reserve(&mut f.conn, &Keys::default(), vault, time())
        .unwrap()
        .unwrap();
    let sending = outbox::change(
        &mut f.conn,
        &Keys::default(),
        update(frozen.revision, OperationChange::BeginEventSend),
    )
    .unwrap();
    let receipt = f.receipt(sending.event.as_ref().unwrap().bytes.clone(), 100);
    assert!(matches!(
        apply_inner(&mut f.conn, &Keys::default(), vault, receipt.clone(), true),
        Err(CatalogError::Worker)
    ));
    f.reopen();
    assert_eq!(f.record().head_seq, 0);
    assert!(f.node(node).is_none());
    assert_eq!(f.count("SELECT count(*) FROM applied_events"), 0);
    assert_eq!(outbox::get(&mut f.conn, vault, id).unwrap(), sending);
    assert_eq!(
        apply(&mut f.conn, &Keys::default(), vault, receipt.clone()).unwrap(),
        ApplyOutcome::Applied { seq: 1 }
    );
    let done = outbox::get(&mut f.conn, vault, id).unwrap();
    assert_eq!(done.state, OperationState::Complete);
    assert_eq!(done.event.unwrap().state, OutboxState::Applied);
    assert_eq!(
        apply(&mut f.conn, &Keys::default(), vault, receipt).unwrap(),
        ApplyOutcome::AlreadyApplied { seq: 1 }
    );
    assert_eq!(f.node(node).unwrap().revision, Revision::ONE);
}

#[test]
fn invalid_preconditions_and_missing_blobs_do_not_materialize_any_rows() {
    let mut f = Fixture::new();
    let root = f.seed.root_id;
    let blob = BlobId::new_random();
    let node = NodeId::new_random();
    let action = Action::CreateFile {
        node_id: node,
        parent_id: root,
        name: LogicalName::new("missing").unwrap(),
        version_id: VersionId::new_random(),
        blob_id: blob,
    };
    let event = f.envelope(
        1,
        f.seed.genesis_hash.into(),
        reducer::mutation_from_action(
            &action,
            Some(BlobRef::Existing {
                blob_id: blob.into(),
            }),
            &time(),
        )
        .unwrap(),
    );
    assert_eq!(
        f.apply(&event, 100),
        ApplyOutcome::Blocked {
            reason: ReadOnlyReason::EventFork
        }
    );
    assert!(f.node(node).is_none());
    assert_eq!(f.count("SELECT count(*) FROM versions"), 0);
    assert_eq!(f.record().head_seq, 0);
    let mut f = Fixture::new();
    let mut dir = f.directory(1, f.seed.genesis_hash.into());
    if let Mutation::DirCreate(payload) = &mut dir.mutation {
        payload.parent_id = NodeId::new_random().into();
    }
    assert_eq!(
        f.apply(&dir, 100),
        ApplyOutcome::Blocked {
            reason: ReadOnlyReason::EventFork
        }
    );
    assert_eq!(f.record().head_seq, 0);
}

#[test]
fn upgrade_from_v4_preserves_existing_vault_and_produces_backup() {
    let mut f = Fixture::at(4);
    let root = f.seed.root_id;
    let backup = migrations::migrate(&mut f.conn, f._dir.path(), Duration::from_secs(5), 0)
        .unwrap()
        .unwrap();
    let old = connection::open(&backup, Duration::from_secs(1)).unwrap();
    assert_eq!(migrations::validate_history(&old).unwrap(), 4);
    assert!(f.node(root).is_some());
    assert_eq!(f.count("SELECT count(*) FROM replay_candidates"), 0);
    queries::integrity(&f.conn).unwrap();
}

#[test]
fn recorded_receipt_cannot_reuse_another_events_message_id() {
    let mut f = Fixture::new();
    let first = f.directory(1, f.seed.genesis_hash.into());
    f.apply(&first, 100);
    let vault = f.seed.vault_id;
    let id = OperationId::new_random();
    let node = NodeId::new_random();
    let intent = Intention::new(
        Command {
            vault_id: vault,
            operation_id: id,
            action: Action::CreateDirectory {
                node_id: node,
                parent_id: f.seed.root_id,
                name: LogicalName::new("second").unwrap(),
            },
        },
        DataPlan::None,
    );
    let op = outbox::enqueue(&mut f.conn, intent, time()).unwrap();
    let update = |revision, change| OperationUpdate {
        vault_id: vault,
        operation_id: id,
        expected_revision: revision,
        change,
    };
    outbox::change(
        &mut f.conn,
        &Keys::default(),
        update(op.revision, OperationChange::MetadataReady),
    )
    .unwrap();
    let op = outbox::reserve(&mut f.conn, &Keys::default(), vault, time())
        .unwrap()
        .unwrap();
    let op = outbox::change(
        &mut f.conn,
        &Keys::default(),
        update(op.revision, OperationChange::BeginEventSend),
    )
    .unwrap();
    let event = op.event.unwrap();
    outbox::change(
        &mut f.conn,
        &Keys::default(),
        update(
            op.revision,
            OperationChange::EventConfirmed {
                chat_id: f.seed.chat_id,
                message_id: 100,
                event_hash: event.hash,
            },
        ),
    )
    .unwrap();
    let receipt = f.receipt(event.bytes, 101);
    assert_eq!(
        apply(&mut f.conn, &Keys::default(), vault, receipt).unwrap(),
        ApplyOutcome::Blocked {
            reason: ReadOnlyReason::EventFork
        }
    );
    assert_eq!(f.record().head_seq, 1);
    assert!(f.node(node).is_none());
}

/// A folder created through the outbox: its operation and the update that
/// moves it, at a given revision.
fn folder_intention(f: &mut Fixture, name: &str) -> (OperationId, NodeId) {
    let (id, node) = (OperationId::new_random(), NodeId::new_random());
    let intent = Intention::new(
        Command {
            vault_id: f.seed.vault_id,
            operation_id: id,
            action: Action::CreateDirectory {
                node_id: node,
                parent_id: f.seed.root_id,
                name: LogicalName::new(name).unwrap(),
            },
        },
        DataPlan::None,
    );
    outbox::enqueue(&mut f.conn, intent, time()).unwrap();
    (id, node)
}

fn update(f: &Fixture, id: OperationId, revision: u64, change: OperationChange) -> OperationUpdate {
    OperationUpdate {
        vault_id: f.seed.vault_id,
        operation_id: id,
        expected_revision: revision,
        change,
    }
}

#[test]
fn an_encrypted_archive_seals_its_events_and_applies_them_only_with_its_key() {
    let key = Arc::new(ArchiveKey::generate());
    let mut f = Fixture::encrypted(&key);
    let vault = f.seed.vault_id;
    assert!(f.record().is_encrypted());
    let mut keys = Keys::default();
    // Only its own key unlocks it.
    assert!(matches!(
        keys.unlock(&f.record(), Arc::new(ArchiveKey::generate())),
        Err(CatalogError::WrongKey)
    ));
    let (id, node) = folder_intention(&mut f, "Secret folder");
    let ready = update(&f, id, 1, OperationChange::MetadataReady);
    outbox::change(&mut f.conn, &keys, ready).unwrap();
    // Locked: nothing is frozen, the operation waits.
    assert!(matches!(
        outbox::reserve(&mut f.conn, &keys, vault, time()),
        Err(CatalogError::Locked)
    ));
    assert_eq!(
        outbox::get(&mut f.conn, vault, id).unwrap().state,
        OperationState::ReadyToCommit
    );
    keys.unlock(&f.record(), key.clone()).unwrap();
    let frozen = outbox::reserve(&mut f.conn, &keys, vault, time())
        .unwrap()
        .unwrap();
    let bytes = frozen.event.as_ref().unwrap().bytes.clone();
    assert!(bytes.starts_with(b"age-encryption.org/v1\n"));
    assert!(!bytes.windows(13).any(|w| w == b"Secret folder"));
    let plaintext = key.open(&bytes, 1 << 20).unwrap();
    assert!(plaintext.starts_with(br#"{"protocol_version":2,"#));
    // The sealed bytes are kept as frozen, and still load.
    f.reopen();
    assert_eq!(outbox::get(&mut f.conn, vault, id).unwrap(), frozen);
    let send = update(&f, id, frozen.revision, OperationChange::BeginEventSend);
    outbox::change(&mut f.conn, &keys, send).unwrap();
    let receipt = f.receipt(bytes.clone(), 100);
    // Without the key the confirmed event is not applied.
    assert!(matches!(
        apply(&mut f.conn, &Keys::default(), vault, receipt.clone()),
        Err(CatalogError::Locked)
    ));
    assert_eq!(
        apply(&mut f.conn, &keys, vault, receipt).unwrap(),
        ApplyOutcome::Applied { seq: 1 }
    );
    assert_eq!(
        f.node(node).unwrap().name.unwrap().as_str(),
        "Secret folder"
    );
    assert_eq!(
        outbox::get(&mut f.conn, vault, id).unwrap().state,
        OperationState::Complete
    );

    // Another PC replays the channel: the sealed event applies; one in
    // clear, as a protocol 1 writer would post it, does not.
    let mut other = Fixture::empty();
    other.seed = f.seed.clone();
    transactions::create_vault(&mut other.conn, &other.seed).unwrap();
    let mut other_keys = Keys::default();
    other_keys.unlock(&other.record(), key.clone()).unwrap();
    let clear = other.directory(1, other.record().head_hash.into());
    let clear = other.receipt(clear.encode().unwrap().bytes, 99);
    assert!(matches!(
        apply(&mut other.conn, &other_keys, vault, clear),
        Err(CatalogError::InvalidEvent)
    ));
    let sealed = other.receipt(bytes, 100);
    assert_eq!(
        apply(&mut other.conn, &other_keys, vault, sealed).unwrap(),
        ApplyOutcome::Applied { seq: 1 }
    );
    assert!(other.node(node).is_some());
}

#[test]
fn a_protocol_1_archive_takes_no_key() {
    let f = Fixture::new();
    assert!(!f.record().is_encrypted());
    assert!(matches!(
        Keys::default().unlock(&f.record(), Arc::new(ArchiveKey::generate())),
        Err(CatalogError::InvalidOptions)
    ));
}

#[test]
fn sealed_files_keep_their_stored_size_through_a_checkpoint() {
    let key = Arc::new(ArchiveKey::generate());
    let mut f = Fixture::encrypted(&key);
    let vault = f.seed.vault_id;
    let mut keys = Keys::default();
    keys.unlock(&f.record(), key.clone()).unwrap();
    let locator = |message| RemoteLocator {
        chat_id: ChatId::new(f.seed.chat_id).unwrap(),
        message_id: MessageId::new(message).unwrap(),
    };
    let stored = |bytes: &[u8]| Stored {
        size: WireInt::new(bytes.len() as u64 + 200).unwrap(),
        sha256: gramvault_protocol::sha256(&[bytes, b" sealed"].concat()),
    };
    let file = |name: &str, blob| {
        Mutation::FileCreate(FileCreate {
            node_id: NodeId::new_random().into(),
            parent_id: f.seed.root_id.into(),
            name: LogicalName::new(name).unwrap().into(),
            version_id: VersionId::new_random().into(),
            blob,
        })
    };
    let whole = BlobId::new_random();
    let one = f
        .envelope(
            1,
            f.record().head_hash.into(),
            file(
                "note.txt",
                BlobRef::New(NewBlob {
                    blob_id: whole.into(),
                    size: WireInt::new(4).unwrap(),
                    sha256: gramvault_protocol::sha256(b"note"),
                    stored: Some(stored(b"note")),
                    remote: locator(10),
                }),
            ),
        )
        .seal(&key)
        .unwrap();
    let receipt = f.receipt(one.bytes.clone(), 11);
    assert_eq!(
        apply(&mut f.conn, &keys, vault, receipt).unwrap(),
        ApplyOutcome::Applied { seq: 1 }
    );
    let parted = BlobId::new_random();
    let two = f
        .envelope(
            2,
            one.event_hash,
            file(
                "film.mkv",
                BlobRef::NewParts(NewPartsBlob {
                    blob_id: parted.into(),
                    size: WireInt::new(10).unwrap(),
                    sha256: gramvault_protocol::sha256(b"film bytes"),
                    parts: [(&b"film "[..], 20), (&b"bytes"[..], 21)]
                        .into_iter()
                        .map(|(piece, message)| BlobPart {
                            size: WireInt::new(piece.len() as u64).unwrap(),
                            sha256: gramvault_protocol::sha256(piece),
                            stored: Some(stored(piece)),
                            remote: locator(message),
                        })
                        .collect(),
                }),
            ),
        )
        .seal(&key)
        .unwrap();
    let receipt = f.receipt(two.bytes.clone(), 22);
    assert_eq!(
        apply(&mut f.conn, &keys, vault, receipt).unwrap(),
        ApplyOutcome::Applied { seq: 2 }
    );
    // A whole blob keeps its sealed document; a blob in parts, each part.
    let sealed = |sql: &str| f.count(sql);
    assert_eq!(
        sealed("SELECT count(*) FROM blobs WHERE stored_size IS NOT NULL"),
        1
    );
    assert_eq!(
        sealed("SELECT count(*) FROM blob_parts WHERE stored_size=size+200"),
        2
    );

    let out = f.path.with_file_name("records.jsonl");
    let snapshot = crate::checkpoint::snapshot_records(&mut f.conn, vault, &out).unwrap();
    let records = std::fs::read_to_string(&out).unwrap();
    assert_eq!(records.matches("\"stored_size\"").count(), 3);
    // Restored on another PC, the archive is the same.
    let mut restored = Fixture::empty();
    restored.seed = f.seed.clone();
    crate::checkpoint::restore_records(
        &mut restored.conn,
        &f.seed,
        snapshot.seq,
        snapshot.head_hash,
        &out,
    )
    .unwrap();
    assert!(restored.record().is_encrypted());
    assert_eq!(
        restored.count("SELECT count(*) FROM blobs WHERE stored_size IS NOT NULL"),
        1
    );
    assert_eq!(
        restored.count("SELECT count(*) FROM blob_parts WHERE stored_size=size+200"),
        2
    );
    // Sealed records never restore into a protocol 1 archive.
    let mut clear = Fixture::empty();
    let mut v1 = f.seed.clone();
    v1.recipient_sha256 = None;
    assert!(
        crate::checkpoint::restore_records(
            &mut clear.conn,
            &v1,
            snapshot.seq,
            snapshot.head_hash,
            &out
        )
        .is_err()
    );
    // Nor a blob in an encrypted archive with neither a sealed document
    // nor parts.
    let without: String = records
        .lines()
        .map(|line| {
            if line.contains("\"stored_size\"") && line.starts_with("{\"blob\"") {
                let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                let blob = value["blob"].as_object_mut().unwrap();
                blob.remove("stored_size");
                blob.remove("stored_sha256");
                value.to_string()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let broken = f.path.with_file_name("broken.jsonl");
    std::fs::write(&broken, without + "\n").unwrap();
    let mut refused = Fixture::empty();
    assert!(matches!(
        crate::checkpoint::restore_records(
            &mut refused.conn,
            &f.seed,
            snapshot.seq,
            snapshot.head_hash,
            &broken
        ),
        Err(CatalogError::InvalidEvent)
    ));
}

/// STORAGE-03: a sibling that reached the channel later is set aside with
/// its whole branch, even past a gap; the kept branch goes on and the vault
/// stays writable. Reading an event set aside again changes nothing.
#[test]
fn a_later_sibling_and_its_branch_are_set_aside() {
    let mut f = Fixture::new();
    let genesis = f.record().head_hash.into();
    let kept = f.directory(1, genesis);
    assert_eq!(f.apply(&kept, 10), ApplyOutcome::Applied { seq: 1 });
    let other = f.directory(1, genesis);
    assert_eq!(f.apply(&other, 11), ApplyOutcome::SetAside { seq: 1 });
    let other_next = f.directory(2, other.encode().unwrap().event_hash);
    assert_eq!(f.apply(&other_next, 12), ApplyOutcome::SetAside { seq: 2 });
    let other_far = f.directory(3, other_next.encode().unwrap().event_hash);
    assert_eq!(f.apply(&other_far, 13), ApplyOutcome::SetAside { seq: 3 });
    let next = f.directory(2, kept.encode().unwrap().event_hash);
    assert_eq!(f.apply(&next, 14), ApplyOutcome::Applied { seq: 2 });
    assert_eq!(f.apply(&other, 11), ApplyOutcome::SetAside { seq: 1 });
    assert_eq!(f.record().read_only, None);
    assert_eq!(f.record().head_seq, 2);
    assert!(!fork::lost(&f.conn, f.seed.vault_id).unwrap());
    assert_eq!(f.count("SELECT COUNT(*) FROM fork_set_aside"), 3);
    assert_eq!(f.count("SELECT COUNT(*) FROM applied_events"), 2);
    assert_eq!(f.count("SELECT kept_message_id FROM forks WHERE seq=1"), 10);
}

/// STORAGE-03: the sibling that arrives now reached the channel before the
/// event this catalog applied: this catalog is on the losing branch, stays
/// read-only and records the fork as lost, to realign later.
#[test]
fn an_earlier_sibling_means_this_catalog_lost_the_fork() {
    let mut f = Fixture::new();
    let genesis = f.record().head_hash.into();
    let applied = f.directory(1, genesis);
    assert_eq!(f.apply(&applied, 20), ApplyOutcome::Applied { seq: 1 });
    let earlier = f.directory(1, genesis);
    assert_eq!(
        f.apply(&earlier, 15),
        ApplyOutcome::Blocked {
            reason: ReadOnlyReason::EventFork
        }
    );
    assert_eq!(f.record().read_only, Some(ReadOnlyReason::EventFork));
    assert!(fork::lost(&f.conn, f.seed.vault_id).unwrap());
    assert_eq!(f.count("SELECT kept_message_id FROM forks WHERE seq=1"), 15);
    assert_eq!(f.count("SELECT COUNT(*) FROM fork_set_aside"), 0);
}

/// A seq taken again by an event chained elsewhere is not a fork between
/// siblings: the rule does not decide it and the vault blocks as before.
#[test]
fn a_conflict_that_is_not_between_siblings_still_blocks() {
    let mut f = Fixture::new();
    let genesis = f.record().head_hash.into();
    let applied = f.directory(1, genesis);
    assert_eq!(f.apply(&applied, 10), ApplyOutcome::Applied { seq: 1 });
    let stranger = f.directory(1, gramvault_protocol::Hash256::from_bytes([7; 32]));
    assert_eq!(
        f.apply(&stranger, 11),
        ApplyOutcome::Blocked {
            reason: ReadOnlyReason::EventFork
        }
    );
    assert!(!fork::lost(&f.conn, f.seed.vault_id).unwrap());
    assert_eq!(f.count("SELECT COUNT(*) FROM forks"), 0);
}

/// Schema 19 examines again the archives a fork blocked under the old rule:
/// the block goes and the events refused are read again by the next check.
/// Other archives keep their state.
#[test]
fn schema_19_examines_again_the_archives_blocked_by_a_fork() {
    let mut f = Fixture::at(18);
    let vault = f.seed.vault_id;
    f.conn
        .execute(
            "UPDATE vaults SET read_only_reason='event_fork' WHERE vault_id=?1",
            [vault.as_bytes()],
        )
        .unwrap();
    for (message, marker, state) in [
        (5, "event", "conflict"),
        (6, "event", "valid"),
        (7, "data", "conflict"),
    ] {
        f.conn
            .execute(
                "INSERT INTO observations(vault_id,chat_id,message_id,marker_type,validation_state) VALUES(?1,?2,?3,?4,?5)",
                params![vault.as_bytes(), f.seed.chat_id, message, marker, state],
            )
            .unwrap();
    }
    migrations::migrate(&mut f.conn, f._dir.path(), Duration::from_secs(5), 0).unwrap();
    assert_eq!(f.record().read_only, None);
    let state = |message: i64| -> String {
        f.conn
            .query_row(
                "SELECT validation_state FROM observations WHERE message_id=?1",
                [message],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(state(5), "unvalidated");
    assert_eq!(state(6), "valid");
    assert_eq!(state(7), "conflict");
}
