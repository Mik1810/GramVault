//! Restoring an earlier version of a file (#115): a new version that refers
//! to content already on the channel.
use super::*;
use gramvault_app::{
    cache::ExportOutcome,
    recovery::{CheckpointOptions, create_checkpoint, restore},
    transfers::{
        Clock as SchedulerClock, DownloadError, Limits, RetryPolicy, Scheduler, Stager,
        UploadService,
    },
    usecases::{FileOps, OpsError},
};
use gramvault_catalog::{
    CatalogError, CatalogReader,
    content::{ContentRef, FileVersions},
    downloads::DownloadChange,
    queries::RemoteAvailability,
};
use gramvault_domain::{DomainError, Node, Revision};
use gramvault_protocol::{crypto::ArchiveKey, limits::CheckpointBudget};
use std::sync::Arc;

struct Zero;
impl SchedulerClock for Zero {
    fn now_ms(&self) -> i64 {
        0
    }
}

/// An archive with one file, uploaded for real through the queue.
struct Bench {
    rig: Rig,
    key: Option<Arc<ArchiveKey>>,
}

impl Bench {
    async fn new() -> Self {
        Self {
            rig: Rig::new().await,
            key: None,
        }
    }

    async fn encrypted() -> Self {
        let key = Arc::new(ArchiveKey::generate());
        let rig = Rig::with_recipient(Some(key.recipient_sha256().into())).await;
        rig.catalog
            .handle()
            .unlock(rig.seed.vault_id, key.clone())
            .await
            .unwrap();
        Self {
            rig,
            key: Some(key),
        }
    }

    fn vault(&self) -> VaultId {
        self.rig.seed.vault_id
    }

    fn ops(&self) -> FileOps {
        FileOps::new(self.rig.catalog.handle(), self.vault())
    }

    /// Files over 180 KiB go in parts of 96 KiB: 220 KiB in three.
    fn uploads(&self) -> UploadService {
        let root = self.rig.path("staging-files");
        fs::create_dir_all(&root).unwrap();
        let mut stager = Stager::new(root, 1 << 20, 0, 180 << 10)
            .unwrap()
            .with_part_size(96 << 10);
        if let Some(key) = &self.key {
            stager = stager.with_archive_key(key.clone());
        }
        UploadService::new(self.rig.catalog.handle(), self.vault(), stager)
    }

    async fn settle(&self) {
        let mut scheduler = Scheduler::new(
            self.uploads(),
            self.rig.catalog.handle(),
            &self.rig.fake,
            Arc::new(Zero),
            Limits::default(),
            RetryPolicy::default(),
        );
        scheduler.rebuild().await.unwrap();
        scheduler.run_until_idle(0).await.unwrap();
    }

    async fn send(&self, action: Action, bytes: &[u8]) {
        let source = self.rig.path(&format!("source-{}", uuid::Uuid::new_v4()));
        fs::write(&source, bytes).unwrap();
        let command = Command {
            operation_id: OperationId::new_random(),
            vault_id: self.vault(),
            action,
        };
        let id = command.operation_id;
        self.uploads()
            .submit(Intention::new(command, DataPlan::Upload { source }))
            .await
            .unwrap();
        self.settle().await;
        assert_eq!(self.rig.operation(id).await.state, OperationState::Complete);
    }

    async fn upload(&self, name: &str, bytes: &[u8]) -> NodeId {
        let node_id = NodeId::new_random();
        self.send(
            Action::CreateFile {
                node_id,
                parent_id: self.rig.seed.root_id,
                name: LogicalName::new(name).unwrap(),
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
            bytes,
        )
        .await;
        node_id
    }

    async fn new_version(&self, node: NodeId, bytes: &[u8]) {
        let expected_revision = self.node(node).await.revision;
        self.send(
            Action::AddFileVersion {
                node_id: node,
                expected_revision,
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
            bytes,
        )
        .await;
    }

    async fn node(&self, id: NodeId) -> Node {
        self.rig
            .catalog
            .handle()
            .node(self.vault(), id)
            .await
            .unwrap()
            .unwrap()
    }

    async fn content(&self, node: NodeId) -> ContentRef {
        self.rig
            .catalog
            .handle()
            .node_content(self.vault(), node)
            .await
            .unwrap()
    }

    fn sql(&self, sql: &str) -> i64 {
        Connection::open(self.rig.path("catalog.sqlite3"))
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    /// The version `node` has now.
    fn current(&self, node: NodeId) -> VersionId {
        let bytes: Vec<u8> = Connection::open(self.rig.path("catalog.sqlite3"))
            .unwrap()
            .query_row(
                "SELECT current_version_id FROM nodes WHERE node_id=?1",
                [node.as_bytes()],
                |row| row.get(0),
            )
            .unwrap();
        VersionId::from_bytes(bytes.try_into().unwrap()).unwrap()
    }

    async fn mark(&self, content: &ContentRef, state: RemoteAvailability) {
        let locator = match content.parts.last() {
            Some(part) => part.locator,
            None => content.copies[0].locator,
        };
        self.rig
            .catalog
            .handle()
            .mark_remote(self.vault(), locator, state, time())
            .await
            .unwrap();
    }

    /// A file with content A, then B: the file, the version and content of A.
    async fn two_versions(&self, a: &[u8], b: &[u8]) -> (NodeId, VersionId, ContentRef) {
        let node = self.upload("notes.txt", a).await;
        let (version, content) = (self.current(node), self.content(node).await);
        self.new_version(node, b).await;
        assert_ne!(self.content(node).await.blob_id, content.blob_id);
        (node, version, content)
    }
}

#[tokio::test]
async fn an_earlier_version_is_restored_without_sending_its_data_again() {
    let bench = Bench::new().await;
    let (node, first, a) = bench.two_versions(b"content A", b"content B").await;
    let options = CheckpointOptions::default();
    let checkpoint = async |work: &str| {
        create_checkpoint(
            &bench.rig.catalog.handle(),
            bench.vault(),
            &bench.rig.fake,
            &bench.rig.path(work),
            &options,
        )
        .await
        .unwrap()
        .root
    };
    let before = checkpoint("before").await;
    let sent = bench.rig.fake.requests();
    let seen = bench.node(node).await.revision;
    let queued = bench
        .ops()
        .restore_version(node, first, seen, VersionId::new_random())
        .await
        .unwrap();
    assert!(!queued.intention.data.requires_upload());
    bench.settle().await;
    let id = queued.intention.command.operation_id;
    let done = bench.rig.operation(id).await;
    assert_eq!(done.state, OperationState::Complete);
    assert_eq!(bench.rig.fake.requests(), sent + 1, "only the event");
    let event = ValidatedEvent::parse(&done.event.unwrap().bytes).unwrap();
    assert!(matches!(
        event.event.mutation,
        Mutation::FileVersionAdd(ref add) if matches!(add.blob, BlobRef::Existing { .. })
    ));
    assert_eq!(bench.content(node).await.blob_id, a.blob_id);
    assert_ne!(bench.current(node), first, "a new version, not the old one");
    assert_eq!(bench.sql("SELECT count(*) FROM versions"), 3);
    assert_eq!(bench.sql("SELECT count(*) FROM blobs"), 2);
    assert_ne!(bench.node(node).await.revision, seen);

    // The same archive from the events after a checkpoint, and from a
    // checkpoint taken after the restore.
    let after = checkpoint("after").await;
    for root in [before, after] {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Rig::open_catalog(dir.path());
        restore(
            &catalog.handle(),
            &bench.rig.seed,
            &bench.rig.fake,
            &[root],
            &dir.path().join("work"),
            &CheckpointBudget::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            checkpoint_flow::snapshot_of(&dir.path().join("catalog.sqlite3")),
            checkpoint_flow::snapshot_of(&bench.rig.path("catalog.sqlite3"))
        );
        // Nothing was checked yet there: the content counts as usable.
        let old = catalog
            .handle()
            .version_content(bench.vault(), node, first)
            .await
            .unwrap();
        assert_eq!(old.copies[0].availability, RemoteAvailability::Unknown);
        assert!(old.usable());
        // Until its check finds it gone.
        catalog
            .handle()
            .mark_remote(
                bench.vault(),
                old.copies[0].locator,
                RemoteAvailability::Missing,
                time(),
            )
            .await
            .unwrap();
        let old = catalog
            .handle()
            .version_content(bench.vault(), node, first)
            .await
            .unwrap();
        assert!(!old.usable());
        catalog.close().unwrap();
    }
}

#[tokio::test]
async fn a_restore_is_refused_when_the_file_is_not_as_the_user_saw_it() {
    let bench = Bench::new().await;
    let (node, first, _) = bench.two_versions(b"content A", b"content B").await;
    let other = bench.upload("other.txt", b"content C").await;
    let seen = bench.node(node).await.revision;
    let queue = "SELECT count(*) FROM operations";
    let queued = bench.sql(queue);

    // The content it already has, and the version of another file.
    let current = bench.current(node);
    assert!(matches!(
        bench
            .ops()
            .restore_version(node, current, seen, VersionId::new_random())
            .await,
        Err(OpsError::VersionCurrent)
    ));
    let foreign = bench.current(other);
    assert!(matches!(
        bench
            .ops()
            .restore_version(node, foreign, seen, VersionId::new_random())
            .await,
        Err(OpsError::VersionChanged)
    ));
    assert!(matches!(
        bench
            .ops()
            .restore_version(NodeId::new_random(), first, seen, VersionId::new_random())
            .await,
        Err(OpsError::MissingNode)
    ));
    assert_eq!(bench.sql(queue), queued, "nothing was queued");

    // A change still waiting, then the same change confirmed.
    bench
        .ops()
        .rename(node, LogicalName::new("renamed.txt").unwrap())
        .await
        .unwrap();
    assert!(matches!(
        bench
            .ops()
            .restore_version(node, first, seen, VersionId::new_random())
            .await,
        Err(OpsError::Unconfirmed)
    ));
    bench.settle().await;
    assert!(matches!(
        bench
            .ops()
            .restore_version(node, first, seen, VersionId::new_random())
            .await,
        Err(OpsError::VersionChanged)
    ));

    // In the trash, even with its revision of now.
    bench.ops().trash(node).await.unwrap();
    bench.settle().await;
    let seen = bench.node(node).await.revision;
    assert!(matches!(
        bench
            .ops()
            .restore_version(node, first, seen, VersionId::new_random())
            .await,
        Err(OpsError::Catalog(CatalogError::Domain(
            DomainError::Conflict { .. }
        )))
    ));
}

#[tokio::test]
async fn a_restore_waits_for_the_job_on_the_folder_of_the_file() {
    let bench = Bench::new().await;
    let (node, first, _) = bench.two_versions(b"content A", b"content B").await;
    let folder = NodeId::new_random();
    bench
        .rig
        .enqueue(
            OperationId::new_random(),
            Action::CreateDirectory {
                node_id: folder,
                parent_id: bench.rig.seed.root_id,
                name: LogicalName::new("Docs").unwrap(),
            },
            DataPlan::None,
        )
        .await;
    bench.settle().await;
    bench.ops().move_to(node, folder).await.unwrap();
    bench.settle().await;
    let seen = bench.node(node).await.revision;
    bench.ops().trash(folder).await.unwrap();
    assert!(matches!(
        bench
            .ops()
            .restore_version(node, first, seen, VersionId::new_random())
            .await,
        Err(OpsError::Leased { .. })
    ));
}

#[tokio::test]
async fn content_gone_from_the_channel_closes_the_restore_and_the_queue_goes_on() {
    // Found missing before the restore is prepared, or only when its event
    // is about to be frozen.
    for prepared in [false, true] {
        let bench = Bench::new().await;
        let (node, first, a) = bench.two_versions(b"content A", b"content B").await;
        let seen: Revision = bench.node(node).await.revision;
        let restored = bench
            .ops()
            .restore_version(node, first, seen, VersionId::new_random())
            .await
            .unwrap();
        let id = restored.intention.command.operation_id;
        if prepared {
            bench.rig.change(id, OperationChange::MetadataReady).await;
        }
        bench.mark(&a, RemoteAvailability::Missing).await;
        let next = OperationId::new_random();
        bench
            .rig
            .enqueue(
                next,
                Action::CreateDirectory {
                    node_id: NodeId::new_random(),
                    parent_id: bench.rig.seed.root_id,
                    name: LogicalName::new("after").unwrap(),
                },
                DataPlan::None,
            )
            .await;
        bench.settle().await;
        let failed = bench.rig.operation(id).await;
        assert_eq!(failed.state, OperationState::Failed, "prepared: {prepared}");
        assert_eq!(failed.failure, Some(FailureCode::Precondition));
        assert!(failed.event.is_none());
        assert_eq!(
            bench.rig.operation(next).await.state,
            OperationState::Complete,
            "the operation after it goes on"
        );
        assert_eq!(bench.node(node).await.revision, seen);

        // Asked again it is refused at once; once the content is back, the
        // same version and content are queued again.
        assert!(matches!(
            bench
                .ops()
                .restore_version(node, first, seen, VersionId::new_random())
                .await,
            Err(OpsError::VersionUnavailable)
        ));
        let Action::AddFileVersion {
            version_id,
            blob_id,
            ..
        } = failed.intention.command.action
        else {
            unreachable!()
        };
        assert!(matches!(
            bench
                .ops()
                .restore_content(node, blob_id, version_id, seen)
                .await,
            Err(OpsError::VersionUnavailable)
        ));
        bench.mark(&a, RemoteAvailability::Unknown).await;
        bench
            .ops()
            .restore_content(node, blob_id, version_id, seen)
            .await
            .unwrap();
        bench.settle().await;
        assert_eq!(bench.current(node), version_id);
        assert_eq!(bench.content(node).await.blob_id, a.blob_id);
        // Never twice: the file changed since.
        assert!(matches!(
            bench
                .ops()
                .restore_content(node, blob_id, version_id, seen)
                .await,
            Err(OpsError::VersionChanged)
        ));
    }
}

#[tokio::test]
async fn files_in_parts_and_encrypted_archives_restore_the_same_content() {
    let large: Vec<u8> = (0..220 * 1024_u32).map(|i| (i % 251) as u8).collect();
    for (encrypted, bytes) in [
        (false, large.clone()),
        (true, large),
        (true, b"content A".to_vec()),
    ] {
        let bench = if encrypted {
            Bench::encrypted().await
        } else {
            Bench::new().await
        };
        let (node, first, a) = bench.two_versions(&bytes, b"content B").await;
        assert_eq!(a.parts.is_empty(), bytes.len() < 1024);
        assert_eq!(a.stored.is_some(), encrypted && a.parts.is_empty());
        let seen = bench.node(node).await.revision;
        // One part missing is enough to refuse it.
        bench.mark(&a, RemoteAvailability::Inaccessible).await;
        assert!(matches!(
            bench
                .ops()
                .restore_version(node, first, seen, VersionId::new_random())
                .await,
            Err(OpsError::VersionUnavailable)
        ));
        bench.mark(&a, RemoteAvailability::Available).await;
        let sent = bench.rig.fake.requests();
        bench
            .ops()
            .restore_version(node, first, seen, VersionId::new_random())
            .await
            .unwrap();
        bench.settle().await;
        assert_eq!(bench.rig.fake.requests(), sent + 1, "only the event");
        let now = bench.content(node).await;
        assert_eq!(
            (now.blob_id, now.sha256, now.stored, now.parts.len()),
            (a.blob_id, a.sha256, a.stored, a.parts.len())
        );
    }
}

#[tokio::test]
async fn deleting_a_restored_file_for_good_keeps_content_other_files_use() {
    let bench = Bench::new().await;
    let (node, first, a) = bench.two_versions(b"content A", b"content B").await;
    let b = bench.content(node).await.blob_id;
    // Another file with content A too.
    let twin = bench.upload("twin.txt", b"content A").await;
    assert_eq!(bench.content(twin).await.blob_id, a.blob_id);
    bench.new_version(twin, b"content D").await;
    let twin_first: Vec<u8> = Connection::open(bench.rig.path("catalog.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT version_id FROM versions WHERE node_id=?1 AND blob_id=?2",
            [&twin.as_bytes()[..], &a.blob_id.as_bytes()[..]],
            |row| row.get(0),
        )
        .unwrap();
    let twin_first = VersionId::from_bytes(twin_first.try_into().unwrap()).unwrap();

    let seen = bench.node(node).await.revision;
    bench
        .ops()
        .restore_version(node, first, seen, VersionId::new_random())
        .await
        .unwrap();
    // Not while the restore waits.
    assert!(matches!(
        bench.ops().trash(node).await,
        Err(OpsError::Unconfirmed)
    ));
    bench.settle().await;
    bench.ops().trash(node).await.unwrap();
    bench.settle().await;
    bench.ops().purge(Some(vec![node]), true).await.unwrap();
    bench.settle().await;

    let handle = bench.rig.catalog.handle();
    assert!(matches!(
        handle.blob_content(bench.vault(), b).await,
        Err(CatalogError::NotFound)
    ));
    let seen = bench.node(twin).await.revision;
    bench
        .ops()
        .restore_version(twin, twin_first, seen, VersionId::new_random())
        .await
        .unwrap();
    bench.settle().await;
    assert_eq!(bench.content(twin).await.blob_id, a.blob_id);
}

fn listed(bench: &Bench, node: NodeId) -> Result<FileVersions, CatalogError> {
    CatalogReader::open(&bench.rig.path("catalog.sqlite3"))
        .unwrap()
        .file_versions(bench.vault(), node)
}

#[tokio::test]
async fn the_versions_of_a_file_are_listed_with_what_can_be_done() {
    let bench = Bench::new().await;
    let (node, first, a) = bench.two_versions(b"content A", b"longer content B").await;
    let second = bench.current(node);
    bench.mark(&a, RemoteAvailability::Missing).await;
    let list = listed(&bench, node).unwrap();
    assert_eq!(list.revision, bench.node(node).await.revision);
    let shown = |list: &FileVersions| {
        list.versions
            .iter()
            .map(|v| (v.version, v.size, v.current, v.same_as_current, v.usable))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shown(&list),
        [
            (second, 16, true, true, true),
            (first, 9, false, false, false)
        ]
    );

    // Restored: three versions, two of them the same content.
    bench.mark(&a, RemoteAvailability::Available).await;
    let added = VersionId::new_random();
    bench
        .ops()
        .restore_version(node, first, list.revision, added)
        .await
        .unwrap();
    bench.settle().await;
    // Dates come from the clocks of the PCs: the current one stays first.
    Connection::open(bench.rig.path("catalog.sqlite3"))
        .unwrap()
        .execute_batch(&format!(
            "UPDATE versions SET created_at='2026-01-03T00:00:00Z';
             UPDATE versions SET created_at='2026-01-03T00:00:00.5Z' WHERE version_id=x'{}';
             UPDATE versions SET created_at='2026-01-01T00:00:00Z' WHERE version_id=x'{}'",
            first.as_uuid().simple(),
            added.as_uuid().simple()
        ))
        .unwrap();
    assert_eq!(
        shown(&listed(&bench, node).unwrap()),
        [
            (added, 9, true, true, true),
            (first, 9, false, true, true),
            (second, 16, false, false, true)
        ]
    );
    // Each one's own content, for the File Explorer folder (#119).
    let reader = CatalogReader::open(&bench.rig.path("catalog.sqlite3")).unwrap();
    for (version, size) in [(first, 9), (second, 16)] {
        let content = reader.version_content(bench.vault(), node, version);
        assert_eq!(content.unwrap().size, size);
    }
    let other = VersionId::new_random();
    assert!(matches!(
        reader.version_content(bench.vault(), node, other),
        Err(CatalogError::NotFound)
    ));
    for not_a_file in [bench.rig.seed.root_id, NodeId::new_random()] {
        assert!(matches!(
            listed(&bench, not_a_file),
            Err(CatalogError::NotFound)
        ));
    }
}

/// Takes the first waiting download as the runner does, under the name it
/// finds free, and writes it.
async fn save_next(bench: &Bench, out: &Path) -> Result<PathBuf, DownloadError> {
    let catalog = bench.rig.catalog.handle();
    let vault = bench.vault();
    let next = async || catalog.downloads(vault, true, 1).await.unwrap().remove(0);
    let job = next().await;
    for change in [
        DownloadChange::Start(job.id),
        DownloadChange::Target(job.id, job.name.clone()),
    ] {
        catalog.change_download(vault, change).await.unwrap();
    }
    let mut downloads = download_flow::service(&bench.rig);
    if let Some(key) = &bench.key {
        downloads = downloads.with_archive_key(key.clone());
    }
    let saved = downloads
        .export_queued(&next().await, &bench.rig.fake)
        .await;
    catalog
        .change_download(
            vault,
            DownloadChange::Finish {
                job: job.id,
                ok: saved.is_ok(),
                result: serde_json::json!({}),
                at: time(),
            },
        )
        .await
        .unwrap();
    saved.map(|outcome| match outcome {
        ExportOutcome::Written(path) => {
            assert_eq!(path.parent(), Some(out));
            path
        }
        ExportOutcome::Skipped(path) => panic!("{path:?} was free"),
    })
}

const LABEL: &str = "versione 2026-12-24 18.30";

#[tokio::test]
async fn an_earlier_version_is_saved_beside_the_file_under_its_own_name() {
    let large = |byte: u8| vec![byte; 220 << 10];
    for (bench, a, b) in [
        (Bench::new().await, b"content A".to_vec(), b"B".to_vec()),
        (Bench::encrypted().await, large(1), large(2)),
    ] {
        let node = bench.upload("notes.txt", &a).await;
        let first = bench.current(node);
        let out = bench.rig.path("Downloads");
        fs::create_dir_all(&out).unwrap();
        let catalog = bench.rig.catalog.handle();
        let version = async |id| {
            bench
                .ops()
                .download_version(node, id, LABEL, out.clone(), time())
                .await
        };
        // Queued while its content was the current one, and still waiting.
        let plain = DownloadChange::Enqueue {
            nodes: vec![node],
            destination: out.clone(),
            at: time(),
        };
        catalog.change_download(bench.vault(), plain).await.unwrap();
        bench.new_version(node, &b).await;
        assert!(version(first).await.unwrap());
        assert!(!version(first).await.unwrap(), "the same one waits already");
        let jobs = catalog.downloads(bench.vault(), true, 9).await.unwrap();
        assert_eq!(
            jobs.iter().map(|job| job.earlier).collect::<Vec<_>>(),
            [false, true]
        );

        let saved = save_next(&bench, &out).await.unwrap();
        assert_eq!(saved, out.join("notes.txt"));
        let saved = save_next(&bench, &out).await.unwrap();
        assert_eq!(saved, out.join(format!("notes ({LABEL}).txt")));
        assert_eq!(fs::read(saved).unwrap(), a);
        // The file itself is as it was.
        assert_ne!(bench.current(node), first);
    }
}

#[tokio::test]
async fn a_version_that_is_not_there_is_not_queued() {
    let bench = Bench::new().await;
    let (node, first, a) = bench.two_versions(b"content A", b"content B").await;
    let other = bench.upload("other.txt", b"other").await;
    let out = bench.rig.path("Downloads");
    let ask = async |node, version| {
        bench
            .ops()
            .download_version(node, version, LABEL, out.clone(), time())
            .await
    };
    assert!(matches!(
        ask(other, first).await,
        Err(OpsError::VersionChanged)
    ));
    assert!(matches!(
        ask(NodeId::new_random(), first).await,
        Err(OpsError::MissingNode)
    ));
    bench.mark(&a, RemoteAvailability::Missing).await;
    assert!(matches!(
        ask(node, first).await,
        Err(OpsError::VersionUnavailable)
    ));
    let catalog = bench.rig.catalog.handle();
    assert_eq!(catalog.download_count(bench.vault()).await.unwrap(), 0);
}

/// Deleted for good while its download waits: that download fails and the
/// next goes on; content another file uses is still saved.
#[tokio::test]
async fn a_file_deleted_for_good_fails_only_its_own_downloads() {
    let bench = Bench::new().await;
    let (node, first, _) = bench.two_versions(b"content A", b"content B").await;
    let second = bench.current(node);
    let twin = bench.upload("twin.txt", b"content B").await;
    let out = bench.rig.path("Downloads");
    fs::create_dir_all(&out).unwrap();
    for (node, version) in [(node, first), (node, second), (twin, bench.current(twin))] {
        bench
            .ops()
            .download_version(node, version, LABEL, out.clone(), time())
            .await
            .unwrap();
    }
    bench.ops().trash(node).await.unwrap();
    bench.settle().await;
    bench.ops().purge(Some(vec![node]), false).await.unwrap();
    bench.settle().await;
    assert!(matches!(listed(&bench, node), Err(CatalogError::NotFound)));

    assert!(matches!(
        save_next(&bench, &out).await,
        Err(DownloadError::Catalog(CatalogError::NotFound))
    ));
    for name in ["notes", "twin"] {
        let saved = save_next(&bench, &out).await.unwrap();
        assert_eq!(saved, out.join(format!("{name} ({LABEL}).txt")));
        assert_eq!(fs::read(saved).unwrap(), b"content B");
    }
}
