use super::*;
use gramvault_catalog::{
    Catalog, CatalogOptions, VaultSeed,
    outbox::{NextStep, OperationChange, OperationState, OperationUpdate},
};
use gramvault_domain::{Hash256, LogicalName, NodeId, VaultPolicy, WriterId};
use gramvault_platform::lock::WriterLock;

#[tokio::test]
async fn acceptance_is_durable_idempotent_and_does_not_materialize_pending_intentions() {
    let dir = tempfile::tempdir().unwrap();
    let options = CatalogOptions::new(
        dir.path().join("catalog.sqlite3"),
        dir.path().join("backups"),
    );
    let catalog =
        Catalog::open_with_guard(options.clone(), WriterLock::acquire(dir.path()).unwrap())
            .unwrap();
    let handle = catalog.handle();
    let vault = VaultId::new_random();
    let root = NodeId::new_random();
    handle
        .create_local_vault(VaultSeed {
            vault_id: vault,
            account_id: 1,
            chat_id: -100123,
            root_id: root,
            writer_id: WriterId::new_random(),
            genesis_hash: Hash256::from_bytes([1; 32]),
            policy: VaultPolicy::default(),
            recipient_sha256: None,
        })
        .await
        .unwrap();
    let service = OperationService::new(handle.clone());
    let node = NodeId::new_random();
    let action = Action::CreateDirectory {
        node_id: node,
        parent_id: root,
        name: LogicalName::new("Pending").unwrap(),
    };
    let draft = service.draft(vault, action.clone(), DataPlan::None);
    let accepted = service.submit(draft.clone()).await.unwrap();
    assert_eq!(accepted.state, OperationState::Queued);
    assert_eq!(service.submit(draft.clone()).await.unwrap(), accepted);
    assert!(handle.node(vault, node).await.unwrap().is_none());
    assert_eq!(handle.vault(vault).await.unwrap().head_seq, 0);
    catalog.close().unwrap();
    let reopened =
        Catalog::open_with_guard(options, WriterLock::acquire(dir.path()).unwrap()).unwrap();
    let recovered = reopened
        .handle()
        .operation(vault, draft.command.operation_id)
        .await
        .unwrap();
    assert_eq!(accepted, recovered);
    assert_eq!(recovered.next_step(), NextStep::ValidateAndPrepare);
    let changed = reopened
        .handle()
        .update_operation(OperationUpdate {
            vault_id: vault,
            operation_id: draft.command.operation_id,
            expected_revision: recovered.revision,
            change: OperationChange::MetadataReady,
        })
        .await
        .unwrap();
    assert_eq!(changed.next_step(), NextStep::RevalidateAndFreeze);
    assert_ne!(
        service
            .draft(vault, action, DataPlan::None)
            .command
            .operation_id,
        draft.command.operation_id
    );
    reopened.close().unwrap();
    assert!(matches!(
        service.submit(draft).await,
        Err(CatalogError::Closed)
    ));
}

#[test]
fn progress_flushing_is_time_bounded_and_can_force_a_final_update() {
    let mut gate = ProgressGate::new();
    let start = Instant::now();
    assert!(gate.should_flush(start, 0, false));
    gate.acknowledge(start, 0);
    // Large network packets cannot turn into a DB transaction per packet.
    for ms in 1..500 {
        assert!(!gate.should_flush(start + Duration::from_millis(ms), ms * 1_048_576, false));
    }
    assert!(gate.should_flush(start + Duration::from_millis(500), 123, false));
    gate.acknowledge(start + Duration::from_millis(500), 123);
    assert!(!gate.should_flush(start + Duration::from_secs(10), 123, true));
    assert!(gate.should_flush(start + Duration::from_millis(501), 124, true));
}

#[tokio::test]
async fn failed_progress_persistence_does_not_advance_the_gate() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open_with_guard(
        CatalogOptions::new(dir.path().join("db.sqlite3"), dir.path().join("backups")),
        WriterLock::acquire(dir.path()).unwrap(),
    )
    .unwrap();
    let service = OperationService::new(catalog.handle());
    catalog.close().unwrap();
    let mut gate = ProgressGate::new();
    let now = Instant::now();
    let update = ProgressUpdate {
        vault_id: VaultId::new_random(),
        operation_id: OperationId::new_random(),
        expected_revision: 1,
        bytes_done: 10,
    };
    assert!(matches!(
        service.flush_progress(&mut gate, update, now, false).await,
        Err(CatalogError::Closed)
    ));
    assert!(gate.should_flush(now, 10, false));
}
