use super::*;
use crate::{connection, migrations, transactions::VaultSeed};
use gramvault_domain::commands::Command;
use gramvault_protocol::{
    scalars::{ChatId, MessageId, RemoteLocator, WireInt},
    wire::*,
};
use std::{
    path::PathBuf,
    process::{Command as Process, Stdio},
    time::Duration,
};

struct Fixture {
    conn: Option<Connection>,
    dir: tempfile::TempDir,
    seed: VaultSeed,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut conn =
            connection::open(&dir.path().join("db.sqlite3"), Duration::from_secs(1)).unwrap();
        migrations::migrate(
            &mut conn,
            &dir.path().join("backups"),
            Duration::from_secs(10),
            0,
        )
        .unwrap();
        let seed = crate::tests::seed();
        crate::transactions::create_vault(&mut conn, &seed).unwrap();
        Self {
            conn: Some(conn),
            dir,
            seed,
        }
    }
    fn conn(&mut self) -> &mut Connection {
        self.conn.as_mut().unwrap()
    }
    fn reopen(&mut self) {
        drop(self.conn.take());
        self.conn = Some(
            connection::open(&self.dir.path().join("db.sqlite3"), Duration::from_secs(1)).unwrap(),
        );
    }
    fn directory(&mut self, name: &str) -> OperationSnapshot {
        let intent = Intention::new(
            Command {
                operation_id: OperationId::new_random(),
                vault_id: self.seed.vault_id,
                action: Action::CreateDirectory {
                    node_id: NodeId::new_random(),
                    parent_id: self.seed.root_id,
                    name: LogicalName::new(name).unwrap(),
                },
            },
            DataPlan::None,
        );
        enqueue(self.conn(), intent, time()).unwrap()
    }
    fn upload(&mut self) -> OperationSnapshot {
        let intent = Intention::new(
            Command {
                operation_id: OperationId::new_random(),
                vault_id: self.seed.vault_id,
                action: Action::CreateFile {
                    node_id: NodeId::new_random(),
                    parent_id: self.seed.root_id,
                    name: LogicalName::new("example.bin").unwrap(),
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
            },
            DataPlan::Upload {
                source: self.dir.path().join("source.bin"),
            },
        );
        enqueue(self.conn(), intent, time()).unwrap()
    }
    fn update(op: &OperationSnapshot, change: OperationChange) -> OperationUpdate {
        OperationUpdate {
            vault_id: op.intention.command.vault_id,
            operation_id: op.intention.command.operation_id,
            expected_revision: op.revision,
            change,
        }
    }
    fn step(&mut self, op: &OperationSnapshot, change: OperationChange) -> OperationSnapshot {
        super::change(self.conn(), &Keys::default(), Self::update(op, change)).unwrap()
    }
    fn crash_step(&mut self, op: &OperationSnapshot, change: OperationChange) -> OperationSnapshot {
        let update = Self::update(op, change);
        assert!(super::change_inner(self.conn(), &Keys::default(), update.clone(), true).is_err());
        self.reopen();
        assert_eq!(
            &get(self.conn(), update.vault_id, update.operation_id).unwrap(),
            op,
            "fault must roll back intention, transfer and outbox together"
        );
        let request = self.dir.path().join("transition.json");
        std::fs::write(&request, serde_json::to_vec(&update).unwrap()).unwrap();
        drop(self.conn.take());
        let result = Process::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "outbox::tests::crash_after_committed_transition",
                "--ignored",
                "--nocapture",
            ])
            .env("GRAMVAULT_CRASH_DIRECTORY", self.dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(91),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        self.reopen();
        let result = get(self.conn(), update.vault_id, update.operation_id).unwrap();
        assert_eq!(result.revision, op.revision + 1);
        let next = result.next_step();
        self.reopen();
        assert_eq!(
            get(self.conn(), update.vault_id, update.operation_id).unwrap(),
            result
        );
        assert_eq!(result.next_step(), next);
        result
    }
}
fn time() -> Timestamp {
    Timestamp::parse("2026-11-06T00:00:00Z").unwrap()
}
fn event(f: &Fixture, op: &OperationSnapshot) -> ValidatedEvent {
    let c = &op.intention.command;
    let blob = |id: BlobId| match &op.transfer {
        Some(t) => BlobRef::New(NewBlob {
            blob_id: id.into(),
            size: WireInt::new(t.size.unwrap()).unwrap(),
            sha256: t.sha256.unwrap().into(),
            stored: None,
            remote: RemoteLocator {
                chat_id: ChatId::new(f.seed.chat_id).unwrap(),
                message_id: MessageId::new(t.final_message_id.unwrap()).unwrap(),
            },
        }),
        None => BlobRef::Existing { blob_id: id.into() },
    };
    let mutation = match &c.action {
        Action::CreateDirectory {
            node_id,
            parent_id,
            name,
        } => Mutation::DirCreate(DirCreate {
            node_id: (*node_id).into(),
            parent_id: (*parent_id).into(),
            name: name.clone().into(),
        }),
        Action::CreateFile {
            node_id,
            parent_id,
            name,
            version_id,
            blob_id,
        } => Mutation::FileCreate(FileCreate {
            node_id: (*node_id).into(),
            parent_id: (*parent_id).into(),
            name: name.clone().into(),
            version_id: (*version_id).into(),
            blob: blob(*blob_id),
        }),
        Action::Rename {
            node_id,
            expected_revision,
            name,
        } => Mutation::NodeRename(NodeRename {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            name: name.clone().into(),
        }),
        Action::Move {
            node_id,
            expected_revision,
            parent_id,
        } => Mutation::NodeMove(NodeMove {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            parent_id: (*parent_id).into(),
        }),
        Action::Trash {
            node_id,
            expected_revision,
        } => Mutation::NodeTrash(NodeTrash {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            deleted_at: time(),
        }),
        Action::Restore {
            node_id,
            expected_revision,
            parent_id,
            name,
        } => Mutation::NodeRestore(NodeRestore {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            parent_id: (*parent_id).into(),
            name: name.clone().into(),
        }),
        Action::Purge {
            node_id,
            expected_revision,
            delete_remote,
        } => Mutation::NodePurge(NodePurge {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            delete_remote: *delete_remote,
        }),
        Action::AddFileVersion {
            node_id,
            expected_revision,
            version_id,
            blob_id,
        } => Mutation::FileVersionAdd(FileVersionAdd {
            node_id: (*node_id).into(),
            expected_revision: (*expected_revision).into(),
            version_id: (*version_id).into(),
            blob: blob(*blob_id),
        }),
    };
    let record = queries::vault(f.conn.as_ref().unwrap(), f.seed.vault_id).unwrap();
    Event {
        vault_id: c.vault_id.into(),
        writer_id: f.seed.writer_id.into(),
        seq: WireInt::new(record.head_seq + 1).unwrap(),
        event_id: EventId::new_random().into(),
        operation_id: c.operation_id.into(),
        prev_event_hash: record.head_hash.into(),
        created_at: time(),
        mutation,
    }
    .encode()
    .unwrap()
}
// Fixture of a future reducer's atomic transaction. This helper is NOT production
// replay logic; it only creates the evidence required by MarkApplied.
fn applied_fixture(f: &mut Fixture, op: &OperationSnapshot) {
    let e = op.event.as_ref().unwrap();
    let c = &op.intention.command;
    let tx = f.conn().transaction().unwrap();
    match &c.action {
        Action::CreateDirectory {
            node_id,
            parent_id,
            name,
        } => {
            tx.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision) VALUES(?1,?2,?3,'dir',?4,?5,1)",params![c.vault_id.as_bytes(),node_id.as_bytes(),parent_id.as_bytes(),name.as_str(),name.key().as_str()]).unwrap();
        }
        Action::CreateFile {
            node_id,
            parent_id,
            name,
            version_id,
            blob_id,
        } => {
            let t = op.transfer.as_ref().unwrap();
            tx.execute(
                "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,?4)",
                params![
                    c.vault_id.as_bytes(),
                    blob_id.as_bytes(),
                    t.sha256.unwrap().as_bytes(),
                    t.size.unwrap() as i64
                ],
            )
            .unwrap();
            tx.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision,current_version_id) VALUES(?1,?2,?3,'file',?4,?5,1,?6)",params![c.vault_id.as_bytes(),node_id.as_bytes(),parent_id.as_bytes(),name.as_str(),name.key().as_str(),version_id.as_bytes()]).unwrap();
            tx.execute(
                "INSERT INTO versions VALUES(?1,?2,?3,?4,'2026-11-06T00:00:00Z')",
                params![
                    c.vault_id.as_bytes(),
                    version_id.as_bytes(),
                    node_id.as_bytes(),
                    blob_id.as_bytes()
                ],
            )
            .unwrap();
        }
        _ => panic!("fixture only supports creates"),
    }
    tx.execute(
        "INSERT INTO applied_events VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            c.vault_id.as_bytes(),
            e.seq as i64,
            e.event_id.as_bytes(),
            c.operation_id.as_bytes(),
            e.hash.as_bytes(),
            e.previous_hash.as_bytes(),
            e.final_message_id
        ],
    )
    .unwrap();
    tx.execute(
        "UPDATE vaults SET head_seq=?1,head_hash=?2 WHERE vault_id=?3",
        params![e.seq as i64, e.hash.as_bytes(), c.vault_id.as_bytes()],
    )
    .unwrap();
    tx.commit().unwrap();
}

#[test]
#[ignore = "subprocess crash helper, invoked with a synthetic temp fixture only"]
fn crash_after_committed_transition() {
    let directory = PathBuf::from(
        std::env::var_os("GRAMVAULT_CRASH_DIRECTORY").expect("dedicated test directory"),
    );
    let bytes = std::fs::read(directory.join("transition.json")).unwrap();
    assert!(bytes.len() < 4 * 1024 * 1024);
    let update: OperationUpdate = serde_json::from_slice(&bytes).unwrap();
    let mut conn = connection::open(&directory.join("db.sqlite3"), Duration::from_secs(1)).unwrap();
    super::change(&mut conn, &Keys::default(), update).unwrap();
    // Deliberately bypass Connection drop/checkpoint and test harness cleanup.
    std::process::exit(91);
}

#[test]
fn committed_upload_and_event_transitions_survive_real_process_exit_and_faults() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let mut op = f.upload();
    let vault = f.seed.vault_id;
    f.reopen();
    assert_eq!(
        get(f.conn(), vault, op.intention.command.operation_id).unwrap(),
        op
    );
    assert_eq!(op.next_step(), NextStep::ValidateAndPrepare);
    op = f.crash_step(&op, C::BeginPreparation);
    assert_eq!(op.next_step(), NextStep::PrepareData);
    let staging = f.dir.path().join("staging.bin");
    op = f.crash_step(
        &op,
        C::DataPrepared {
            staging_path: staging,
            size: 123,
            sha256: Hash256::from_bytes([7; 32]),
            stored: None,
        },
    );
    assert_eq!(op.next_step(), NextStep::DispatchPreparedData);
    op = f.crash_step(&op, C::BeginDataSend);
    assert_eq!(op.next_step(), NextStep::ReconcileData);
    op = f.crash_step(
        &op,
        C::DataPending {
            temporary_message_id: -77,
        },
    );
    assert_eq!(
        op.transfer.as_ref().unwrap().temporary_message_id,
        Some(-77)
    );
    op = f.crash_step(&op, C::DataAmbiguous);
    assert_eq!(op.state, OperationState::DataUnknown);
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::RetryKnownFailure {
                    not_before_ms: 1000,
                    code: FailureCode::Network
                }
            )
        )
        .is_err()
    );
    let chat = f.seed.chat_id;
    op = f.crash_step(
        &op,
        C::DataConfirmed {
            chat_id: chat,
            message_id: 111,
        },
    );
    assert_eq!(op.next_step(), NextStep::RevalidateAndFreeze);
    // Pending data and intentions must not become authoritative checkpoint rows.
    assert_eq!(
        f.conn()
            .query_row("SELECT count(*) FROM nodes", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        f.conn()
            .query_row("SELECT count(*) FROM blobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let bytes = event(&f, &op).bytes;
    op = f.crash_step(
        &op,
        C::FreezeEvent {
            bytes: bytes.clone(),
        },
    );
    assert_eq!(op.next_step(), NextStep::DispatchFrozenEvent);
    op = f.crash_step(&op, C::BeginEventSend);
    assert_eq!(op.next_step(), NextStep::ReconcileEvent);
    op = f.crash_step(
        &op,
        C::EventPending {
            temporary_message_id: -88,
        },
    );
    assert_eq!(op.event.as_ref().unwrap().temporary_message_id, Some(-88));
    op = f.crash_step(&op, C::EventAmbiguous);
    assert_eq!(op.state, OperationState::EventUnknown);
    let hash = op.event.as_ref().unwrap().hash;
    op = f.crash_step(
        &op,
        C::EventConfirmed {
            chat_id: f.seed.chat_id,
            message_id: 222,
            event_hash: hash,
        },
    );
    assert_eq!(op.next_step(), NextStep::ApplyConfirmedEvent);
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(&op, C::MarkApplied)
        )
        .is_err()
    );
    applied_fixture(&mut f, &op);
    op = f.crash_step(&op, C::MarkApplied);
    assert_eq!(op.next_step(), NextStep::Done);
    assert_eq!(op.event.as_ref().unwrap().bytes, bytes);
    assert!(pending(f.conn(), vault, None, 10).unwrap().items.is_empty());
    queries::integrity(f.conn()).unwrap();
}

#[test]
fn retries_keep_frozen_bytes_and_unknown_events_block_the_next_intention() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let first = f.directory("A");
    let second = f.directory("B");
    let mut first = f.step(&first, C::MetadataReady);
    let bytes = event(&f, &first).bytes;
    first = f.step(
        &first,
        C::FreezeEvent {
            bytes: bytes.clone(),
        },
    );
    first = f.step(&first, C::BeginEventSend);
    first = f.crash_step(
        &first,
        C::RetryKnownFailure {
            not_before_ms: 1000,
            code: FailureCode::RateLimited,
        },
    );
    assert_eq!(
        first.next_step(),
        NextStep::WaitForRetry {
            not_before_ms: 1000
        }
    );
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(&first, C::ResumeRetry { now_ms: 999 })
        )
        .is_err()
    );
    first = f.crash_step(&first, C::ResumeRetry { now_ms: 1000 });
    assert_eq!(first.next_step(), NextStep::DispatchFrozenEvent);
    assert_eq!(first.event.as_ref().unwrap().bytes, bytes);
    first = f.step(&first, C::BeginEventSend);
    first = f.step(&first, C::EventAmbiguous);
    let second = f.step(&second, C::MetadataReady);
    let second_bytes = event(&f, &second).bytes;
    assert!(matches!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &second,
                C::FreezeEvent {
                    bytes: second_bytes
                }
            )
        ),
        Err(CatalogError::CommitterOccupied)
    ));
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &first,
                C::RetryKnownFailure {
                    not_before_ms: 2000,
                    code: FailureCode::Network
                }
            )
        )
        .is_err()
    );
    first = f.crash_step(&first, C::Cancel);
    assert_eq!(first.state, OperationState::EventUnknown);
    assert!(first.cancel_requested);
    assert_eq!(first.event.as_ref().unwrap().bytes, bytes);
    assert!(
        f.conn()
            .execute("UPDATE outbox SET event_bytes=x'01'", [])
            .is_err()
    );
    assert!(f.conn().execute("DELETE FROM outbox", []).is_err());
}

#[test]
fn failed_and_cancelled_intentions_retain_audit_and_edits_require_new_ids() {
    let mut f = Fixture::new();
    let op = f.directory("A");
    let intention = op.intention.clone();
    let failed = f.crash_step(
        &op,
        OperationChange::FailKnown {
            code: FailureCode::Precondition,
        },
    );
    assert_eq!(failed.next_step(), NextStep::Intervention);
    assert_eq!(
        enqueue(f.conn(), intention.clone(), time()).unwrap(),
        failed
    );
    let mut changed = intention.clone();
    if let Action::CreateDirectory { name, .. } = &mut changed.command.action {
        *name = LogicalName::new("edited").unwrap();
    }
    assert!(matches!(
        enqueue(f.conn(), changed.clone(), time()),
        Err(CatalogError::InvalidIntention)
    ));
    changed.command.operation_id = OperationId::new_random();
    let fresh = enqueue(f.conn(), changed, time()).unwrap();
    assert_ne!(
        fresh.intention.command.operation_id,
        failed.intention.command.operation_id
    );
    let cancelled = f.crash_step(&fresh, OperationChange::Cancel);
    assert_eq!(cancelled.next_step(), NextStep::Cancelled);
    assert!(cancelled.cancel_requested);
    assert!(f.conn().execute("DELETE FROM operations", []).is_err());
    assert!(
        f.conn()
            .execute("UPDATE operations SET payload_json='{}'", [])
            .is_err()
    );
}

#[test]
fn dependency_and_revision_preconditions_are_persisted_and_revalidated() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let mut parent = f.directory("Parent");
    let node = match parent.intention.command.action {
        Action::CreateDirectory { node_id, .. } => node_id,
        _ => unreachable!(),
    };
    let mut intention = Intention::new(
        Command {
            vault_id: f.seed.vault_id,
            operation_id: OperationId::new_random(),
            action: Action::Rename {
                node_id: node,
                expected_revision: Revision::ONE,
                name: LogicalName::new("Renamed").unwrap(),
            },
        },
        DataPlan::None,
    );
    intention
        .dependencies
        .push(parent.intention.command.operation_id);
    intention.revisions.push(RequiredRevision {
        node_id: node,
        revision: Revision::ONE,
    });
    let mut child = enqueue(f.conn(), intention, time()).unwrap();
    assert_eq!(child.next_step(), NextStep::WaitForDependencies);
    assert!(matches!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(&child, C::BeginPreparation)
        ),
        Err(CatalogError::DependenciesPending)
    ));
    parent = f.step(&parent, C::MetadataReady);
    let bytes = event(&f, &parent).bytes;
    parent = f.step(&parent, C::FreezeEvent { bytes });
    parent = f.step(&parent, C::BeginEventSend);
    let hash = parent.event.as_ref().unwrap().hash;
    parent = f.step(
        &parent,
        C::EventConfirmed {
            chat_id: f.seed.chat_id,
            message_id: 10,
            event_hash: hash,
        },
    );
    applied_fixture(&mut f, &parent);
    f.step(&parent, C::MarkApplied);
    let vault = f.seed.vault_id;
    child = get(f.conn(), vault, child.intention.command.operation_id).unwrap();
    child = f.step(&child, C::MetadataReady);
    let bytes = event(&f, &child).bytes;
    f.conn()
        .execute(
            "UPDATE nodes SET revision=2 WHERE node_id=?1",
            [node.as_bytes()],
        )
        .unwrap();
    assert!(matches!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(&child, C::FreezeEvent { bytes })
        ),
        Err(CatalogError::Domain(DomainError::RevisionMismatch { .. }))
    ));
    assert!(
        f.conn()
            .execute(
                "UPDATE operation_dependencies SET depends_on=operation_id",
                []
            )
            .is_err()
    );
}

#[test]
fn cross_vault_dependencies_and_missing_dependencies_are_rejected() {
    let mut f = Fixture::new();
    let first = f.directory("A");
    let other = crate::tests::seed();
    crate::transactions::create_vault(f.conn(), &other).unwrap();
    let mut i = first.intention.clone();
    i.command.operation_id = OperationId::new_random();
    i.command.vault_id = other.vault_id;
    i.dependencies = vec![first.intention.command.operation_id];
    assert!(matches!(
        enqueue(f.conn(), i.clone(), time()),
        Err(CatalogError::InvalidIntention)
    ));
    i.command.vault_id = f.seed.vault_id;
    i.dependencies = vec![OperationId::new_random()];
    assert!(enqueue(f.conn(), i.clone(), time()).is_err());
    i.dependencies = vec![i.command.operation_id];
    assert!(enqueue(f.conn(), i, time()).is_err());
}

#[test]
fn stale_transitions_and_non_monotone_progress_cannot_overwrite_newer_work() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let op = f.upload();
    let mut current = f.step(&op, C::BeginPreparation);
    assert!(matches!(
        super::change(f.conn(), &Keys::default(), Fixture::update(&op, C::Cancel)),
        Err(CatalogError::OperationChanged)
    ));
    let path = f.dir.path().join("staging.bin");
    current = f.step(
        &current,
        C::DataPrepared {
            staging_path: path,
            size: 123,
            sha256: Hash256::from_bytes([7; 32]),
            stored: None,
        },
    );
    current = f.step(&current, C::BeginDataSend);
    let mut update = ProgressUpdate {
        vault_id: f.seed.vault_id,
        operation_id: current.intention.command.operation_id,
        expected_revision: current.revision,
        bytes_done: 100,
    };
    progress(f.conn(), update.clone()).unwrap();
    f.reopen();
    let vault = f.seed.vault_id;
    assert_eq!(
        get(f.conn(), vault, update.operation_id)
            .unwrap()
            .transfer
            .unwrap()
            .bytes_done,
        100
    );
    update.bytes_done = 99;
    assert!(progress(f.conn(), update.clone()).is_err());
    update.bytes_done = 124;
    assert!(progress(f.conn(), update.clone()).is_err());
    current = f.step(&current, C::DataAmbiguous);
    update.bytes_done = 123;
    assert!(matches!(
        progress(f.conn(), update),
        Err(CatalogError::OperationChanged)
    ));
    assert_eq!(current.state, OperationState::DataUnknown);
}

#[test]
fn pending_recovery_pages_are_bounded_and_skip_terminal_audit_rows() {
    let mut f = Fixture::new();
    let mut ids = Vec::new();
    for i in 0..9 {
        let op = f.directory(&format!("item-{i}"));
        ids.push(op.intention.command.operation_id);
    }
    let vault = f.seed.vault_id;
    let cancelled = get(f.conn(), vault, ids.pop().unwrap()).unwrap();
    f.step(&cancelled, OperationChange::Cancel);
    ids.sort();
    let vault = f.seed.vault_id;
    let mut after = None;
    let mut actual = Vec::new();
    loop {
        let page = pending(f.conn(), vault, after, 3).unwrap();
        assert!(page.items.len() <= 3);
        actual.extend(page.items.iter().map(|i| i.operation_id));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(actual, ids);
    assert!(pending(f.conn(), vault, None, 0).is_err());
}

#[test]
fn event_envelope_action_hash_and_data_receipt_must_match_the_intention() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let op = f.directory("A");
    let ready = f.step(&op, C::MetadataReady);
    let good = event(&f, &ready);
    for mutate in 0..4 {
        let mut bad = good.event.clone();
        match mutate {
            0 => bad.writer_id = WriterId::new_random().into(),
            1 => bad.seq = WireInt::new(2).unwrap(),
            2 => bad.prev_event_hash = gramvault_protocol::Hash256::from_bytes([9; 32]),
            _ => bad.operation_id = OperationId::new_random().into(),
        };
        let bytes = bad.encode().unwrap().bytes;
        assert!(
            super::change(
                f.conn(),
                &Keys::default(),
                Fixture::update(&ready, C::FreezeEvent { bytes })
            )
            .is_err()
        );
    }
    let other = f.directory("B");
    let wrong = event(&f, &other).bytes;
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(&ready, C::FreezeEvent { bytes: wrong })
        )
        .is_err()
    );
    let mut op = f.step(&ready, C::FreezeEvent { bytes: good.bytes });
    op = f.step(&op, C::BeginEventSend);
    let chat = f.seed.chat_id;
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::EventConfirmed {
                    chat_id: chat,
                    message_id: 1,
                    event_hash: Hash256::from_bytes([0; 32])
                }
            )
        )
        .is_err()
    );
}

#[test]
fn uploaded_data_receipt_and_event_confirmation_cannot_switch_channel_or_content() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let op = f.upload();
    let mut op = f.step(&op, C::BeginPreparation);
    let path = f.dir.path().join("prepared.bin");
    op = f.step(
        &op,
        C::DataPrepared {
            staging_path: path,
            size: 123,
            sha256: Hash256::from_bytes([7; 32]),
            stored: None,
        },
    );
    op = f.step(&op, C::BeginDataSend);
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::DataConfirmed {
                    chat_id: -999,
                    message_id: 1
                }
            )
        )
        .is_err()
    );
    let chat = f.seed.chat_id;
    op = f.step(
        &op,
        C::DataConfirmed {
            chat_id: chat,
            message_id: 111,
        },
    );
    let good = event(&f, &op);
    for choice in 0..3 {
        let mut bad = good.event.clone();
        if let Mutation::FileCreate(v) = &mut bad.mutation
            && let BlobRef::New(b) = &mut v.blob
        {
            match choice {
                0 => b.remote.message_id = MessageId::new(999).unwrap(),
                1 => b.size = WireInt::new(999).unwrap(),
                _ => b.sha256 = gramvault_protocol::Hash256::from_bytes([0; 32]),
            }
        }
        assert!(
            super::change(
                f.conn(),
                &Keys::default(),
                Fixture::update(
                    &op,
                    C::FreezeEvent {
                        bytes: bad.encode().unwrap().bytes
                    }
                )
            )
            .is_err()
        );
    }
    op = f.step(&op, C::FreezeEvent { bytes: good.bytes });
    op = f.step(&op, C::BeginEventSend);
    let hash = op.event.as_ref().unwrap().hash;
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::EventConfirmed {
                    chat_id: -999,
                    message_id: 222,
                    event_hash: hash
                }
            )
        )
        .is_err()
    );
}

#[test]
fn migration_v3_to_v4_is_atomic_and_preserves_preceding_catalog_with_backup() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn =
        connection::open(&dir.path().join("db.sqlite3"), Duration::from_secs(1)).unwrap();
    let backups = dir.path().join("backups");
    migrations::migrate_to(&mut conn, &backups, Duration::from_secs(10), 0, 3, None).unwrap();
    let seed = crate::tests::seed();
    crate::transactions::create_vault(&mut conn, &seed).unwrap();
    assert!(
        migrations::migrate_to(&mut conn, &backups, Duration::from_secs(10), 0, 4, Some(4))
            .is_err()
    );
    assert_eq!(migrations::validate_history(&conn).unwrap(), 3);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM pragma_table_info('operations') WHERE name='resume_state'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let saved = migrations::migrate_to(&mut conn, &backups, Duration::from_secs(10), 0, 4, None)
        .unwrap()
        .unwrap();
    let backup = connection::open(&saved, Duration::from_secs(1)).unwrap();
    assert_eq!(migrations::validate_history(&backup).unwrap(), 3);
    assert_eq!(
        queries::vault(&backup, seed.vault_id).unwrap().root_id,
        seed.root_id
    );
    assert_eq!(migrations::validate_history(&conn).unwrap(), 4);
    queries::integrity(&conn).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM pragma_table_list WHERE schema='main' AND name NOT LIKE 'sqlite_%' AND strict=1",[],|r|r.get::<_,i64>(0)).unwrap(),18);
}

#[test]
fn known_data_retry_resumes_its_phase_and_cancellation_keeps_orphan_audit() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let op = f.upload();
    let mut op = f.step(&op, C::BeginPreparation);
    let staging = f.dir.path().join("prepared.bin");
    op = f.step(
        &op,
        C::DataPrepared {
            staging_path: staging,
            size: 123,
            sha256: Hash256::from_bytes([7; 32]),
            stored: None,
        },
    );
    op = f.step(&op, C::BeginDataSend);
    progress(
        f.conn(),
        ProgressUpdate {
            vault_id: op.intention.command.vault_id,
            operation_id: op.intention.command.operation_id,
            expected_revision: op.revision,
            bytes_done: 100,
        },
    )
    .unwrap();
    op = get(
        f.conn(),
        op.intention.command.vault_id,
        op.intention.command.operation_id,
    )
    .unwrap();
    op = f.crash_step(
        &op,
        C::RetryKnownFailure {
            not_before_ms: 1000,
            code: FailureCode::Network,
        },
    );
    assert_eq!(op.resume_state, Some(OperationState::DataSending));
    op = f.crash_step(&op, C::ResumeRetry { now_ms: 1000 });
    assert_eq!(op.next_step(), NextStep::DispatchPreparedData);
    op = f.crash_step(&op, C::BeginDataSend);
    assert_eq!(op.transfer.as_ref().unwrap().bytes_done, 0);
    assert_eq!(op.attempts, 2);
    op = f.step(
        &op,
        C::DataPending {
            temporary_message_id: -99,
        },
    );
    op = f.step(&op, C::DataAmbiguous);
    op = f.crash_step(&op, C::Cancel);
    assert_eq!(op.state, OperationState::Cancelled);
    let transfer = op.transfer.unwrap();
    assert_eq!(transfer.temporary_message_id, Some(-99));
    assert!(transfer.staging_path.is_some());
    assert_eq!(transfer.sha256, Some(Hash256::from_bytes([7; 32])));
}

#[test]
fn existing_blob_metadata_only_uses_the_same_immutable_outbox_without_transfer() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let seed = f.seed.clone();
    let original = crate::tests::metadata(&seed, "original.bin");
    crate::transactions::file(f.conn(), &original).unwrap();
    // Without its data the channel must still have a copy (#115).
    f.conn()
        .execute(
            "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,7,'missing')",
            params![seed.vault_id.as_bytes(), original.blob_id.as_bytes(), seed.chat_id],
        )
        .unwrap();
    let intention = Intention::new(
        Command {
            operation_id: OperationId::new_random(),
            vault_id: seed.vault_id,
            action: Action::CreateFile {
                node_id: NodeId::new_random(),
                parent_id: seed.root_id,
                name: LogicalName::new("copy.bin").unwrap(),
                version_id: VersionId::new_random(),
                blob_id: original.blob_id,
            },
        },
        DataPlan::None,
    );
    // A version id already in the catalog is refused as well.
    let mut repeated = intention.clone();
    repeated.command.operation_id = OperationId::new_random();
    if let Action::CreateFile { version_id, .. } = &mut repeated.command.action {
        *version_id = original.version_id;
    }
    let repeated = enqueue(f.conn(), repeated, time()).unwrap();
    let mut op = enqueue(f.conn(), intention, time()).unwrap();
    let refused = Fixture::update(&op, C::MetadataReady);
    assert!(matches!(
        super::change(f.conn(), &Keys::default(), refused),
        Err(CatalogError::Domain(DomainError::Conflict {
            reason: ConflictReason::ContentMissing,
            ..
        }))
    ));
    f.conn()
        .execute("UPDATE remote_objects SET availability='unknown'", [])
        .unwrap();
    assert!(matches!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(&repeated, C::MetadataReady)
        ),
        Err(CatalogError::Domain(DomainError::Conflict {
            reason: ConflictReason::ExistingNode,
            ..
        }))
    ));
    op = f.crash_step(&op, C::MetadataReady);
    let bytes = event(&f, &op).bytes;
    op = f.crash_step(
        &op,
        C::FreezeEvent {
            bytes: bytes.clone(),
        },
    );
    assert!(op.transfer.is_none());
    assert_eq!(op.event.unwrap().bytes, bytes);
    assert_eq!(
        f.conn()
            .query_row("SELECT count(*) FROM nodes", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

fn plan(sizes: &[u64]) -> Vec<PartPlan> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, &size)| PartPlan {
            size,
            sha256: Hash256::from_bytes([i as u8 + 1; 32]),
        })
        .collect()
}

fn prepared(f: &Fixture, sizes: &[u64]) -> OperationChange {
    OperationChange::PartsPrepared {
        staging_path: f.dir.path().join("parts"),
        size: sizes.iter().sum(),
        sha256: Hash256::from_bytes([9; 32]),
        parts: plan(sizes),
    }
}

/// A file in parts (#87): the parts go one at a time, each with its own
/// receipt; a known failure sends again only the part in flight, an
/// ambiguous part waits for its receipt, and the frozen event lists every
/// part in order under `file_create_parts`.
#[test]
fn a_file_in_parts_sends_each_part_once_and_freezes_them_in_order() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let chat = f.seed.chat_id;
    let vault = f.seed.vault_id;
    let op = f.upload();
    let mut op = f.step(&op, C::BeginPreparation);
    let refused = |f: &mut Fixture, op: &OperationSnapshot, change| {
        super::change(f.conn(), &Keys::default(), Fixture::update(op, change)).unwrap_err()
    };
    // One part, an empty part, or sizes that do not add up.
    for sizes in [&[100][..], &[100, 0]] {
        let change = prepared(&f, sizes);
        assert!(matches!(
            refused(&mut f, &op, change),
            CatalogError::InvalidOptions
        ));
    }
    let C::PartsPrepared {
        staging_path,
        sha256,
        parts,
        ..
    } = prepared(&f, &[100, 100, 23])
    else {
        unreachable!()
    };
    assert!(matches!(
        refused(
            &mut f,
            &op,
            C::PartsPrepared {
                staging_path: staging_path.clone(),
                size: 224,
                sha256,
                parts: parts.clone(),
            }
        ),
        CatalogError::InvalidOptions
    ));
    op = f.crash_step(&op, prepared(&f, &[100, 100, 23]));
    assert_eq!(op.parts.len(), 3);
    assert_eq!(op.parts[2].offset(&op.parts), 200);
    assert_eq!(op.next_step(), NextStep::DispatchPreparedData);
    op = f.step(&op, C::BeginDataSend);
    assert_eq!(op.state, OperationState::DataSending);
    assert_eq!(op.next_part().map(|p| p.index), Some(1));
    // A single-document receipt never completes a file in parts.
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::DataConfirmed {
                    chat_id: chat,
                    message_id: 500
                }
            )
        )
        .is_err()
    );
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::BeginPartSend {
                    index: 2,
                    stored: None
                }
            )
        )
        .is_err()
    );
    op = f.crash_step(
        &op,
        C::BeginPartSend {
            index: 1,
            stored: None,
        },
    );
    assert_eq!(op.next_step(), NextStep::ReconcileData);
    assert!(op.next_part().is_none());
    op = f.step(
        &op,
        C::PartPending {
            index: 1,
            temporary_message_id: -5,
        },
    );
    op = f.crash_step(
        &op,
        C::PartConfirmed {
            index: 1,
            chat_id: chat,
            message_id: 501,
        },
    );
    assert_eq!(op.state, OperationState::DataSending);
    assert_eq!(op.transfer.as_ref().unwrap().bytes_done, 100);
    assert_eq!(op.next_step(), NextStep::DispatchPreparedData);

    // A known failure of part 2: it goes back to pending, part 1 stays sent.
    op = f.step(
        &op,
        C::BeginPartSend {
            index: 2,
            stored: None,
        },
    );
    op = f.step(
        &op,
        C::RetryKnownFailure {
            not_before_ms: 1000,
            code: FailureCode::Network,
        },
    );
    assert_eq!(op.parts[1].phase, PartState::Pending);
    assert_eq!(op.parts[0].phase, PartState::Complete);
    op = f.step(&op, C::ResumeRetry { now_ms: 1000 });
    assert_eq!(op.next_step(), NextStep::DispatchPreparedData);
    op = f.step(&op, C::BeginDataSend);
    assert_eq!(op.next_part().map(|p| p.index), Some(2));

    // An ambiguous part 2, then its receipt (never another part's message).
    op = f.step(
        &op,
        C::BeginPartSend {
            index: 2,
            stored: None,
        },
    );
    op = f.crash_step(&op, C::PartAmbiguous { index: 2 });
    assert_eq!(op.state, OperationState::DataUnknown);
    assert_eq!(op.next_step(), NextStep::ReconcileData);
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::PartConfirmed {
                    index: 2,
                    chat_id: chat,
                    message_id: 501
                }
            )
        )
        .is_err()
    );
    op = f.step(
        &op,
        C::PartConfirmed {
            index: 2,
            chat_id: chat,
            message_id: 502,
        },
    );
    assert_eq!(op.state, OperationState::DataSending);
    op = f.step(
        &op,
        C::BeginPartSend {
            index: 3,
            stored: None,
        },
    );
    op = f.crash_step(
        &op,
        C::PartConfirmed {
            index: 3,
            chat_id: chat,
            message_id: 503,
        },
    );
    assert_eq!(op.state, OperationState::ReadyToCommit);
    let transfer = op.transfer.as_ref().unwrap();
    assert_eq!(transfer.phase, TransferState::Complete);
    assert_eq!(transfer.bytes_done, 223);
    assert_eq!(transfer.final_message_id, None);

    let frozen = reserve(f.conn(), &Keys::default(), vault, time())
        .unwrap()
        .unwrap();
    let event = ValidatedEvent::parse(&frozen.event.unwrap().bytes).unwrap();
    assert_eq!(event.event.mutation.kind(), "file_create_parts");
    let Mutation::FileCreate(FileCreate {
        blob: BlobRef::NewParts(blob),
        ..
    }) = &event.event.mutation
    else {
        panic!("not a file in parts");
    };
    assert_eq!(blob.size.get(), 223);
    assert_eq!(
        blob.parts
            .iter()
            .map(|p| (p.size.get(), p.remote.message_id.get()))
            .collect::<Vec<_>>(),
        [(100, 501), (100, 502), (23, 503)]
    );
    queries::integrity(f.conn()).unwrap();
}

/// After a cancellation nothing else of the upload is sent: a part in
/// flight is still resolved by its receipt, the rest never leave.
#[test]
fn cancelling_a_file_in_parts_resolves_only_the_part_in_flight() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let chat = f.seed.chat_id;
    // Between parts: no remote effect is in doubt.
    let op = f.upload();
    let mut op = f.step(&op, C::BeginPreparation);
    op = f.step(&op, prepared(&f, &[10, 10, 10]));
    op = f.step(&op, C::BeginDataSend);
    op = f.step(
        &op,
        C::BeginPartSend {
            index: 1,
            stored: None,
        },
    );
    op = f.step(
        &op,
        C::PartConfirmed {
            index: 1,
            chat_id: chat,
            message_id: 601,
        },
    );
    op = f.step(&op, C::Cancel);
    assert_eq!(op.state, OperationState::Cancelled);
    assert_eq!(
        op.transfer.as_ref().unwrap().phase,
        TransferState::Cancelled
    );

    // With part 2 in flight: its receipt may still come.
    let op = f.upload();
    let mut op = f.step(&op, C::BeginPreparation);
    op = f.step(&op, prepared(&f, &[10, 10, 10]));
    op = f.step(&op, C::BeginDataSend);
    op = f.step(
        &op,
        C::BeginPartSend {
            index: 1,
            stored: None,
        },
    );
    op = f.step(
        &op,
        C::PartConfirmed {
            index: 1,
            chat_id: chat,
            message_id: 701,
        },
    );
    op = f.step(
        &op,
        C::BeginPartSend {
            index: 2,
            stored: None,
        },
    );
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(&op, C::SendStopped)
        )
        .is_err(),
        "not cancelled"
    );
    op = f.step(&op, C::Cancel);
    assert_eq!(op.transfer.as_ref().unwrap().phase, TransferState::Unknown);
    assert!(
        super::change(
            f.conn(),
            &Keys::default(),
            Fixture::update(
                &op,
                C::BeginPartSend {
                    index: 3,
                    stored: None
                }
            )
        )
        .is_err()
    );
    op = f.step(
        &op,
        C::PartConfirmed {
            index: 2,
            chat_id: chat,
            message_id: 702,
        },
    );
    assert_eq!(op.state, OperationState::Cancelled);
    assert_eq!(
        op.transfer.as_ref().unwrap().phase,
        TransferState::Cancelled
    );
    assert_eq!(op.parts[2].phase, PartState::Pending);
}

#[test]
fn the_reader_lists_new_files_still_uploading_into_a_folder() {
    let mut f = Fixture::new();
    f.directory("A");
    let upload = f.upload();
    let reader = crate::CatalogReader::open(&f.dir.path().join("db.sqlite3")).unwrap();
    let Action::CreateFile { node_id, .. } = upload.intention.command.action else {
        unreachable!()
    };
    let pending = reader
        .pending_uploads(f.seed.vault_id, f.seed.root_id, 10)
        .unwrap();
    assert_eq!(
        pending,
        vec![crate::PendingUpload {
            node_id,
            name: "example.bin".into(),
            size: None,
        }]
    );
    // Not staged yet: the size of the file it comes from.
    std::fs::write(f.dir.path().join("source.bin"), [0u8; 42]).unwrap();
    assert_eq!(
        reader
            .pending_uploads(f.seed.vault_id, f.seed.root_id, 10)
            .unwrap()[0]
            .size,
        Some(42)
    );
    assert!(
        reader
            .pending_uploads(f.seed.vault_id, NodeId::new_random(), 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        reader
            .pending_uploads(f.seed.vault_id, f.seed.root_id, 0)
            .unwrap()
            .is_empty()
    );
    f.step(&upload, OperationChange::Cancel);
    assert!(
        reader
            .pending_uploads(f.seed.vault_id, f.seed.root_id, 10)
            .unwrap()
            .is_empty()
    );
}

/// A paused send goes back to be sent, with the parts already confirmed.
#[test]
fn a_held_send_is_sent_again_from_the_part_in_flight() {
    use OperationChange as C;
    let mut f = Fixture::new();
    let op = f.upload();
    let op = f.step(&op, C::BeginPreparation);
    let mut op = f.step(&op, prepared(&f, &[10, 10]));
    let refused = |f: &mut Fixture, op: &OperationSnapshot| {
        let update = Fixture::update(op, C::SendHeld);
        super::change(f.conn(), &Keys::default(), update).is_err()
    };
    assert!(op.can_be_held() && refused(&mut f, &op), "nothing is sent");
    op = f.step(&op, C::BeginDataSend);
    let begin = |index| C::BeginPartSend {
        index,
        stored: None,
    };
    op = f.step(&op, begin(1));
    let chat_id = f.seed.chat_id;
    op = f.step(
        &op,
        C::PartConfirmed {
            index: 1,
            chat_id,
            message_id: 601,
        },
    );
    op = f.step(&op, begin(2));
    assert!(op.sends_data() && !op.can_be_held());
    let attempts = op.attempts;
    op = f.step(&op, C::SendHeld);
    assert!(op.can_be_held() && op.attempts <= attempts);
    let phases: Vec<_> = op.parts.iter().map(|part| part.phase).collect();
    assert_eq!(phases, [PartState::Complete, PartState::Pending]);
    assert_eq!(op.next_step(), NextStep::DispatchPreparedData);
    op = f.step(&op, C::BeginDataSend);
    op = f.step(&op, begin(2));
    op = f.step(
        &op,
        C::PartConfirmed {
            index: 2,
            chat_id,
            message_id: 602,
        },
    );
    assert_eq!(op.state, OperationState::ReadyToCommit);
}
