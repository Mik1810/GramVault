use super::*;
use gramvault_app::{
    cache::DownloadArea,
    operations::OperationService,
    recovery::{Access, Reconciler, RestoreSource, restore},
    transfers::{
        Clock as SchedulerClock, DownloadError, DownloadService, Limits, RetryPolicy, Scheduler,
        Stager, UploadError, UploadService, UploadStep,
    },
};
use gramvault_catalog::{
    CatalogError, FileMetadata, outbox::OperationState as State, queries::RemoteAvailability,
};
use gramvault_domain::DomainError;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Barrier;

struct Stopped;
impl SchedulerClock for Stopped {
    fn now_ms(&self) -> i64 {
        0
    }
}

fn uploads(rig: &Rig) -> UploadService {
    let root = rig.path("staging-files");
    fs::create_dir_all(&root).unwrap();
    UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(root, 1 << 22, 0, 1 << 20).unwrap(),
    )
}

/// One document up to 64 KiB, larger files in parts of 40 KiB (#87).
fn parts_uploads(rig: &Rig) -> UploadService {
    let root = rig.path("staging-parts");
    fs::create_dir_all(&root).unwrap();
    UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(root, 1 << 22, 0, 64 << 10)
            .unwrap()
            .with_part_size(40 << 10),
    )
}

async fn settle(rig: &Rig) {
    settle_with(rig, uploads(rig)).await;
}

async fn settle_with(rig: &Rig, uploads: UploadService) {
    let mut scheduler = Scheduler::new(
        uploads,
        rig.catalog.handle(),
        &rig.fake,
        Arc::new(Stopped),
        Limits::default(),
        RetryPolicy::default(),
    );
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
}

fn reconciler(rig: &Rig) -> Reconciler {
    Reconciler::new(rig.catalog.handle(), rig.chat(), uploads(rig))
}

struct ConcurrentWriters<'a> {
    remote: &'a Fake,
    ready_to_send: Barrier,
}

impl EventTransport for ConcurrentWriters<'_> {
    async fn send_event(&self, document: EventDocument) -> SendOutcome {
        // Both catalogs have frozen a successor before either send is visible.
        self.ready_to_send.wait().await;
        self.remote.send_event(document).await
    }
}

async fn queue_directory(rig: &Rig, name: &str) -> OperationId {
    let id = OperationId::new_random();
    rig.enqueue(
        id,
        Action::CreateDirectory {
            node_id: NodeId::new_random(),
            parent_id: rig.seed.root_id,
            name: LogicalName::new(name).unwrap(),
        },
        DataPlan::None,
    )
    .await;
    rig.change(id, OperationChange::MetadataReady).await;
    id
}

#[tokio::test]
async fn concurrent_devices_keep_the_earlier_branch_and_a_rebuild_follows_it() {
    let first = Rig::new().await;
    let second = Rig::new().await;
    let vault = first.seed.vault_id;
    queue_directory(&first, "Shared base").await;
    assert_eq!(
        first
            .committer()
            .advance(time(), 0, &first.fake)
            .await
            .unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
    );
    let shared = reconciler(&second)
        .reconcile(&first.fake, &second.path("recovery"), 0)
        .await
        .unwrap();
    assert_eq!(shared.head_seq, 1);
    assert_eq!(
        first.catalog.handle().vault(vault).await.unwrap().head_hash,
        shared.head_hash
    );

    queue_directory(&first, "Created on first device").await;
    queue_directory(&second, "Created on second device").await;
    let transport = ConcurrentWriters {
        remote: &first.fake,
        ready_to_send: Barrier::new(2),
    };
    let first_commit = first.committer();
    let second_commit = second.committer();
    let (a, b) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            first_commit.advance(time(), 0, &transport),
            second_commit.advance(time(), 0, &transport),
        )
    })
    .await
    .unwrap();
    for result in [a, b] {
        assert_eq!(
            result.unwrap(),
            CommitStep::Received(ApplyOutcome::Applied { seq: 2 })
        );
    }
    let a = first.catalog.handle().vault(vault).await.unwrap();
    let b = second.catalog.handle().vault(vault).await.unwrap();
    assert_ne!(a.head_hash, b.head_hash);
    // STORAGE-03: the event at seq 2 that reached the channel first wins.
    let message_of = |device: &Rig| -> i64 {
        Connection::open(device.path("catalog.sqlite3"))
            .unwrap()
            .query_row(
                "SELECT message_id FROM applied_events WHERE seq=2",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let first_won = message_of(&first) < message_of(&second);
    let heads = [a.head_hash, b.head_hash];
    let devices = [first, second];
    let (winner, loser) = if first_won { (0, 1) } else { (1, 0) };
    // The channel both write to is the first device's fake.
    let reports = [
        reconciler(&devices[0])
            .reconcile(&devices[0].fake, &devices[0].path("recovery"), 0)
            .await
            .unwrap(),
        reconciler(&devices[1])
            .reconcile(&devices[0].fake, &devices[1].path("recovery"), 0)
            .await
            .unwrap(),
    ];
    // The winner sets the later sibling aside and stays writable.
    assert_eq!(reports[winner].replay.set_aside, 1);
    assert_eq!(reports[winner].replay.blocked, None);
    assert_eq!(reports[winner].read_only, None);
    assert_eq!(
        (reports[winner].head_seq, reports[winner].head_hash),
        (2, heads[winner])
    );
    // The loser stays read-only, with the fork recorded as lost.
    assert_eq!(reports[loser].read_only, Some(ReadOnlyReason::EventFork));
    assert_eq!(
        (reports[loser].head_seq, reports[loser].head_hash),
        (2, heads[loser])
    );
    for (device, lost) in [(winner, false), (loser, true)] {
        assert_eq!(
            devices[device]
                .catalog
                .handle()
                .fork_lost(vault)
                .await
                .unwrap(),
            lost
        );
    }

    let devices = devices.map(Rig::reopen);
    let queued = queue_directory(&devices[winner], "After the fork").await;
    assert_eq!(
        devices[winner]
            .committer()
            .advance(time(), 0, &devices[0].fake)
            .await
            .unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 3 })
    );
    assert_eq!(
        devices[winner].operation(queued).await.state,
        State::Complete
    );
    // The loser refuses new operations and does not follow the winner's
    // branch by itself: it realigns by rebuilding (phase 2).
    assert_eq!(
        devices[loser]
            .catalog
            .handle()
            .vault(vault)
            .await
            .unwrap()
            .read_only,
        Some(ReadOnlyReason::EventFork)
    );
    let again = reconciler(&devices[loser])
        .reconcile(&devices[0].fake, &devices[loser].path("recovery"), 0)
        .await
        .unwrap();
    assert_eq!(again.read_only, Some(ReadOnlyReason::EventFork));
    assert_eq!(again.head_seq, 2);

    // A rebuild from the channel follows the winner's branch, writable.
    let kept = devices[winner].catalog.handle().vault(vault).await.unwrap();
    let rebuilt_dir = tempfile::tempdir().unwrap();
    let rebuilt = Rig::open_catalog(rebuilt_dir.path());
    let report = restore(
        &rebuilt.handle(),
        &devices[0].seed,
        &devices[0].fake,
        &[],
        &rebuilt_dir.path().join("history"),
        &CheckpointBudget::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(report.source, RestoreSource::Bootstrap);
    assert_eq!(report.replay.blocked, None);
    assert_eq!(report.replay.set_aside, 1);
    assert_eq!(report.head_seq, 3);
    let record = rebuilt.handle().vault(vault).await.unwrap();
    assert_eq!(record.read_only, None);
    assert_eq!(record.head_hash, kept.head_hash);
    assert!(!rebuilt.handle().fork_lost(vault).await.unwrap());
}

#[tokio::test]
async fn a_fork_blocks_the_next_part_of_an_existing_upload() {
    let rig = Rig::new().await;
    let vault = rig.seed.vault_id;
    let source = rig.path("multipart-source.bin");
    fs::write(&source, vec![7; 100 << 10]).unwrap();
    let upload = parts_uploads(&rig);
    let operation = OperationId::new_random();
    upload
        .submit(Intention::new(
            Command {
                operation_id: operation,
                vault_id: vault,
                action: Action::CreateFile {
                    node_id: NodeId::new_random(),
                    parent_id: rig.seed.root_id,
                    name: LogicalName::new("upload.bin").unwrap(),
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
            },
            DataPlan::Upload { source },
        ))
        .await
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            upload.advance(operation, 0, &rig.fake).await.unwrap(),
            UploadStep::Prepared
        );
    }
    let before = rig.operation(operation).await;
    assert_eq!(before.next_part().unwrap().index, 2);
    assert!(before.parts[0].final_message_id.is_some());

    queue_directory(&rig, "Local change").await;
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
    );
    // Seq 1 again, chained to an event this archive never had: not a fork
    // between siblings the rule of STORAGE-03 decides, so the vault blocks.
    let conflicting = directory_event(&rig, 1, Hash256::from_bytes([7; 32]), "Other device");
    publish_event(&rig, &conflicting).await;
    let report = reconciler(&rig)
        .reconcile(&rig.fake, &rig.path("recovery"), 0)
        .await
        .unwrap();
    assert_eq!(report.read_only, Some(ReadOnlyReason::EventFork));

    let sends_before = rig.fake.requests();
    assert!(matches!(
        rig.catalog
            .handle()
            .update_operation(OperationUpdate {
                vault_id: vault,
                operation_id: operation,
                expected_revision: before.revision,
                change: OperationChange::BeginPartSend {
                    index: 2,
                    stored: None
                },
            })
            .await,
        Err(CatalogError::Domain(DomainError::ReadOnly {
            reason: ReadOnlyReason::EventFork
        }))
    ));
    assert!(matches!(
        upload.advance(operation, 0, &rig.fake).await,
        Err(UploadError::Catalog(CatalogError::Domain(
            DomainError::ReadOnly {
                reason: ReadOnlyReason::EventFork,
            }
        )))
    ));
    settle_with(&rig, upload).await;
    assert_eq!(
        rig.fake.requests(),
        sends_before,
        "read-only must stop the next remote part send"
    );
    let after = rig.operation(operation).await;
    assert_eq!(after.state, State::DataSending);
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.next_part().unwrap().index, 2);
    assert_eq!(
        after.parts[0].final_message_id,
        before.parts[0].final_message_id
    );
}

/// A committed file whose copy has unknown availability; `stored` bytes are
/// what the channel holds, `expected` what the catalog says.
async fn known_file(
    rig: &Rig,
    name: &str,
    stored: &[u8],
    expected: &[u8],
) -> (NodeId, RemoteLocator) {
    let SendOutcome::Confirmed(locator) = rig
        .fake
        .send_document(Document {
            chat: rig.chat(),
            caption: format!("fixture {name}"),
            source: DocumentSource::Control(stored.to_vec()),
            name: None,
        })
        .await
    else {
        panic!("fixture not confirmed");
    };
    let node = NodeId::new_random();
    let blob = BlobId::new_random();
    rig.catalog
        .handle()
        .materialize_file(FileMetadata {
            vault_id: rig.seed.vault_id,
            node_id: node,
            parent_id: rig.seed.root_id,
            name: LogicalName::new(name).unwrap(),
            version_id: VersionId::new_random(),
            blob_id: blob,
            sha256: Hash256::from_bytes(Sha256::digest(expected).into()),
            size: expected.len() as u64,
            created_at: time(),
        })
        .await
        .unwrap();
    Connection::open(rig.path("catalog.sqlite3"))
        .unwrap()
        .execute(
            "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,'unknown')",
            rusqlite::params![rig.seed.vault_id.as_bytes(), blob.as_bytes(), rig.seed.chat_id, locator.message_id.get()],
        )
        .unwrap();
    (node, locator)
}

async fn availability(rig: &Rig, node: NodeId) -> RemoteAvailability {
    rig.catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap()
        .copies[0]
        .availability
}

#[tokio::test]
async fn uncertain_sends_resolve_and_data_without_event_stays_ready() {
    let rig = Rig::new().await;
    // An event whose send result never arrived, published later.
    let ops = OperationService::new(rig.catalog.handle());
    let folder = ops.draft(
        rig.seed.vault_id,
        Action::CreateDirectory {
            node_id: NodeId::new_random(),
            parent_id: rig.seed.root_id,
            name: LogicalName::new("late").unwrap(),
        },
        DataPlan::None,
    );
    let folder_id = folder.command.operation_id;
    ops.submit(folder).await.unwrap();
    rig.fake.script([Mode::Timeout]);
    settle(&rig).await;
    assert_eq!(rig.operation(folder_id).await.state, State::EventUnknown);
    assert!(rig.fake.finish(-rig.fake.requests()).is_some());

    // Data confirmed, event not sent yet: stays ready to commit.
    let source = rig.path("ready.txt");
    fs::write(&source, b"ready").unwrap();
    let upload = uploads(&rig);
    let file = Intention::new(
        Command {
            operation_id: OperationId::new_random(),
            vault_id: rig.seed.vault_id,
            action: Action::CreateFile {
                node_id: NodeId::new_random(),
                parent_id: rig.seed.root_id,
                name: LogicalName::new("ready.txt").unwrap(),
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
        },
        DataPlan::Upload { source },
    );
    let file_id = file.command.operation_id;
    upload.submit(file).await.unwrap();
    upload.advance(file_id, 0, &rig.fake).await.unwrap();
    assert_eq!(
        upload.advance(file_id, 0, &rig.fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );

    let report = reconciler(&rig)
        .reconcile(&rig.fake, &rig.path("reconcile-work"), 100)
        .await
        .unwrap();
    assert_eq!(report.access, Access::Ok);
    assert_eq!(report.resolved_operations, 1);
    assert_eq!(report.still_ambiguous, 0);
    assert_eq!(rig.operation(folder_id).await.state, State::Complete);
    assert_eq!(report.head_seq, 1);
    assert_eq!(rig.operation(file_id).await.state, State::ReadyToCommit);
    assert_eq!(report.counts.pending_operations, 1);
    assert!(report.read_only.is_none());
}

/// #61: the same data sent twice (a lost answer, a restart) leaves two
/// identical documents. The second becomes another copy of the same blob:
/// no new file or version, and a download still works when the first copy
/// disappears from the channel.
#[tokio::test]
async fn a_repeated_data_send_becomes_a_spare_copy_of_the_same_blob() {
    let rig = Rig::new().await;
    let bytes = b"sent twice\n";
    let source = rig.path("twice.txt");
    fs::write(&source, bytes).unwrap();
    let (node, blob, op) = (
        NodeId::new_random(),
        BlobId::new_random(),
        OperationId::new_random(),
    );
    uploads(&rig)
        .submit(Intention::new(
            Command {
                operation_id: op,
                vault_id: rig.seed.vault_id,
                action: Action::CreateFile {
                    node_id: node,
                    parent_id: rig.seed.root_id,
                    name: LogicalName::new("twice.txt").unwrap(),
                    version_id: VersionId::new_random(),
                    blob_id: blob,
                },
            },
            DataPlan::Upload { source },
        ))
        .await
        .unwrap();
    settle(&rig).await;
    assert_eq!(rig.operation(op).await.state, State::Complete);
    let content = |rig: &Rig| {
        let handle = rig.catalog.handle();
        let vault = rig.seed.vault_id;
        async move { handle.node_content(vault, node).await.unwrap() }
    };
    let first = content(&rig).await.copies[0].locator;
    // The same bytes under the same marker, as a resend would publish them.
    let SendOutcome::Confirmed(second) = rig
        .control(
            Marker::Data {
                vault_id: rig.seed.vault_id.into(),
                operation_id: op.into(),
                blob_id: blob.into(),
            }
            .to_string(),
            bytes.to_vec(),
        )
        .await
    else {
        panic!("second copy not confirmed");
    };
    let head = rig
        .catalog
        .handle()
        .vault(rig.seed.vault_id)
        .await
        .unwrap()
        .head_seq;

    let reconcile = reconciler(&rig);
    let work = rig.path("reconcile-work");
    let report = reconcile.reconcile(&rig.fake, &work, 100).await.unwrap();
    assert_eq!(report.copies_recorded, 1);
    assert_eq!(report.head_seq, head, "no new logical change");
    assert_eq!(report.counts.orphan_data, 0, "the resend is not an orphan");
    assert_eq!(report.counts.blobs, 1);
    let copies = content(&rig).await.copies;
    assert_eq!(copies.len(), 2);
    assert!(copies.iter().any(|copy| copy.locator == second));
    // Checked like any copy: same size, so available.
    assert!(
        copies
            .iter()
            .all(|copy| copy.availability == RemoteAvailability::Available)
    );
    // A second pass finds nothing new.
    assert_eq!(
        reconcile
            .reconcile(&rig.fake, &work, 100)
            .await
            .unwrap()
            .copies_recorded,
        0
    );

    // The first copy disappears: the download uses the spare one.
    rig.fake.delete(first);
    let cache = DownloadArea::open(&rig.path("cache")).unwrap();
    let downloads = DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache);
    let out = rig.path("out");
    fs::create_dir(&out).unwrap();
    let written = super::download_flow::export(&downloads, node, &out, &rig.fake)
        .await
        .unwrap();
    assert_eq!(fs::read(written).unwrap(), bytes);
}

/// A file in parts through the channel check (#87, P3): its parts are
/// checked like copies; a part sent twice becomes neither a whole copy nor
/// an orphan; a part deleted from the channel makes the file missing, and
/// its download stops at once without leaving a partial file.
#[tokio::test]
async fn a_file_in_parts_survives_the_channel_check_and_a_deleted_part_is_reported() {
    let rig = Rig::new().await;
    let bytes: Vec<u8> = (0..100 * 1024_u32).map(|i| (i % 251) as u8).collect();
    let source = rig.path("large.bin");
    fs::write(&source, &bytes).unwrap();
    let (node, op) = (NodeId::new_random(), OperationId::new_random());
    parts_uploads(&rig)
        .submit(Intention::new(
            Command {
                operation_id: op,
                vault_id: rig.seed.vault_id,
                action: Action::CreateFile {
                    node_id: node,
                    parent_id: rig.seed.root_id,
                    name: LogicalName::new("large.bin").unwrap(),
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
            },
            DataPlan::Upload { source },
        ))
        .await
        .unwrap();
    settle_with(&rig, parts_uploads(&rig)).await;
    assert_eq!(rig.operation(op).await.state, State::Complete);
    let content = |rig: &Rig| {
        let handle = rig.catalog.handle();
        let vault = rig.seed.vault_id;
        async move { handle.node_content(vault, node).await.unwrap() }
    };
    let parts = content(&rig).await.parts;
    assert_eq!(parts.len(), 3);

    let reconcile = Reconciler::new(rig.catalog.handle(), rig.chat(), parts_uploads(&rig));
    let work = rig.path("reconcile-work");
    let report = reconcile.reconcile(&rig.fake, &work, 100).await.unwrap();
    assert_eq!(report.counts.copies_available, 3);
    assert_eq!(report.counts.copies_unknown, 0);
    assert_eq!(report.counts.orphan_data, 0);
    assert_eq!(report.counts.blobs, 1);

    // Part 2 published again, as a resend would.
    let caption = rig
        .fake
        .fetch_message(parts[1].locator)
        .await
        .unwrap()
        .caption;
    let SendOutcome::Confirmed(_) = rig
        .control(caption, bytes[40 << 10..80 << 10].to_vec())
        .await
    else {
        panic!("second copy of part 2 not confirmed");
    };
    let report = reconcile.reconcile(&rig.fake, &work, 100).await.unwrap();
    assert_eq!(report.copies_recorded, 0, "a part is not a whole copy");
    assert_eq!(report.counts.orphan_data, 0, "nor an orphan");
    let after = content(&rig).await;
    assert!(after.copies.is_empty());
    assert_eq!(after.parts, {
        let mut checked = parts.clone();
        for part in &mut checked {
            part.availability = RemoteAvailability::Available;
        }
        checked
    });

    // Part 3 deleted from the channel.
    rig.fake.delete(parts[2].locator);
    assert!(
        reconcile
            .apply_deletion(parts[2].locator, true, false)
            .await
            .unwrap()
    );
    let page = rig
        .catalog
        .handle()
        .children(
            gramvault_catalog::queries::children::ChildrenQuery::new(
                rig.seed.vault_id,
                rig.seed.root_id,
            ),
            None,
        )
        .await
        .unwrap();
    let entry = page.items.iter().find(|item| item.node.id == node).unwrap();
    assert_eq!(entry.availability, Some(RemoteAvailability::Missing));
    let cache = DownloadArea::open(&rig.path("cache")).unwrap();
    let downloads = DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache);
    let out = rig.path("out");
    fs::create_dir(&out).unwrap();
    assert!(matches!(
        super::download_flow::export(&downloads, node, &out, &rig.fake).await,
        Err(DownloadError::NoCopy)
    ));
    assert_eq!(
        fs::read_dir(rig.path("cache").join("partial"))
            .unwrap()
            .count(),
        0,
        "nothing was downloaded"
    );
}

#[tokio::test]
async fn copies_deletions_altered_bytes_orphans_and_lost_access_are_reported() {
    let rig = Rig::new().await;
    let (kept, _) = known_file(&rig, "kept.txt", b"kept bytes\n", b"kept bytes\n").await;
    let (gone, gone_at) = known_file(&rig, "gone.txt", b"gone bytes\n", b"gone bytes\n").await;
    rig.fake.delete(gone_at);
    let (other, _) = known_file(&rig, "other.txt", b"short", b"a much longer document").await;
    // Same size, different bytes: only a full read can tell.
    let (altered, _) = known_file(&rig, "altered.txt", b"XXXXXXXXXXXX", b"genuine data").await;
    // A data document whose operation this catalog never knew.
    rig.control(
        Marker::Data {
            vault_id: rig.seed.vault_id.into(),
            operation_id: OperationId::new_random().into(),
            blob_id: BlobId::new_random().into(),
        }
        .to_string(),
        b"orphan".to_vec(),
    )
    .await;

    let work = rig.path("reconcile-work");
    let report = reconciler(&rig)
        .reconcile(&rig.fake, &work, 100)
        .await
        .unwrap();
    assert_eq!(report.access, Access::Ok);
    assert_eq!(report.copies_checked, 4);
    assert_eq!(
        availability(&rig, kept).await,
        RemoteAvailability::Available
    );
    assert_eq!(availability(&rig, gone).await, RemoteAvailability::Missing);
    assert_eq!(
        availability(&rig, other).await,
        RemoteAvailability::Inaccessible
    );
    assert_eq!(
        availability(&rig, altered).await,
        RemoteAvailability::Available
    );
    assert_eq!(report.counts.copies_missing, 1);
    assert_eq!(report.counts.copies_inaccessible, 1);
    assert_eq!(report.counts.orphan_data, 1);
    assert_eq!(report.counts.blobs, 4);

    // Reading discovers the altered bytes; the node stays in the catalog.
    let cache = DownloadArea::open(&rig.path("cache")).unwrap();
    let downloads = DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache);
    let out = rig.path("out");
    fs::create_dir(&out).unwrap();
    assert!(matches!(
        super::download_flow::export(&downloads, altered, &out, &rig.fake).await,
        Err(DownloadError::Corrupt)
    ));
    super::download_flow::export(&downloads, kept, &out, &rig.fake)
        .await
        .unwrap();
    assert!(
        rig.catalog
            .handle()
            .node(rig.seed.vault_id, altered)
            .await
            .unwrap()
            .is_some()
    );

    // Deletion updates: a cache removal keeps the reference.
    let (cached, cached_at) = known_file(&rig, "cached.txt", b"cached", b"cached").await;
    let reconcile = reconciler(&rig);
    assert!(
        !reconcile
            .apply_deletion(cached_at, false, true)
            .await
            .unwrap()
    );
    assert_eq!(
        availability(&rig, cached).await,
        RemoteAvailability::Unknown
    );
    assert!(
        reconcile
            .apply_deletion(cached_at, true, false)
            .await
            .unwrap()
    );
    assert_eq!(
        availability(&rig, cached).await,
        RemoteAvailability::Missing
    );

    // Permission lost: suspended, nothing changed, not reported as empty.
    rig.fake.deny(true);
    let denied = reconcile.reconcile(&rig.fake, &work, 100).await.unwrap();
    assert_eq!(denied.access, Access::Denied);
    assert_eq!(denied.head_seq, report.head_seq);
    assert_eq!(denied.counts.blobs, 5);
}

/// A check must not wait for, nor give up over, a send still being verified:
/// the queue owns that read.
#[tokio::test]
async fn a_send_still_being_verified_does_not_stop_the_check() {
    let rig = Rig::new().await;
    let source = rig.path("large.txt");
    fs::write(&source, b"still being read back").unwrap();
    let upload = uploads(&rig);
    let intention = Intention::new(
        Command {
            operation_id: OperationId::new_random(),
            vault_id: rig.seed.vault_id,
            action: Action::CreateFile {
                node_id: NodeId::new_random(),
                parent_id: rig.seed.root_id,
                name: LogicalName::new("large.txt").unwrap(),
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
        },
        DataPlan::Upload { source },
    );
    let id = intention.command.operation_id;
    upload.submit(intention).await.unwrap();
    // Stage, then send without a confirmation yet.
    upload.advance(id, 0, &rig.fake).await.unwrap();
    rig.fake.script([Mode::Pending]);
    upload.advance(id, 0, &rig.fake).await.unwrap();
    assert_eq!(rig.operation(id).await.next_step(), NextStep::ReconcileData);

    rig.fake.verification_running(true);
    let report = reconciler(&rig)
        .reconcile(&rig.fake, &rig.path("reconcile-work"), 100)
        .await
        .unwrap();
    assert_eq!(report.access, Access::Ok);
    assert!(report.scan.is_some());
    assert_eq!(report.still_ambiguous, 1);
    assert_eq!(rig.operation(id).await.next_step(), NextStep::ReconcileData);

    rig.fake.verification_running(false);
    let sent = rig.operation(id).await.transfer.unwrap();
    rig.fake.finish(sent.temporary_message_id.unwrap()).unwrap();
    let report = reconciler(&rig)
        .reconcile(&rig.fake, &rig.path("reconcile-work"), 100)
        .await
        .unwrap();
    assert_eq!(report.resolved_operations, 1);
}
