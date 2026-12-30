#[path = "support/fake.rs"]
mod fake;

#[path = "support/upload_flow.rs"]
mod upload_flow;

#[path = "support/scheduler_flow.rs"]
mod scheduler_flow;

#[path = "support/download_flow.rs"]
mod download_flow;

#[path = "support/usecases_flow.rs"]
mod usecases_flow;

#[path = "support/tree_model.rs"]
mod tree_model;

#[path = "support/export_flow.rs"]
mod export_flow;

#[path = "support/import_flow.rs"]
mod import_flow;

#[path = "support/history_flow.rs"]
mod history_flow;

#[path = "support/checkpoint_flow.rs"]
mod checkpoint_flow;

#[path = "support/sync_flow.rs"]
mod sync_flow;

#[path = "support/reconcile_flow.rs"]
mod reconcile_flow;

#[path = "support/checks_flow.rs"]
mod checks_flow;

#[path = "support/versions_flow.rs"]
mod versions_flow;

#[path = "support/compat_flow.rs"]
mod compat_flow;

#[path = "support/crash_flow.rs"]
mod crash_flow;

use fake::{Clock, Fake, Mode};
use gramvault_app::{
    committer::{CommitStep, Committer, EventDocument, EventTransport, SendOutcome},
    remote::{Document, DocumentSource, RemoteBackend, RemoteError, RemoteUpdate},
    transfers::{MissingEvents, Stager, UploadService},
};
use gramvault_catalog::{
    Catalog, CatalogOptions, VaultSeed,
    apply::{ApplyOutcome, ConfirmedEvent},
    outbox::{
        DataPlan, FailureCode, Intention, NextStep, OperationChange, OperationSnapshot,
        OperationState, OperationUpdate,
    },
};
use gramvault_domain::{
    BlobId, EventId, Hash256, LogicalName, NodeId, OperationId, VaultId, VaultPolicy, VersionId,
    WriterId,
    commands::{Action, Command},
    errors::ReadOnlyReason,
};
use gramvault_platform::lock::WriterLock;
use gramvault_protocol::{
    caption::Marker,
    checkpoint::{CheckpointAssembler, ValidatedCheckpointRoot},
    limits::CheckpointBudget,
    scalars::{ChatId, RemoteLocator, Timestamp, WireInt},
    wire::{BlobRef, DirCreate, Event, FileCreate, Mutation, NewBlob, ValidatedEvent},
};
use rusqlite::{Connection, types::Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const FILE: &[u8] = b"synthetic content for recovery\n";

fn time() -> Timestamp {
    Timestamp::parse("2026-11-07T10:00:00Z").unwrap()
}

fn uuid(index: u128) -> Uuid {
    Uuid::from_u128(0x8ab1_002e_ae76_4c00_9000_0000_0000_0000 + index)
}

fn file_hash() -> Hash256 {
    Hash256::from_bytes(Sha256::digest(FILE).into())
}

/// The directory of a fixture: removed by the process that made it, not by
/// one that only works in it (#125).
struct Home {
    path: PathBuf,
    _owner: Option<tempfile::TempDir>,
}

impl Home {
    fn path(&self) -> &Path {
        &self.path
    }
}

struct Rig {
    dir: Home,
    catalog: Catalog,
    seed: VaultSeed,
    clock: Clock,
    fake: Fake,
}

impl Rig {
    async fn new() -> Self {
        Self::with_recipient(None).await
    }

    async fn with_recipient(recipient_sha256: Option<Hash256>) -> Self {
        let owner = tempfile::tempdir().unwrap();
        let mut rig = Self::attach(Home {
            path: owner.path().to_path_buf(),
            _owner: Some(owner),
        });
        rig.seed.recipient_sha256 = recipient_sha256;
        rig.catalog
            .handle()
            .create_local_vault(rig.seed.clone())
            .await
            .unwrap();
        rig
    }

    /// Opens what `dir` holds, as a process starting there would.
    fn attach(dir: Home) -> Self {
        let catalog = Self::open_catalog(dir.path());
        let clock = Clock::default();
        let fake = Fake::open(dir.path().join("remote.json"), clock.clone());
        let seed = VaultSeed {
            vault_id: VaultId::from_uuid(uuid(1)).unwrap(),
            account_id: 1,
            chat_id: -100123,
            root_id: NodeId::from_uuid(uuid(2)).unwrap(),
            writer_id: WriterId::from_uuid(uuid(3)).unwrap(),
            genesis_hash: Hash256::from_bytes([1; 32]),
            policy: VaultPolicy::default(),
            recipient_sha256: None,
        };
        Self {
            dir,
            catalog,
            seed,
            clock,
            fake,
        }
    }

    /// Closes everything and leaves the directory to another process.
    fn leave(self) -> Home {
        self.catalog.close().unwrap();
        self.dir
    }

    fn open_catalog(dir: &Path) -> Catalog {
        Catalog::open_with_guard(
            CatalogOptions::new(dir.join("catalog.sqlite3"), dir.join("backups")),
            WriterLock::acquire(dir).unwrap(),
        )
        .unwrap()
    }

    fn reopen(self) -> Self {
        let Self {
            dir,
            catalog,
            seed,
            clock,
            fake,
        } = self;
        catalog.close().unwrap();
        drop(fake);
        let catalog = Self::open_catalog(dir.path());
        let fake = Fake::open(dir.path().join("remote.json"), clock.clone());
        Self {
            dir,
            catalog,
            seed,
            clock,
            fake,
        }
    }

    fn chat(&self) -> ChatId {
        ChatId::new(self.seed.chat_id).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn committer(&self) -> Committer {
        Committer::new(self.catalog.handle(), self.seed.vault_id)
    }

    async fn operation(&self, id: OperationId) -> OperationSnapshot {
        self.catalog
            .handle()
            .operation(self.seed.vault_id, id)
            .await
            .unwrap()
    }

    async fn change(&self, id: OperationId, change: OperationChange) -> OperationSnapshot {
        let op = self.operation(id).await;
        self.catalog
            .handle()
            .update_operation(OperationUpdate {
                vault_id: self.seed.vault_id,
                operation_id: id,
                expected_revision: op.revision,
                change,
            })
            .await
            .unwrap()
    }

    async fn enqueue(&self, id: OperationId, action: Action, data: DataPlan) {
        self.catalog
            .handle()
            .enqueue(
                Intention::new(
                    Command {
                        operation_id: id,
                        vault_id: self.seed.vault_id,
                        action,
                    },
                    data,
                ),
                time(),
            )
            .await
            .unwrap();
    }

    async fn ready_directory(&self) -> OperationId {
        let id = OperationId::from_uuid(uuid(4)).unwrap();
        self.enqueue(
            id,
            Action::CreateDirectory {
                node_id: NodeId::from_uuid(uuid(5)).unwrap(),
                parent_id: self.seed.root_id,
                name: LogicalName::new("dir").unwrap(),
            },
            DataPlan::None,
        )
        .await;
        self.change(id, OperationChange::MetadataReady).await;
        id
    }

    async fn control(&self, caption: String, bytes: Vec<u8>) -> SendOutcome {
        self.fake
            .send_document(Document {
                chat: self.chat(),
                caption,
                source: DocumentSource::Control(bytes),
                name: None,
                whole: None,
            })
            .await
    }

    async fn bytes(&self, locator: RemoteLocator) -> Vec<u8> {
        read_remote(&self.fake, self.path("read-back"), locator).await
    }

    async fn receipt(&self, remote: RemoteLocator) -> ConfirmedEvent {
        let message = self.fake.fetch_message(remote).await.unwrap();
        let bytes = self.bytes(remote).await;
        let event = ValidatedEvent::parse(&bytes).unwrap();
        assert_eq!(message.caption, marker(&event.event));
        ConfirmedEvent { remote, bytes }
    }

    fn snapshot(&self) -> Vec<Vec<Vec<Value>>> {
        let conn = Connection::open_with_flags(
            self.path("catalog.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        [
            "SELECT node_id,parent_id,kind,name,name_key,revision,current_version_id,deleted_at FROM nodes ORDER BY node_id",
            "SELECT version_id,node_id,blob_id,created_at FROM versions ORDER BY version_id",
            "SELECT blob_id,sha256,size FROM blobs ORDER BY blob_id",
            "SELECT blob_id,chat_id,message_id FROM remote_objects ORDER BY blob_id,chat_id,message_id",
            "SELECT head_seq,head_hash FROM vaults ORDER BY vault_id",
            "SELECT * FROM applied_events ORDER BY seq",
        ].into_iter().map(|sql| {
            let mut statement = conn.prepare(sql).unwrap();
            let columns = statement.column_count();
            statement.query_map([], |row| (0..columns).map(|column| row.get(column)).collect()).unwrap()
                .collect::<Result<_, _>>().unwrap()
        }).collect()
    }

    fn sql(&self, sql: &str) {
        Connection::open(self.path("catalog.sqlite3"))
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }
}

async fn read_remote(fake: &Fake, path: PathBuf, locator: RemoteLocator) -> Vec<u8> {
    let message = fake.fetch_message(locator).await.unwrap();
    fake.download_document(locator, path.clone(), message.size)
        .await
        .unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();
    bytes
}

fn marker(event: &Event) -> String {
    Marker::Event {
        vault_id: event.vault_id,
        operation_id: event.operation_id,
        seq: event.seq,
    }
    .to_string()
}

fn confirmed(outcome: SendOutcome) -> RemoteLocator {
    match outcome {
        SendOutcome::Confirmed(locator) => locator,
        _ => panic!("expected final locator"),
    }
}

fn pending(outcome: SendOutcome) -> i64 {
    match outcome {
        SendOutcome::Pending {
            temporary_message_id,
        } => temporary_message_id,
        _ => panic!("expected temporary ID"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    None,
    AfterStaging,
    BeforeSend,
    AfterSend,
    AfterConfirmation,
    BeforeCommit,
    AfterCommit,
}

async fn file_scenario(cut: Cut) -> Vec<Vec<Vec<Value>>> {
    let mut rig = Rig::new().await;
    let id = OperationId::from_uuid(uuid(4)).unwrap();
    let node_id = NodeId::from_uuid(uuid(5)).unwrap();
    let version_id = VersionId::from_uuid(uuid(6)).unwrap();
    let blob_id = BlobId::from_uuid(uuid(7)).unwrap();
    let name = LogicalName::new("fixture.txt").unwrap();
    let source = rig.path("original");
    let staging = rig.path("staging");
    fs::write(&source, FILE).unwrap();
    rig.enqueue(
        id,
        Action::CreateFile {
            node_id,
            parent_id: rig.seed.root_id,
            name: name.clone(),
            version_id,
            blob_id,
        },
        DataPlan::Upload {
            source: source.clone(),
        },
    )
    .await;
    rig.change(id, OperationChange::BeginPreparation).await;
    fs::copy(source, &staging).unwrap();
    if cut == Cut::AfterStaging {
        rig = rig.reopen();
        assert_eq!(rig.operation(id).await.next_step(), NextStep::PrepareData);
        assert_eq!(fs::read(&staging).unwrap(), FILE);
    }
    rig.change(
        id,
        OperationChange::DataPrepared {
            staging_path: staging.clone(),
            size: FILE.len() as u64,
            sha256: file_hash(),
            stored: None,
        },
    )
    .await;
    if cut == Cut::BeforeSend {
        rig = rig.reopen();
        assert_eq!(
            rig.operation(id).await.next_step(),
            NextStep::DispatchPreparedData
        );
        assert_eq!(rig.fake.requests(), 0);
    }
    rig.change(id, OperationChange::BeginDataSend).await;
    rig.fake.script([Mode::Pending]);
    let temp_id = pending(
        rig.fake
            .send_document(Document {
                chat: rig.chat(),
                caption: "fixture data".into(),
                source: DocumentSource::StagedFile(staging),
                name: None,
                whole: None,
            })
            .await,
    );
    if cut == Cut::AfterSend {
        // Cut before persisting the returned temporary ID in SQLite.
        rig = rig.reopen();
        assert_eq!(rig.operation(id).await.next_step(), NextStep::ReconcileData);
        assert!(
            rig.operation(id)
                .await
                .transfer
                .unwrap()
                .temporary_message_id
                .is_none()
        );
    } else {
        rig.change(
            id,
            OperationChange::DataPending {
                temporary_message_id: temp_id,
            },
        )
        .await;
    }
    let data = rig.fake.finish(temp_id).unwrap();
    let updates = rig.fake.observe_updates(0, 1).await.unwrap();
    assert!(
        matches!(&updates[..], [RemoteUpdate::Confirmed { message, .. }] if message.locator == data)
    );
    rig.change(
        id,
        OperationChange::DataConfirmed {
            chat_id: data.chat_id.get(),
            message_id: data.message_id.get(),
        },
    )
    .await;
    // Same frozen event bytes in every scenario, including the baseline.
    let event = Event {
        vault_id: rig.seed.vault_id.into(),
        writer_id: rig.seed.writer_id.into(),
        seq: WireInt::new(1).unwrap(),
        event_id: EventId::from_uuid(uuid(8)).unwrap().into(),
        operation_id: id.into(),
        prev_event_hash: rig.seed.genesis_hash.into(),
        created_at: time(),
        mutation: Mutation::FileCreate(FileCreate {
            node_id: node_id.into(),
            parent_id: rig.seed.root_id.into(),
            name: name.into(),
            version_id: version_id.into(),
            blob: BlobRef::New(NewBlob {
                blob_id: blob_id.into(),
                size: WireInt::new(FILE.len() as u64).unwrap(),
                sha256: file_hash().into(),
                stored: None,
                remote: data,
            }),
        }),
    }
    .encode()
    .unwrap();
    rig.change(id, OperationChange::FreezeEvent { bytes: event.bytes })
        .await;
    if cut == Cut::None {
        assert_eq!(
            rig.committer()
                .advance(time(), rig.clock.now(), &rig.fake)
                .await
                .unwrap(),
            CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
        );
    } else {
        rig.fake.script([Mode::Lost]);
        assert_eq!(
            rig.committer()
                .advance(time(), rig.clock.now(), &rig.fake)
                .await
                .unwrap(),
            CommitStep::Reconcile(id)
        );
        if cut == Cut::AfterConfirmation {
            rig = rig.reopen();
            assert_eq!(
                rig.operation(id).await.next_step(),
                NextStep::ReconcileEvent
            );
            assert_eq!(
                rig.committer()
                    .advance(time(), rig.clock.now(), &rig.fake)
                    .await
                    .unwrap(),
                CommitStep::Reconcile(id)
            );
        }
        let remote = rig.fake.history_page(rig.chat(), None, 1).await.unwrap()[0].locator;
        if cut == Cut::BeforeCommit {
            let before = rig.snapshot();
            rig.sql("CREATE TRIGGER cut_commit BEFORE UPDATE OF head_seq ON vaults BEGIN SELECT RAISE(ABORT, 'test cut'); END");
            assert!(
                rig.committer()
                    .confirm(rig.receipt(remote).await)
                    .await
                    .is_err()
            );
            rig = rig.reopen();
            assert_eq!(rig.snapshot(), before);
            assert_eq!(rig.operation(id).await.state, OperationState::EventUnknown);
            rig.sql("DROP TRIGGER cut_commit");
        }
        assert_eq!(
            rig.committer()
                .confirm(rig.receipt(remote).await)
                .await
                .unwrap(),
            ApplyOutcome::Applied { seq: 1 }
        );
        if cut == Cut::AfterCommit {
            rig = rig.reopen();
            assert_eq!(
                rig.committer()
                    .confirm(rig.receipt(remote).await)
                    .await
                    .unwrap(),
                ApplyOutcome::AlreadyApplied { seq: 1 }
            );
        }
    }
    rig = rig.reopen();
    assert_eq!(rig.operation(id).await.state, OperationState::Complete);
    assert_eq!(rig.fake.requests(), 2);
    assert_eq!(rig.bytes(data).await, FILE);
    let snapshot = rig.snapshot();
    assert_eq!(
        snapshot.iter().map(Vec::len).collect::<Vec<_>>(),
        [2, 1, 1, 1, 1, 1]
    );
    snapshot
}

#[tokio::test]
async fn recovery_at_each_cut_matches_uninterrupted_catalog() {
    let baseline = file_scenario(Cut::None).await;
    for cut in [
        Cut::AfterStaging,
        Cut::BeforeSend,
        Cut::AfterSend,
        Cut::AfterConfirmation,
        Cut::BeforeCommit,
        Cut::AfterCommit,
    ] {
        assert_eq!(
            file_scenario(cut).await,
            baseline,
            "semantic state diverged at {cut:?}"
        );
    }
}

/// The first directory's event as a process that ends before sending it
/// leaves it: recorded as being sent, with its exact bytes.
async fn event_never_sent(rig: &Rig) -> (OperationId, Vec<u8>) {
    let id = rig.ready_directory().await;
    rig.catalog
        .handle()
        .reserve_event(rig.seed.vault_id, time())
        .await
        .unwrap()
        .unwrap();
    let mut op = rig.change(id, OperationChange::BeginEventSend).await;
    (id, op.event.take().unwrap().bytes)
}

/// What the queue does at each round: a step of the committer, and a search
/// on the channel when the step asks for one.
async fn rounds(rig: &Rig, missing: MissingEvents) {
    let staging = rig.path("staging");
    fs::create_dir_all(&staging).unwrap();
    let uploads = UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(staging, 1 << 20, 0, 1 << 20).unwrap(),
    )
    .with_missing_events(missing);
    for _ in 0..10 {
        rig.clock.advance_to(rig.clock.now() + 600_000);
        let step = rig
            .committer()
            .advance(time(), rig.clock.now(), &rig.fake)
            .await
            .unwrap();
        if let CommitStep::Reconcile(id) = step {
            uploads.reconcile_event(id, &rig.fake).await.unwrap();
        }
    }
}

fn no_wait() -> MissingEvents {
    MissingEvents::waiting(Duration::ZERO)
}

/// The process ends after the event is recorded as being sent and before the
/// transport has it. The change must still reach the channel, and the one
/// queued after it must not wait for ever.
#[tokio::test]
async fn an_event_that_never_left_is_sent_after_a_restart() {
    let rig = Rig::new().await;
    let (first, _) = event_never_sent(&rig).await;

    let rig = rig.reopen();
    assert_eq!(rig.fake.requests(), 0, "nothing reached the transport");
    let second = OperationId::from_uuid(uuid(6)).unwrap();
    rig.enqueue(
        second,
        Action::CreateDirectory {
            node_id: NodeId::from_uuid(uuid(7)).unwrap(),
            parent_id: rig.seed.root_id,
            name: LogicalName::new("later").unwrap(),
        },
        DataPlan::None,
    )
    .await;
    rig.change(second, OperationChange::MetadataReady).await;

    rounds(&rig, no_wait()).await;

    assert_eq!(
        (
            rig.operation(first).await.state,
            rig.operation(second).await.state,
            rig.fake.requests(),
        ),
        (OperationState::Complete, OperationState::Complete, 2),
        "(first change, later change, events sent)"
    );
}

#[tokio::test]
async fn a_missing_event_is_not_sent_again_before_the_wait() {
    let rig = Rig::new().await;
    let (id, _) = event_never_sent(&rig).await;
    let rig = rig.reopen();
    rounds(&rig, MissingEvents::default()).await;
    assert_eq!(rig.fake.requests(), 0);
    assert_eq!(rig.operation(id).await.state, OperationState::EventSending);
}

/// Telegram had the first one after all: both arrive, and count once.
#[tokio::test]
async fn an_event_sent_twice_is_applied_once() {
    let rig = Rig::new().await;
    let (id, bytes) = event_never_sent(&rig).await;
    let event = ValidatedEvent::parse(&bytes).unwrap().event;
    rig.fake.script([Mode::Pending]);
    // The answer is lost with the process: no message id is recorded.
    let held = pending(rig.control(marker(&event), bytes).await);

    let rig = rig.reopen();
    rounds(&rig, no_wait()).await;
    assert_eq!(rig.operation(id).await.state, OperationState::Complete);
    let applied = rig.snapshot();

    let late = rig.fake.finish(held).unwrap();
    assert_eq!(
        rig.committer()
            .confirm(rig.receipt(late).await)
            .await
            .unwrap(),
        ApplyOutcome::AlreadyApplied { seq: 1 }
    );
    assert_eq!(rig.snapshot(), applied);
}

/// Another PC took the number: the channel is to be read, not written to.
#[tokio::test]
async fn an_event_whose_number_is_taken_is_not_sent_again() {
    let rig = Rig::new().await;
    let (id, _) = event_never_sent(&rig).await;
    let other = directory_event(&rig, 1, rig.seed.genesis_hash, "from the other PC");
    publish_event(&rig, &other).await;
    let rig = rig.reopen();
    let requests = rig.fake.requests();
    rounds(&rig, no_wait()).await;
    assert_eq!(rig.fake.requests(), requests);
    assert_eq!(rig.operation(id).await.state, OperationState::EventSending);
}

/// With a message id Telegram has the event, and sends it on its own.
#[tokio::test]
async fn an_event_telegram_holds_is_not_sent_again() {
    let rig = Rig::new().await;
    let (id, _) = event_never_sent(&rig).await;
    rig.change(
        id,
        OperationChange::EventPending {
            temporary_message_id: -5,
        },
    )
    .await;
    let rig = rig.reopen();
    rounds(&rig, no_wait()).await;
    assert_eq!(rig.fake.requests(), 0);
    assert_eq!(rig.operation(id).await.state, OperationState::EventSending);
}

struct ReceiveFirst<'a>(&'a Rig);

impl EventTransport for ReceiveFirst<'_> {
    async fn send_event(&self, event: EventDocument) -> SendOutcome {
        let rig = self.0;
        let outcome = rig.fake.send_event(event).await;
        let updates = rig.fake.observe_updates(0, 1).await.unwrap();
        let [RemoteUpdate::Confirmed { message, .. }] = updates.as_slice() else {
            panic!("expected server update before RPC response");
        };
        assert_eq!(
            rig.committer()
                .confirm(rig.receipt(message.locator).await)
                .await
                .unwrap(),
            ApplyOutcome::Applied { seq: 1 }
        );
        outcome
    }
}

#[tokio::test]
async fn early_update_survives_late_pending_rpc_response() {
    let rig = Rig::new().await;
    let id = rig.ready_directory().await;
    rig.fake.script([Mode::Early]);
    assert_eq!(
        rig.committer()
            .advance(time(), rig.clock.now(), &ReceiveFirst(&rig))
            .await
            .unwrap(),
        CommitStep::Received(ApplyOutcome::AlreadyApplied { seq: 1 })
    );
    let rig = rig.reopen();
    assert_eq!(rig.operation(id).await.state, OperationState::Complete);
    assert_eq!(rig.fake.requests(), 1);
}

#[tokio::test]
async fn virtual_wait_then_timeout_is_reconciled_after_delayed_publication() {
    let rig = Rig::new().await;
    let id = rig.ready_directory().await;
    rig.fake.script([Mode::WaitUntil(200), Mode::Timeout]);
    let deferred = CommitStep::Deferred {
        operation: id,
        until_ms: 200,
    };
    assert_eq!(
        rig.committer()
            .advance(time(), rig.clock.now(), &rig.fake)
            .await
            .unwrap(),
        deferred
    );
    let rig = rig.reopen();
    rig.clock.advance_to(199);
    assert_eq!(
        rig.committer()
            .advance(time(), rig.clock.now(), &rig.fake)
            .await
            .unwrap(),
        deferred
    );
    assert_eq!(rig.fake.requests(), 1);
    rig.clock.advance_to(200);
    assert_eq!(
        rig.committer()
            .advance(time(), rig.clock.now(), &rig.fake)
            .await
            .unwrap(),
        CommitStep::Reconcile(id)
    );
    let rig = rig.reopen();
    assert!(
        rig.fake
            .history_page(rig.chat(), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let locator = rig.fake.finish(-2).unwrap();
    assert_eq!(
        rig.committer()
            .confirm(rig.receipt(locator).await)
            .await
            .unwrap(),
        ApplyOutcome::Applied { seq: 1 }
    );
    assert_eq!(rig.fake.requests(), 2);
}

#[tokio::test]
async fn pending_cancel_permission_failure_and_remote_deletion_are_distinct() {
    let rig = Rig::new().await;
    rig.fake.script([Mode::Pending]);
    let temp_id = pending(rig.control("pending".into(), FILE.to_vec()).await);
    let rig = rig.reopen();
    // The id of a document that is not the one meant stops nothing.
    assert!(!rig.fake.cancel(rig.chat(), temp_id, "other").await.unwrap());
    assert!(
        rig.fake
            .cancel(rig.chat(), temp_id, "pending")
            .await
            .unwrap()
    );
    let rig = rig.reopen();
    assert!(
        !rig.fake
            .cancel(rig.chat(), temp_id, "pending")
            .await
            .unwrap()
    );
    assert!(rig.fake.finish(temp_id).is_none());
    let locator = confirmed(rig.control("data".into(), FILE.to_vec()).await);
    assert_eq!(
        rig.fake
            .download_document(locator, rig.path("too-small"), 1)
            .await,
        Err(RemoteError::Budget)
    );
    assert!(!rig.path("too-small").exists());
    rig.fake.deny(true);
    assert_eq!(
        rig.fake.fetch_message(locator).await,
        Err(RemoteError::Denied)
    );
    assert!(matches!(
        rig.control("denied".into(), FILE.to_vec()).await,
        SendOutcome::KnownFailure {
            code: FailureCode::Permissions,
            ..
        }
    ));
    rig.fake.deny(false);
    rig.fake.delete(locator);
    let rig = rig.reopen();
    assert_eq!(
        rig.fake.fetch_message(locator).await,
        Err(RemoteError::Missing)
    );
    assert_eq!(
        rig.fake.observe_updates(1, 1).await.unwrap(),
        [RemoteUpdate::Deleted(locator)]
    );
    assert!(
        rig.fake
            .history_page(rig.chat(), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

fn directory_event(rig: &Rig, seq: u64, previous: Hash256, name: &str) -> Event {
    let offset = u128::from(seq) * 10;
    Event {
        vault_id: rig.seed.vault_id.into(),
        writer_id: rig.seed.writer_id.into(),
        seq: WireInt::new(seq).unwrap(),
        event_id: EventId::from_uuid(uuid(offset)).unwrap().into(),
        operation_id: OperationId::from_uuid(uuid(offset + 1)).unwrap().into(),
        prev_event_hash: previous.into(),
        created_at: time(),
        mutation: Mutation::DirCreate(DirCreate {
            node_id: NodeId::from_uuid(uuid(offset + 2)).unwrap().into(),
            parent_id: rig.seed.root_id.into(),
            name: LogicalName::new(name).unwrap().into(),
        }),
    }
}

async fn publish_event(rig: &Rig, event: &Event) -> RemoteLocator {
    confirmed(
        rig.control(marker(event), event.encode().unwrap().bytes)
            .await,
    )
}

#[tokio::test]
async fn newest_first_history_waits_for_gap_ignores_duplicate_and_sets_a_later_sibling_aside() {
    let rig = Rig::new().await;
    let first = directory_event(&rig, 1, rig.seed.genesis_hash, "one");
    let previous = first.encode().unwrap().event_hash.into();
    let second = directory_event(&rig, 2, previous, "two");
    let first_remote = publish_event(&rig, &first).await;
    rig.fake.script([Mode::Duplicate]);
    let second_remote = publish_event(&rig, &second).await;
    let newest = rig.fake.history_page(rig.chat(), None, 2).await.unwrap();
    assert_ne!(newest[0].locator, second_remote);
    assert_eq!(newest[1].locator, second_remote);
    assert!(matches!(
        rig.committer()
            .confirm(rig.receipt(second_remote).await)
            .await
            .unwrap(),
        ApplyOutcome::WaitingForGap {
            expected: 1,
            received: 2,
            buffered: true
        }
    ));
    let rig = rig.reopen();
    assert_eq!(
        rig.catalog
            .handle()
            .vault(rig.seed.vault_id)
            .await
            .unwrap()
            .head_seq,
        0
    );
    let older = rig
        .fake
        .history_page(rig.chat(), Some(second_remote.message_id), 1)
        .await
        .unwrap();
    assert_eq!(older[0].locator, first_remote);
    assert_eq!(
        rig.committer()
            .confirm(rig.receipt(first_remote).await)
            .await
            .unwrap(),
        ApplyOutcome::Applied { seq: 1 }
    );
    rig.catalog
        .handle()
        .resume_replay(rig.seed.vault_id)
        .await
        .unwrap();
    assert_eq!(
        rig.committer()
            .confirm(rig.receipt(newest[0].locator).await)
            .await
            .unwrap(),
        ApplyOutcome::AlreadyApplied { seq: 2 }
    );
    let before = rig.snapshot();
    assert_eq!(before[0].len(), 3);
    assert_eq!(before[5].len(), 2);
    // A sibling of seq 2 that reached the channel later loses the fork
    // (STORAGE-03): set aside, nothing changes and the vault stays writable.
    let changed = directory_event(&rig, 2, previous, "changed");
    let conflicting_remote = publish_event(&rig, &changed).await;
    assert_eq!(
        rig.committer()
            .confirm(rig.receipt(conflicting_remote).await)
            .await
            .unwrap(),
        ApplyOutcome::SetAside { seq: 2 }
    );
    // Read again, it stays aside.
    assert_eq!(
        rig.committer()
            .confirm(rig.receipt(conflicting_remote).await)
            .await
            .unwrap(),
        ApplyOutcome::SetAside { seq: 2 }
    );
    let rig = rig.reopen();
    assert_eq!(
        rig.catalog
            .handle()
            .vault(rig.seed.vault_id)
            .await
            .unwrap()
            .read_only,
        None
    );
    assert!(
        !rig.catalog
            .handle()
            .fork_lost(rig.seed.vault_id)
            .await
            .unwrap()
    );
    assert_eq!(rig.snapshot(), before);
}

#[tokio::test]
async fn interrupted_checkpoint_is_discoverable_only_after_root_publication() {
    let rig = Rig::new().await;
    let mut root = ValidatedCheckpointRoot::parse(include_bytes!(
        "../../../tests/fixtures/protocol/v1/valid/checkpoint-root.json"
    ))
    .unwrap()
    .root;
    let parts = [
        include_bytes!("../../../tests/fixtures/protocol/v1/valid/checkpoint-part-0.jsonl")
            .as_slice(),
        include_bytes!("../../../tests/fixtures/protocol/v1/valid/checkpoint-part-1.jsonl")
            .as_slice(),
    ];
    let part_marker = |index| {
        Marker::CheckpointPart {
            vault_id: root.vault_id,
            checkpoint_id: root.checkpoint_id,
            part: WireInt::new(index).unwrap(),
        }
        .to_string()
    };
    let root_marker = Marker::Checkpoint {
        vault_id: root.vault_id,
        checkpoint_id: root.checkpoint_id,
    }
    .to_string();
    let first_marker = part_marker(0);
    let second_marker = part_marker(1);
    let baseline = rig.snapshot();
    rig.control(first_marker.clone(), parts[0].to_vec()).await;
    let rig = rig.reopen();
    let history = rig.fake.history_page(rig.chat(), None, 10).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].caption, first_marker);
    assert_eq!(rig.bytes(history[0].locator).await, parts[0]);
    assert_eq!(rig.snapshot(), baseline);
    root.parts[0].remote = history[0].locator;
    root.parts[1].remote = confirmed(rig.control(second_marker, parts[1].to_vec()).await);
    let remote = confirmed(
        rig.control(root_marker.clone(), root.encode().unwrap().bytes)
            .await,
    );
    let rig = rig.reopen();
    let root_message = &rig.fake.history_page(rig.chat(), None, 1).await.unwrap()[0];
    assert_eq!(root_message.locator, remote);
    assert_eq!(root_message.caption, root_marker);
    let recovered = ValidatedCheckpointRoot::parse(&rig.bytes(remote).await).unwrap();
    let budget = CheckpointBudget::default();
    let mut assembler = CheckpointAssembler::new(&recovered, &budget).unwrap();
    for (part, expected) in recovered.root.parts.iter().zip(parts) {
        let bytes = rig.bytes(part.remote).await;
        assert_eq!(bytes, expected);
        let mut reader = assembler.begin_part(bytes.as_slice()).unwrap();
        while let Some(record) = reader.next_record().unwrap() {
            assembler.observe(&record).unwrap();
        }
        assembler.end_part(reader).unwrap();
    }
    assembler.finish().unwrap();
    assert_eq!(rig.snapshot(), baseline);
    assert_eq!(rig.fake.requests(), 3);
}
