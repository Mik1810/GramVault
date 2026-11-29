use super::*;
use gramvault_app::{
    cache::{BlobCache, CacheConfig},
    operations::OperationService,
    recovery::{Access, Reconciler},
    transfers::{
        Clock as SchedulerClock, DownloadError, DownloadService, Limits, RetryPolicy, Scheduler,
        Stager, UploadService, UploadStep,
    },
};
use gramvault_catalog::{
    FileMetadata, outbox::OperationState as State, queries::RemoteAvailability,
};
use std::sync::Arc;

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

async fn settle(rig: &Rig) {
    let mut scheduler = Scheduler::new(
        uploads(rig),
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
    assert_eq!(report.counts.blobs_verified, 0, "nothing read yet");

    // Reading discovers the altered bytes; the node stays in the catalog.
    let cache = BlobCache::open(
        rig.catalog.handle(),
        rig.seed.vault_id,
        CacheConfig {
            root: rig.path("cache"),
            open_copies: rig.path("open-copies"),
            budget_bytes: 1 << 20,
        },
    )
    .unwrap();
    let downloads = DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache);
    assert!(matches!(
        downloads.fetch_node(altered, &rig.fake).await,
        Err(DownloadError::Corrupt)
    ));
    drop(downloads.fetch_node(kept, &rig.fake).await.unwrap());
    let counts = rig
        .catalog
        .handle()
        .recovery_counts(rig.seed.vault_id)
        .await
        .unwrap();
    assert_eq!(
        counts.blobs_verified, 1,
        "only the fully read, matching blob"
    );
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
