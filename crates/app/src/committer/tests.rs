use super::*;
use gramvault_catalog::{
    Catalog, CatalogOptions, VaultSeed,
    outbox::{DataPlan, Intention, OperationState},
};
use gramvault_domain::{
    Hash256, LogicalName, NodeId, VaultPolicy, WriterId,
    commands::{Action, Command},
};
use gramvault_platform::lock::WriterLock;
use std::{collections::VecDeque, sync::Mutex};

struct Fixture {
    catalog: Catalog,
    seed: VaultSeed,
    _dir: tempfile::TempDir,
}
impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::open_with_guard(
            CatalogOptions::new(
                dir.path().join("catalog.sqlite3"),
                dir.path().join("backups"),
            ),
            WriterLock::acquire(dir.path()).unwrap(),
        )
        .unwrap();
        let seed = VaultSeed {
            vault_id: VaultId::new_random(),
            account_id: 1,
            chat_id: -100123,
            root_id: NodeId::new_random(),
            writer_id: WriterId::new_random(),
            genesis_hash: Hash256::from_bytes([1; 32]),
            policy: VaultPolicy::default(),
            recipient_sha256: None,
        };
        catalog
            .handle()
            .create_local_vault(seed.clone())
            .await
            .unwrap();
        Self {
            catalog,
            seed,
            _dir: dir,
        }
    }
    fn committer(&self) -> Committer {
        Committer::new(self.catalog.handle(), self.seed.vault_id)
    }
    fn remote(&self, id: i64) -> RemoteLocator {
        RemoteLocator {
            chat_id: ChatId::new(self.seed.chat_id).unwrap(),
            message_id: MessageId::new(id).unwrap(),
        }
    }
    async fn ready(&self, name: &str) -> (OperationId, NodeId) {
        let operation_id = OperationId::new_random();
        let node_id = NodeId::new_random();
        let vault_id = self.seed.vault_id;
        let intention = Intention::new(
            Command {
                operation_id,
                vault_id,
                action: Action::CreateDirectory {
                    node_id,
                    parent_id: self.seed.root_id,
                    name: LogicalName::new(name).unwrap(),
                },
            },
            DataPlan::None,
        );
        let h = self.catalog.handle();
        let op = h.enqueue(intention, time()).await.unwrap();
        h.update_operation(OperationUpdate {
            vault_id,
            operation_id,
            expected_revision: op.revision,
            change: OperationChange::MetadataReady,
        })
        .await
        .unwrap();
        (operation_id, node_id)
    }
}
fn time() -> Timestamp {
    Timestamp::parse("2026-11-07T10:00:00Z").unwrap()
}

struct Script {
    outcomes: Mutex<VecDeque<SendOutcome>>,
    sent: Mutex<Vec<EventDocument>>,
}
impl Script {
    fn new(outcomes: impl IntoIterator<Item = SendOutcome>) -> Self {
        Self {
            outcomes: Mutex::new(outcomes.into_iter().collect()),
            sent: Mutex::new(Vec::new()),
        }
    }
}
impl EventTransport for Script {
    async fn send_event(&self, doc: EventDocument) -> SendOutcome {
        self.sent.lock().unwrap().push(doc);
        self.outcomes
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected send")
    }
}

#[tokio::test]
async fn known_failure_retries_the_identical_document_only_after_due_time() {
    let f = Fixture::new().await;
    let (id, node) = f.ready("one").await;
    let script = Script::new([
        SendOutcome::KnownFailure {
            retry_at_ms: 200,
            code: FailureCode::RateLimited,
        },
        SendOutcome::Confirmed(f.remote(100)),
    ]);
    let c = f.committer();
    let deferred = CommitStep::Deferred {
        operation: id,
        until_ms: 200,
    };
    assert_eq!(c.advance(time(), 100, &script).await.unwrap(), deferred);
    assert_eq!(c.advance(time(), 199, &script).await.unwrap(), deferred);
    assert_eq!(script.sent.lock().unwrap().len(), 1);
    assert_eq!(
        c.advance(time(), 200, &script).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
    );
    let h = f.catalog.handle();
    assert!(h.node(f.seed.vault_id, node).await.unwrap().is_some());
    let done = h.operation(f.seed.vault_id, id).await.unwrap();
    assert_eq!(done.state, OperationState::Complete);
    assert_eq!(done.attempts, 2);
    let sent = script.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].bytes, sent[1].bytes);
    assert_eq!(sent[0].caption, sent[1].caption);
    assert_eq!(sent[0].chat, f.remote(100).chat_id);
}

#[tokio::test]
async fn ambiguous_send_blocks_other_intents_until_the_same_bytes_are_confirmed() {
    let f = Fixture::new().await;
    let (first, _) = f.ready("one").await;
    let script = Script::new([
        SendOutcome::Ambiguous,
        SendOutcome::Confirmed(f.remote(200)),
    ]);
    let c = f.committer();
    assert_eq!(
        c.advance(time(), 100, &script).await.unwrap(),
        CommitStep::Reconcile(first)
    );
    let (second, second_node) = f.ready("two").await;
    assert_eq!(
        c.advance(time(), 200, &script).await.unwrap(),
        CommitStep::Reconcile(first)
    );
    let h = f.catalog.handle();
    assert_eq!(h.vault(f.seed.vault_id).await.unwrap().head_seq, 0);
    assert!(
        h.node(f.seed.vault_id, second_node)
            .await
            .unwrap()
            .is_none()
    );
    let bytes = script.sent.lock().unwrap()[0].bytes.clone();
    let event = ConfirmedEvent {
        remote: f.remote(100),
        bytes,
    };
    assert_eq!(
        c.confirm(event.clone()).await.unwrap(),
        ApplyOutcome::Applied { seq: 1 }
    );
    assert_eq!(
        c.confirm(event).await.unwrap(),
        ApplyOutcome::AlreadyApplied { seq: 1 }
    );
    assert_eq!(
        c.advance(time(), 200, &script).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 2 })
    );
    assert_eq!(
        h.operation(f.seed.vault_id, second).await.unwrap().state,
        OperationState::Complete
    );
}

#[tokio::test]
async fn competing_committers_send_once_and_revalidate_other_intentions_before_reserving() {
    let f = Fixture::new().await;
    let (one, _) = f.ready("same").await;
    let c1 = f.committer();
    let c2 = f.committer();
    let script = Script::new([SendOutcome::Confirmed(f.remote(100))]);
    // Both requests use the same persistent outbox and operation revision.
    let (a, b) = tokio::join!(
        c1.advance(time(), 100, &script),
        c2.advance(time(), 100, &script)
    );
    assert!(
        [a, b]
            .into_iter()
            .any(|r| r.ok() == Some(CommitStep::Received(ApplyOutcome::Applied { seq: 1 })))
    );
    assert_eq!(script.sent.lock().unwrap().len(), 1);
    assert_eq!(
        f.catalog
            .handle()
            .operation(f.seed.vault_id, one)
            .await
            .unwrap()
            .state,
        OperationState::Complete
    );

    let (_, pending_node) = f.ready("next").await;
    let (stale, stale_node) = f.ready("next").await;
    let script = Script::new([SendOutcome::Confirmed(f.remote(101))]);
    assert_eq!(
        c1.advance(time(), 200, &script).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 2 })
    );
    let h = f.catalog.handle();
    let rejected = c1.advance(time(), 200, &script).await.unwrap();
    if h.node(f.seed.vault_id, pending_node)
        .await
        .unwrap()
        .is_some()
    {
        assert_eq!(rejected, CommitStep::Rejected(stale));
        assert!(h.node(f.seed.vault_id, stale_node).await.unwrap().is_none());
    } else {
        assert!(matches!(rejected, CommitStep::Rejected(_)));
        assert!(h.node(f.seed.vault_id, stale_node).await.unwrap().is_some());
    }
    assert_eq!(h.vault(f.seed.vault_id).await.unwrap().head_seq, 2);
}
