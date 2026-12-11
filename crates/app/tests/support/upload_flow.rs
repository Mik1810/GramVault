use super::*;
use gramvault_app::transfers::{Stager, UploadService, UploadStep};
use gramvault_catalog::{
    FileMetadata,
    queries::{RemoteAvailability, children::ChildrenQuery},
};
use gramvault_protocol::crypto::ArchiveKey;
use std::sync::Arc;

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

const PART: u64 = 40 << 10;

/// One document up to 64 KiB, larger files in parts of 40 KiB (#87).
fn parts_service(rig: &Rig) -> UploadService {
    let root = rig.path("staging-parts");
    fs::create_dir_all(&root).unwrap();
    UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(root, 1 << 20, 0, 64 << 10)
            .unwrap()
            .with_part_size(PART),
    )
}

#[tokio::test]
async fn encrypted_whole_and_parted_files_survive_lost_receipts_and_download() {
    use gramvault_app::transfers::{DownloadError, DownloadTransport};
    use gramvault_catalog::CatalogError;

    struct Corrupt<'a> {
        remote: &'a Fake,
        truncate: bool,
    }
    impl DownloadTransport for Corrupt<'_> {
        async fn download(
            &self,
            locator: RemoteLocator,
            expected: u64,
            path: PathBuf,
        ) -> Result<(), RemoteError> {
            self.remote
                .download(locator, expected, path.clone())
                .await?;
            let mut bytes = fs::read(&path).unwrap();
            if self.truncate {
                bytes.pop();
            } else {
                *bytes.last_mut().unwrap() ^= 1;
            }
            fs::write(path, bytes).unwrap();
            Ok(())
        }
    }

    for (length, count) in [(0, 1), (64 << 10, 1), (220 << 10, 3)] {
        let key = Arc::new(ArchiveKey::generate());
        let rig = Rig::with_recipient(Some(key.recipient_sha256().into())).await;
        let vault = rig.seed.vault_id;
        rig.catalog
            .handle()
            .unlock(vault, key.clone())
            .await
            .unwrap();
        let source = rig.path("secret-name");
        let plain: Vec<_> = (0..length).map(|i| (i % 251) as u8).collect();
        fs::write(&source, &plain).unwrap();
        let staging = rig.path("staging-parts");
        fs::create_dir(&staging).unwrap();
        let uploads = |rig: &Rig| {
            UploadService::new(
                rig.catalog.handle(),
                vault,
                Stager::new(staging.clone(), 180 << 10, 0, 180 << 10)
                    .unwrap()
                    .with_part_size(96 << 10)
                    .with_archive_key(key.clone()),
            )
        };
        let (intention, node) = draft(&rig, source, "secret-name");
        let id = intention.command.operation_id;
        let Action::CreateFile { blob_id, .. } = intention.command.action else {
            unreachable!()
        };
        assert!(matches!(
            service(&rig).submit(intention.clone()).await,
            Err(gramvault_app::transfers::UploadError::Catalog(
                CatalogError::Locked
            ))
        ));
        let upload = uploads(&rig);
        upload.submit(intention).await.unwrap();
        assert_eq!(
            upload.advance(id, 0, &rig.fake).await.unwrap(),
            UploadStep::Prepared
        );
        if count > 1 {
            assert!(staged_files(&rig).is_empty());
        }
        rig.fake.script([Mode::Lost]);
        assert_eq!(
            upload.advance(id, 0, &rig.fake).await.unwrap(),
            UploadStep::Reconcile
        );
        assert_eq!(staged_files(&rig).len(), 1);
        let filename = if count == 1 {
            format!("{blob_id}.age")
        } else {
            format!("{blob_id}.001.age")
        };
        assert!(
            staging
                .join(format!("{id}.sealed"))
                .join(filename)
                .is_file()
        );
        let rig = rig.reopen();
        rig.catalog
            .handle()
            .unlock(vault, key.clone())
            .await
            .unwrap();
        let upload = uploads(&rig);
        let mut step = upload.advance(id, 0, &rig.fake).await.unwrap();
        assert_eq!(rig.fake.requests(), 1);
        for _ in 1..count {
            assert_eq!(step, UploadStep::Prepared);
            assert!(staged_files(&rig).is_empty());
            step = upload.advance(id, 0, &rig.fake).await.unwrap();
        }
        assert_eq!(step, UploadStep::ReadyToCommit);
        assert_eq!(rig.fake.requests(), count);
        assert_eq!(
            rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
            CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
        );
        upload.clean_completed(id).await.unwrap();
        assert!(staged_files(&rig).is_empty());
        let content = rig
            .catalog
            .handle()
            .node_content(vault, node)
            .await
            .unwrap();
        let documents: Vec<_> = if count == 1 {
            vec![(
                content.copies[0].locator,
                content.size,
                content.stored.unwrap(),
            )]
        } else {
            assert_eq!(content.parts.len(), count as usize);
            content
                .parts
                .iter()
                .map(|part| (part.locator, part.size, part.stored.unwrap()))
                .collect()
        };
        let mut joined = Vec::new();
        for (locator, size, (stored_size, stored_hash)) in documents {
            let message = rig.fake.fetch_message(locator).await.unwrap();
            assert!(message.caption.starts_with("GV2 DATA "));
            assert_eq!(message.size, stored_size);
            let path = rig.path("sealed-part");
            rig.fake
                .download_document(locator, path.clone(), stored_size)
                .await
                .unwrap();
            let sealed = fs::read(&path).unwrap();
            fs::remove_file(path).unwrap();
            assert_eq!(gramvault_protocol::sha256(&sealed), stored_hash.into());
            joined.extend(key.open(&sealed, size).unwrap());
        }
        assert_eq!(joined, plain);
        let downloads = super::download_flow::service(&rig);
        let out = rig.path("out");
        fs::create_dir_all(&out).unwrap();
        assert!(matches!(
            super::download_flow::export(&downloads, node, &out, &rig.fake).await,
            Err(DownloadError::Catalog(CatalogError::Locked))
        ));
        let downloads = downloads.with_archive_key(key);
        for truncate in [false, true] {
            let damaged = Corrupt {
                remote: &rig.fake,
                truncate,
            };
            assert!(matches!(
                super::download_flow::export(&downloads, node, &out, &damaged).await,
                Err(DownloadError::Corrupt)
            ));
        }
        let written = super::download_flow::export(&downloads, node, &out, &rig.fake)
            .await
            .unwrap();
        assert_eq!(fs::read(written).unwrap(), plain);
    }
}

/// 100 KiB of varied bytes: parts of 40, 40 and 20 KiB.
pub(super) fn large_file(rig: &Rig) -> (PathBuf, Vec<u8>) {
    let source = rig.path("large");
    let bytes: Vec<u8> = (0..100 * 1024_u32).map(|i| (i % 251) as u8).collect();
    fs::write(&source, &bytes).unwrap();
    (source, bytes)
}

fn staged_files(rig: &Rig) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(rig.path("staging-parts"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A file over the upload limit goes in parts (#87): planned without a
/// copy, then each part staged, sent and confirmed in turn under its own
/// caption. A lost response is recovered from the channel after a restart
/// without sending again, and the applied event lists the parts in order.
#[tokio::test]
async fn a_file_over_the_limit_goes_in_parts_one_at_a_time() {
    let rig = Rig::new().await;
    let (source, bytes) = large_file(&rig);
    let (intent, node) = draft(&rig, source, "large.bin");
    let id = intent.command.operation_id;
    let upload = parts_service(&rig);
    upload.submit(intent).await.unwrap();
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    let op = rig.operation(id).await;
    assert_eq!(
        op.parts.iter().map(|p| p.size).collect::<Vec<_>>(),
        [PART, PART, 20 << 10]
    );
    assert_eq!(op.transfer.as_ref().unwrap().size, Some(bytes.len() as u64));
    assert!(staged_files(&rig).is_empty(), "planning copies nothing");

    // Part 1 is confirmed at once; part 2's response is lost.
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    assert!(staged_files(&rig).is_empty(), "a sent part is dropped");
    rig.fake.script([Mode::Lost]);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Reconcile
    );
    assert_eq!(rig.operation(id).await.state, OperationState::DataUnknown);
    assert_eq!(rig.fake.requests(), 2);

    // After a restart the lost part is found on the channel, not resent.
    let rig = rig.reopen();
    let upload = parts_service(&rig);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    assert_eq!(rig.fake.requests(), 2);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );
    assert_eq!(rig.fake.requests(), 3);
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
    );
    let applied = rig.operation(id).await;
    let event = ValidatedEvent::parse(&applied.event.unwrap().bytes).unwrap();
    assert_eq!(event.event.mutation.kind(), "file_create_parts");
    let Mutation::FileCreate(FileCreate {
        blob: BlobRef::NewParts(blob),
        ..
    }) = &event.event.mutation
    else {
        panic!("not a file in parts");
    };
    // Each part on the channel has its caption, and joined they are the file.
    let mut joined = Vec::new();
    for (index, part) in blob.parts.iter().enumerate() {
        let message = rig.fake.fetch_message(part.remote).await.unwrap();
        assert!(
            message.caption.ends_with(&format!(" part={}", index + 1)),
            "{}",
            message.caption
        );
        let copy = rig.path(&format!("part-{index}"));
        rig.fake
            .download_document(part.remote, copy.clone(), PART)
            .await
            .unwrap();
        joined.extend(fs::read(copy).unwrap());
    }
    assert_eq!(joined, bytes);
    assert!(
        rig.catalog
            .handle()
            .node(rig.seed.vault_id, node)
            .await
            .unwrap()
            .is_some()
    );
    upload.clean_completed(id).await.unwrap();
    assert!(staged_files(&rig).is_empty());
}

/// An upload interrupted while a part is still being sent (#87, P3): after
/// a restart that part is looked for on the channel, never sent again, and
/// once TDLib completes it the upload goes on with the next part.
#[tokio::test]
async fn a_part_still_sending_at_a_restart_is_awaited_not_sent_again() {
    let rig = Rig::new().await;
    let (source, _) = large_file(&rig);
    let (intent, _) = draft(&rig, source, "large.bin");
    let id = intent.command.operation_id;
    let upload = parts_service(&rig);
    upload.submit(intent).await.unwrap();
    upload.advance(id, 0, &rig.fake).await.unwrap();
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    rig.fake.script([Mode::Pending]);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Reconcile
    );
    let temporary = rig.operation(id).await.parts[1]
        .temporary_message_id
        .unwrap();

    let rig = rig.reopen();
    let upload = parts_service(&rig);
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Reconcile
    );
    assert_eq!(rig.operation(id).await.state, OperationState::DataUnknown);
    assert_eq!(rig.fake.requests(), 2, "nothing sent again");
    // TDLib completes the send after the restart.
    assert!(rig.fake.finish(temporary).is_some());
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );
    assert_eq!(rig.fake.requests(), 3);
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
    );
}

/// The source must stay as it was read: a part that changed since fails
/// the upload before it is sent. Parts already sent stay tracked.
#[tokio::test]
async fn a_file_changed_between_parts_fails_before_the_changed_part_is_sent() {
    let rig = Rig::new().await;
    let (source, mut bytes) = large_file(&rig);
    let (intent, _) = draft(&rig, source.clone(), "large.bin");
    let id = intent.command.operation_id;
    let upload = parts_service(&rig);
    upload.submit(intent).await.unwrap();
    upload.advance(id, 0, &rig.fake).await.unwrap();
    assert_eq!(
        upload.advance(id, 0, &rig.fake).await.unwrap(),
        UploadStep::Prepared
    );
    bytes[50 << 10] ^= 0xff;
    fs::write(&source, &bytes).unwrap();
    assert!(matches!(
        upload.advance(id, 0, &rig.fake).await,
        Err(gramvault_app::transfers::UploadError::Staging(
            gramvault_app::transfers::StagingError::SourceChanged
        ))
    ));
    let failed = rig.operation(id).await;
    assert_eq!(failed.state, OperationState::Failed);
    assert_eq!(failed.failure, Some(FailureCode::SourceChanged));
    assert!(failed.parts[0].final_message_id.is_some());
    assert_eq!(rig.fake.requests(), 1);
    assert!(staged_files(&rig).is_empty());
}

/// A file that would need more than 999 parts is refused when queued.
#[tokio::test]
async fn a_file_needing_more_than_999_parts_is_refused() {
    let rig = Rig::new().await;
    let root = rig.path("staging-tiny");
    fs::create_dir_all(&root).unwrap();
    // Two bytes per document, one per part: at most 999 bytes.
    let upload = UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(root, 1 << 20, 0, 2).unwrap().with_part_size(1),
    );
    for (size, accepted) in [(999, true), (1000, false)] {
        let source = rig.path(&format!("tiny-{size}"));
        fs::write(&source, vec![7; size]).unwrap();
        let (intent, _) = draft(&rig, source, &format!("tiny-{size}"));
        let result = upload.submit(intent).await;
        assert_eq!(result.is_ok(), accepted, "{size} bytes");
        if !accepted {
            assert!(matches!(
                result,
                Err(gramvault_app::transfers::UploadError::Staging(
                    gramvault_app::transfers::StagingError::Budget
                ))
            ));
        }
    }
}
