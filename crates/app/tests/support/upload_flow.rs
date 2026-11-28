use super::*;
use gramvault_app::transfers::{Stager, UploadService, UploadStep};
use gramvault_catalog::{
    FileMetadata,
    queries::{RemoteAvailability, children::ChildrenQuery},
};

fn service(rig: &Rig) -> UploadService {
    let root = rig.path("staging-files");
    fs::create_dir_all(&root).unwrap();
    UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(root, 1 << 20, 0, 1 << 20).unwrap(),
    )
}

fn draft(rig: &Rig, source: PathBuf, name: &str) -> (Intention, NodeId) {
    let node_id = NodeId::new_random();
    let intention = Intention::new(
        Command {
            operation_id: OperationId::new_random(),
            vault_id: rig.seed.vault_id,
            action: Action::CreateFile {
                node_id,
                parent_id: rig.seed.root_id,
                name: LogicalName::new(name).unwrap(),
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
        },
        DataPlan::Upload { source },
    );
    (intention, node_id)
}

#[tokio::test]
async fn lost_data_and_event_responses_recover_once_and_the_next_job_reuses_the_blob() {
    let rig = Rig::new().await;
    let source = rig.path("original");
    fs::write(&source, FILE).unwrap();
    let (first, first_node) = draft(&rig, source.clone(), "first.txt");
    let (second, second_node) = draft(&rig, source, "second.txt");
    let first_id = first.command.operation_id;
    let second_id = second.command.operation_id;
    let upload = service(&rig);
    upload.submit(first).await.unwrap();
    upload.submit(second).await.unwrap();
    let (first, second) = tokio::join!(
        upload.advance(first_id, 0, &rig.fake),
        upload.advance(second_id, 0, &rig.fake)
    );
    assert_eq!(first.unwrap(), UploadStep::Prepared);
    assert_eq!(second.unwrap(), UploadStep::Prepared);
    rig.fake.script([Mode::Lost]);
    assert_eq!(
        upload.advance(first_id, 0, &rig.fake).await.unwrap(),
        UploadStep::Reconcile
    );
    assert_eq!(
        upload.advance(second_id, 0, &rig.fake).await.unwrap(),
        UploadStep::WaitingForPeer
    );
    assert_eq!(rig.fake.requests(), 1);

    let rig = rig.reopen();
    let upload = service(&rig);
    assert_eq!(
        upload.advance(first_id, 0, &rig.fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );
    assert!(
        rig.catalog
            .handle()
            .node(rig.seed.vault_id, first_node)
            .await
            .unwrap()
            .is_none()
    );
    rig.fake.script([Mode::Lost]);
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Reconcile(first_id)
    );
    assert_eq!(
        upload.advance(second_id, 0, &rig.fake).await.unwrap(),
        UploadStep::WaitingForPeer
    );

    let rig = rig.reopen();
    let upload = service(&rig);
    assert_eq!(
        upload.reconcile_event(first_id, &rig.fake).await.unwrap(),
        Some(ApplyOutcome::Applied { seq: 1 })
    );
    let first_path = rig
        .operation(first_id)
        .await
        .transfer
        .unwrap()
        .staging_path
        .unwrap();
    assert!(first_path.exists());
    upload.clean_completed(first_id).await.unwrap();
    assert!(!first_path.exists());
    assert_eq!(
        upload.advance(second_id, 0, &rig.fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );
    let transfer = rig.operation(second_id).await.transfer.unwrap();
    assert!(transfer.reused_blob_id.is_some());
    assert!(transfer.final_message_id.is_none());
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 2 })
    );
    let page = rig
        .catalog
        .handle()
        .children(
            ChildrenQuery::new(rig.seed.vault_id, rig.seed.root_id),
            None,
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[0].node.id, first_node);
    assert_eq!(page.items[1].node.id, second_node);
    assert_eq!(page.items[0].blob_id, transfer.reused_blob_id);
    assert_eq!(page.items[1].blob_id, transfer.reused_blob_id);
    assert_eq!(
        page.items[1].availability,
        Some(RemoteAvailability::Available)
    );
    assert_eq!(rig.fake.requests(), 3);
}

#[tokio::test]
async fn resumes_a_published_copy_without_the_source_and_never_resends_pending_data() {
    let rig = Rig::new().await;
    let source = rig.path("original");
    fs::write(&source, FILE).unwrap();
    let (intent, node) = draft(&rig, source.clone(), "recovered.txt");
    let id = intent.command.operation_id;
    service(&rig).submit(intent).await.unwrap();
    rig.change(id, OperationChange::BeginPreparation).await;
    let root = rig.path("staging-files");
    let staged = Stager::new(root, 1 << 20, 0, 1 << 20)
        .unwrap()
        .prepare(id, &source)
        .unwrap();
    fs::remove_file(source).unwrap();
    let rig = rig.reopen();
    let upload = service(&rig);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    assert_eq!(
        rig.operation(id).await.transfer.unwrap().sha256,
        Some(staged.sha256)
    );
    rig.fake.script([Mode::Pending]);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Reconcile
    );
    let pending = rig.operation(id).await.transfer.unwrap();
    assert!(pending.temporary_message_id.is_some());
    assert!(pending.final_message_id.is_none());
    let mut gate = gramvault_app::operations::ProgressGate::new();
    assert!(
        upload
            .progress(id, &mut gate, FILE.len() as u64, std::time::Instant::now())
            .await
            .unwrap()
    );
    assert!(
        rig.catalog
            .handle()
            .node(rig.seed.vault_id, node)
            .await
            .unwrap()
            .is_none()
    );
    let rig = rig.reopen();
    let upload = service(&rig);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Reconcile
    );
    assert_eq!(rig.fake.requests(), 1);
    assert!(
        rig.fake
            .finish(pending.temporary_message_id.unwrap())
            .is_some()
    );
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
    );
    assert!(
        rig.catalog
            .handle()
            .node(rig.seed.vault_id, node)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn refuses_to_reuse_a_blob_without_an_available_remote_copy() {
    let rig = Rig::new().await;
    let source = rig.path("original");
    fs::write(&source, FILE).unwrap();
    let blob = BlobId::new_random();
    rig.catalog
        .handle()
        .materialize_file(FileMetadata {
            vault_id: rig.seed.vault_id,
            node_id: NodeId::new_random(),
            parent_id: rig.seed.root_id,
            name: LogicalName::new("unavailable.txt").unwrap(),
            version_id: VersionId::new_random(),
            blob_id: blob,
            sha256: file_hash(),
            size: FILE.len() as u64,
            created_at: time(),
        })
        .await
        .unwrap();
    let sql = Connection::open(rig.path("catalog.sqlite3")).unwrap();
    for (id, availability) in [(11, "missing"), (12, "inaccessible")] {
        sql.execute("INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![rig.seed.vault_id.as_bytes(), blob.as_bytes(), rig.seed.chat_id, id, availability]).unwrap();
    }
    drop(sql);
    let (intent, _) = draft(&rig, source, "new.txt");
    let id = intent.command.operation_id;
    let upload = service(&rig);
    upload.submit(intent).await.unwrap();
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Rejected
    );
    assert_eq!(rig.operation(id).await.state, OperationState::Failed);
    assert_eq!(rig.fake.requests(), 0);
}

#[tokio::test]
async fn conflict_after_data_confirmation_keeps_orphan_and_assigns_no_sequence() {
    let rig = Rig::new().await;
    let source = rig.path("original");
    fs::write(&source, FILE).unwrap();
    let (intent, node) = draft(&rig, source, "conflict");
    let id = intent.command.operation_id;
    let upload = service(&rig);
    upload.submit(intent).await.unwrap();
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );
    rig.catalog
        .handle()
        .materialize_directory(
            rig.seed.vault_id,
            NodeId::new_random(),
            rig.seed.root_id,
            LogicalName::new("conflict").unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Rejected(id)
    );
    let failed = rig.operation(id).await;
    assert_eq!(failed.state, OperationState::Failed);
    assert!(failed.event.is_none());
    let transfer = failed.transfer.unwrap();
    assert!(transfer.final_message_id.is_some());
    assert!(transfer.staging_path.unwrap().exists());
    assert_eq!(
        rig.catalog
            .handle()
            .vault(rig.seed.vault_id)
            .await
            .unwrap()
            .head_seq,
        0
    );
    assert!(
        rig.catalog
            .handle()
            .node(rig.seed.vault_id, node)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(rig.fake.requests(), 1);
}
