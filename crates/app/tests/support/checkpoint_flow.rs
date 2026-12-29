use super::*;
use gramvault_app::{
    folders::ImportService,
    recovery::{
        CheckpointJob, CheckpointOptions, CheckpointStep, RecoveryError, RestoreSource,
        create_checkpoint, restore,
    },
    transfers::{Clock as SchedulerClock, Limits, RetryPolicy, Scheduler, Stager, UploadService},
    usecases::{FileOps, Started},
};
use gramvault_catalog::{CatalogError, history::MarkerType};
use gramvault_protocol::{
    caption::MarkerV2, checkpoint::ValidatedCheckpointRoot, crypto::ArchiveKey,
    limits::CheckpointBudget, scalars::WireId,
};
use std::sync::Arc;

struct Zero;
impl SchedulerClock for Zero {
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
        Arc::new(Zero),
        Limits::default(),
        RetryPolicy::default(),
    );
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
}

/// A small archive with folders, files, a trashed file and their versions.
pub(super) async fn archive(rig: &Rig) -> NodeId {
    let src = rig.path("Photos");
    fs::create_dir_all(src.join("2026")).unwrap();
    fs::write(src.join("cover.jpg"), b"cover bytes").unwrap();
    fs::write(src.join("2026/beach.jpg"), [5_u8; 700]).unwrap();
    fs::write(src.join("2026/notes.txt"), b"notes").unwrap();
    let importer = ImportService::new(rig.catalog.handle(), uploads(rig));
    let started = importer
        .import_folder(&src, rig.seed.root_id)
        .await
        .unwrap();
    settle(rig).await;
    // The summary closes the import job and releases its lease.
    assert_eq!(importer.summary(started.job).await.unwrap().pending, 0);
    let notes = rig
        .catalog
        .handle()
        .children(
            gramvault_catalog::queries::children::ChildrenQuery::new(
                rig.seed.vault_id,
                rig.catalog
                    .handle()
                    .children(
                        gramvault_catalog::queries::children::ChildrenQuery::new(
                            rig.seed.vault_id,
                            started.root,
                        ),
                        None,
                    )
                    .await
                    .unwrap()
                    .items
                    .into_iter()
                    .find(|e| e.node.name.as_ref().unwrap().as_str() == "2026")
                    .unwrap()
                    .node
                    .id,
            ),
            None,
        )
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|e| e.node.name.as_ref().unwrap().as_str() == "notes.txt")
        .unwrap()
        .node
        .id;
    assert!(matches!(
        FileOps::new(rig.catalog.handle(), rig.seed.vault_id)
            .trash(notes)
            .await
            .unwrap(),
        Started::Operation(_)
    ));
    settle(rig).await;
    started.root
}

pub(super) fn snapshot_of(path: &Path) -> Vec<Vec<Vec<Value>>> {
    let conn =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    [
        "SELECT node_id,parent_id,kind,name,name_key,revision,current_version_id,deleted_at FROM nodes ORDER BY node_id",
        "SELECT version_id,node_id,blob_id,created_at FROM versions ORDER BY version_id",
        "SELECT blob_id,sha256,size FROM blobs ORDER BY blob_id",
        "SELECT blob_id,chat_id,message_id FROM remote_objects ORDER BY blob_id,chat_id,message_id",
        "SELECT vault_id,head_seq,head_hash,root_id,writer_id FROM vaults ORDER BY vault_id",
        "SELECT * FROM applied_events ORDER BY seq",
    ]
    .into_iter()
    .map(|sql| {
        let mut statement = conn.prepare(sql).unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| (0..columns).map(|c| row.get(c)).collect())
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    })
    .collect()
}

pub(super) struct Target {
    dir: tempfile::TempDir,
    catalog: Catalog,
}

pub(super) fn target() -> Target {
    let dir = tempfile::tempdir().unwrap();
    let catalog = Rig::open_catalog(dir.path());
    Target { dir, catalog }
}

impl Target {
    pub(super) async fn restore_from(
        &self,
        rig: &Rig,
        candidates: &[RemoteLocator],
    ) -> gramvault_app::recovery::RestoreReport {
        restore(
            &self.catalog.handle(),
            &rig.seed,
            &rig.fake,
            candidates,
            &self.dir.path().join("work"),
            &CheckpointBudget::default(),
            None,
        )
        .await
        .unwrap()
    }

    pub(super) fn snapshot(&self) -> Vec<Vec<Vec<Value>>> {
        snapshot_of(&self.dir.path().join("catalog.sqlite3"))
    }
}

pub(super) fn small_parts() -> CheckpointOptions {
    CheckpointOptions {
        part_bytes: 900,
        ..CheckpointOptions::default()
    }
}

async fn head(rig: &Rig) -> u64 {
    rig.catalog
        .handle()
        .vault(rig.seed.vault_id)
        .await
        .unwrap()
        .head_seq
}

#[tokio::test]
async fn a_checkpoint_and_later_events_restore_the_same_catalog_in_a_new_directory() {
    let rig = Rig::new().await;
    let folder = archive(&rig).await;
    let checkpoint = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap();
    assert!(checkpoint.parts > 1, "several parts: {}", checkpoint.parts);
    assert_eq!(checkpoint.seq, head(&rig).await);
    let recorded = rig
        .catalog
        .handle()
        .checkpoints(rig.seed.vault_id)
        .await
        .unwrap();
    assert_eq!(recorded[0].state, "complete");
    assert_eq!(recorded[0].root, Some(checkpoint.root.message_id));
    // Work continues after the checkpoint.
    FileOps::new(rig.catalog.handle(), rig.seed.vault_id)
        .rename(folder, LogicalName::new("Photos 2026").unwrap())
        .await
        .unwrap();
    settle(&rig).await;

    let restored = target();
    let report = restored.restore_from(&rig, &[checkpoint.root]).await;
    assert_eq!(
        report.source,
        RestoreSource::Checkpoint {
            root: checkpoint.root,
            seq: checkpoint.seq
        }
    );
    assert!(report.rejected.is_empty());
    // The restored catalog records the checkpoint it started from.
    let kept = restored
        .catalog
        .handle()
        .checkpoints(rig.seed.vault_id)
        .await
        .unwrap();
    assert_eq!(
        kept.iter()
            .map(|c| (c.seq, c.root, c.state.as_str()))
            .collect::<Vec<_>>(),
        vec![(checkpoint.seq, Some(checkpoint.root.message_id), "complete")]
    );
    assert_eq!(report.head_seq, head(&rig).await);
    assert_eq!(report.unresolved_events, 0);
    assert!(
        !report.writable,
        "opened read-only until the writer is confirmed"
    );
    assert_eq!(
        restored.snapshot(),
        snapshot_of(&rig.path("catalog.sqlite3"))
    );
}

#[tokio::test]
async fn encrypted_checkpoint_and_later_event_restore_through_gv2_history() {
    let key = Arc::new(ArchiveKey::generate());
    let wrong_key = Arc::new(ArchiveKey::generate());
    let rig = Rig::with_recipient(Some(key.recipient_sha256().into())).await;
    let catalog = rig.catalog.handle();
    let vault = rig.seed.vault_id;
    catalog.unlock(vault, key.clone()).await.unwrap();

    let operations = gramvault_app::operations::OperationService::new(catalog.clone());
    let folder = NodeId::new_random();
    operations
        .submit(operations.draft(
            vault,
            Action::CreateDirectory {
                node_id: folder,
                parent_id: rig.seed.root_id,
                name: LogicalName::new("Private directory").unwrap(),
            },
            DataPlan::None,
        ))
        .await
        .unwrap();
    settle(&rig).await;
    assert_eq!(head(&rig).await, 1);

    let work = rig.path("checkpoint-work");
    let make_options = |archive_key| CheckpointOptions {
        key: archive_key,
        ..small_parts()
    };
    assert!(matches!(
        create_checkpoint(&catalog, vault, &rig.fake, &work, &make_options(None)).await,
        Err(RecoveryError::Catalog(CatalogError::Locked))
    ));
    assert!(matches!(
        create_checkpoint(
            &catalog,
            vault,
            &rig.fake,
            &work,
            &make_options(Some(wrong_key.clone())),
        )
        .await,
        Err(RecoveryError::Catalog(CatalogError::WrongKey))
    ));
    // Published in steps, with every confirmation late.
    let checkpoint = {
        let options = make_options(Some(key.clone()));
        let mut job = CheckpointJob::prepare(&catalog, vault, &work, &options)
            .await
            .unwrap();
        loop {
            rig.fake.script([Mode::Pending]);
            match job.step(&catalog, &rig.fake).await.unwrap() {
                CheckpointStep::Waiting => rig.fake.finish_all(),
                CheckpointStep::Sent => {}
                CheckpointStep::Done(report) => break report,
            }
        }
    };
    // A pause left over from the last step must not catch the next send.
    rig.fake.clear_script();
    assert_eq!(checkpoint.seq, 1);
    let root_doc = rig.fake.fetch_message(checkpoint.root).await.unwrap();
    assert!(root_doc.caption.starts_with("GV2 CHECKPOINT "));
    let root_path = rig.path("remote-root.age");
    rig.fake
        .download_document(checkpoint.root, root_path.clone(), root_doc.size)
        .await
        .unwrap();
    let root_bytes = fs::read(root_path).unwrap();
    assert!(ValidatedCheckpointRoot::parse(&root_bytes).is_err());
    let root = ValidatedCheckpointRoot::open(&root_bytes, &key).unwrap();
    for part in &root.root.parts {
        let msg = rig.fake.fetch_message(part.remote).await.unwrap();
        assert!(msg.caption.starts_with("GV2 CHECKPOINT_PART "));
        let part_path = rig.path("remote-part.age");
        rig.fake
            .download_document(part.remote, part_path.clone(), msg.size)
            .await
            .unwrap();
        let sealed = fs::read(&part_path).unwrap();
        assert_eq!(gramvault_protocol::sha256(&sealed), part.sha256);
        assert!(sealed.starts_with(b"age-encryption.org/v1\n"));
        fs::remove_file(part_path).unwrap();
    }

    let SendOutcome::Confirmed(key_doc) = rig
        .fake
        .send_document(Document {
            chat: rig.chat(),
            caption: MarkerV2::Key {
                vault_id: vault.into(),
                key_id: WireId::from_uuid(uuid(91)).unwrap(),
            }
            .to_string(),
            source: DocumentSource::Control(b"opaque key document".to_vec()),
            name: None,
            whole: None,
        })
        .await
    else {
        panic!("fake key document should be confirmed");
    };
    FileOps::new(catalog.clone(), vault)
        .rename(folder, LogicalName::new("Renamed directory").unwrap())
        .await
        .unwrap();
    settle(&rig).await;
    assert_eq!(head(&rig).await, 2);
    let messages = rig.fake.history_page(rig.chat(), None, 100).await.unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|msg| msg.caption.starts_with("GV2 EVENT "))
            .count(),
        2
    );

    let restored = target();
    let restore_from = |archive_key| {
        let handle = restored.catalog.handle();
        let work = restored.dir.path().join("work");
        let rig = &rig;
        async move {
            restore(
                &handle,
                &rig.seed,
                &rig.fake,
                &[checkpoint.root],
                &work,
                &CheckpointBudget::default(),
                archive_key,
            )
            .await
        }
    };
    assert!(matches!(
        restore_from(Some(wrong_key)).await,
        Err(RecoveryError::Catalog(CatalogError::WrongKey))
    ));
    let report = restore_from(Some(key.clone())).await.unwrap();
    assert_eq!(
        report.source,
        RestoreSource::Checkpoint {
            root: checkpoint.root,
            seq: 1
        }
    );
    assert_eq!(report.head_seq, 2);
    assert_eq!(report.replay.applied, 1);
    assert_eq!(report.unresolved_events, 0);
    assert_eq!(
        restored.snapshot(),
        snapshot_of(&rig.path("catalog.sqlite3"))
    );
    let keys = restored
        .catalog
        .handle()
        .observations(vault, MarkerType::Key, None, 0, 10)
        .await
        .unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].locator, key_doc);

    rig.fake.delete(root.root.parts[0].remote);
    let fallback = target();
    let report = restore(
        &fallback.catalog.handle(),
        &rig.seed,
        &rig.fake,
        &[checkpoint.root],
        &fallback.dir.path().join("work"),
        &CheckpointBudget::default(),
        Some(key),
    )
    .await
    .unwrap();
    assert_eq!(report.source, RestoreSource::Bootstrap);
    assert_eq!(report.rejected.len(), 1);
    assert_eq!(report.replay.applied, 2);
    assert_eq!(fallback.snapshot(), restored.snapshot());
}

#[tokio::test]
async fn pending_or_uncertain_sends_are_confirmed_from_the_history() {
    let rig = Rig::new().await;
    archive(&rig).await;
    // Like TDLib: the part is published but answered as pending, the root
    // is published with an uncertain answer.
    rig.fake.script([Mode::Early, Mode::Lost]);
    let checkpoint = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &CheckpointOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(checkpoint.parts, 1);
    let restored = target();
    let report = restored.restore_from(&rig, &[checkpoint.root]).await;
    assert!(matches!(report.source, RestoreSource::Checkpoint { .. }));
    assert_eq!(
        restored.snapshot(),
        snapshot_of(&rig.path("catalog.sqlite3"))
    );
}

#[tokio::test]
async fn broken_candidates_fall_back_and_never_mix_into_the_restore() {
    let rig = Rig::new().await;
    archive(&rig).await;
    // An event is published twice before the checkpoint.
    rig.fake.script([Mode::Duplicate]);
    let extra = rig.path("extra.txt");
    fs::write(&extra, b"extra").unwrap();
    FileOps::new(rig.catalog.handle(), rig.seed.vault_id);
    let dir_op = gramvault_app::operations::OperationService::new(rig.catalog.handle());
    dir_op
        .submit(dir_op.draft(
            rig.seed.vault_id,
            Action::CreateDirectory {
                node_id: NodeId::new_random(),
                parent_id: rig.seed.root_id,
                name: LogicalName::new("twice").unwrap(),
            },
            DataPlan::None,
        ))
        .await
        .unwrap();
    settle(&rig).await;
    let valid = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap();
    let root = ValidatedCheckpointRoot::parse(
        &read_remote(&rig.fake, rig.path("root-copy"), valid.root).await,
    )
    .unwrap();

    // A forged newer root whose first part hash is wrong.
    let mut forged = root.root.clone();
    // Same checkpoint and parts, only the first part hash is wrong.
    forged.parts[0].sha256 = gramvault_protocol::Hash256::from_bytes([0; 32]);
    let forged_root = confirmed(
        rig.control(
            Marker::Checkpoint {
                vault_id: rig.seed.vault_id.into(),
                checkpoint_id: forged.checkpoint_id,
            }
            .to_string(),
            forged.encode().unwrap().bytes,
        )
        .await,
    );
    let first = target();
    let report = first.restore_from(&rig, &[forged_root, valid.root]).await;
    assert_eq!(report.rejected, vec![(forged_root, "part_hash_mismatch")]);
    assert!(matches!(report.source, RestoreSource::Checkpoint { .. }));
    assert_eq!(report.head_seq, head(&rig).await);
    assert_eq!(first.snapshot(), snapshot_of(&rig.path("catalog.sqlite3")));

    // A missing part: fall back to the bootstrap and replay everything.
    rig.fake.delete(root.root.parts[1].remote);
    let second = target();
    let report = second.restore_from(&rig, &[valid.root]).await;
    assert_eq!(report.rejected, vec![(valid.root, "missing_document")]);
    assert_eq!(report.source, RestoreSource::Bootstrap);
    assert_eq!(report.head_seq, head(&rig).await);
    assert_eq!(second.snapshot(), snapshot_of(&rig.path("catalog.sqlite3")));
}

#[tokio::test]
async fn a_portable_reference_starts_a_restore_by_direct_lookup() {
    let rig = Rig::new().await;
    archive(&rig).await;
    let checkpoint = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap();
    let file = rig.path("restore-reference.json");
    let exported = gramvault_app::recovery::export_reference(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        rig.seed.genesis_hash,
        &file,
    )
    .await
    .unwrap();
    assert_eq!(exported.root().unwrap(), checkpoint.root);
    let text = fs::read_to_string(&file).unwrap();
    for secret in ["api_hash", "session", "staging", "phone"] {
        assert!(!text.contains(secret), "{secret}");
    }
    let loaded = gramvault_app::recovery::load_reference(&file).unwrap();
    assert_eq!(loaded, exported);
    let restored = target();
    let report = restored.restore_from(&rig, &[loaded.root().unwrap()]).await;
    assert!(
        matches!(report.source, RestoreSource::Checkpoint { seq, .. } if seq == loaded.checkpoint_seq)
    );
    assert_eq!(
        restored.snapshot(),
        snapshot_of(&rig.path("catalog.sqlite3"))
    );
    fs::write(&file, text.replace(REFERENCE, "something-else")).unwrap();
    assert!(gramvault_app::recovery::load_reference(&file).is_err());
}

const REFERENCE: &str = "gramvault-restore-reference";

#[tokio::test]
async fn the_restored_catalog_replaces_the_old_one_only_when_closed() {
    let rig = Rig::new().await;
    archive(&rig).await;
    let checkpoint = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap();
    let expected = snapshot_of(&rig.path("catalog.sqlite3"));
    let restored = target();
    restored.restore_from(&rig, &[checkpoint.root]).await;
    let restored_file = restored.dir.path().join("catalog.sqlite3");
    // A catalog still open is never replaced.
    let live = tempfile::tempdir().unwrap();
    let old = Rig::open_catalog(live.path());
    let live_file = live.path().join("catalog.sqlite3");
    let Target { dir, catalog } = restored;
    catalog.close().unwrap();
    let blocker = Connection::open(&live_file).unwrap();
    blocker
        .execute_batch("BEGIN; SELECT count(*) FROM vaults;")
        .unwrap();
    assert!(gramvault_catalog::publish::replace_catalog(&restored_file, &live_file).is_err());
    drop(blocker);
    old.close().unwrap();
    let backup = gramvault_catalog::publish::replace_catalog(&restored_file, &live_file)
        .unwrap()
        .unwrap();
    assert!(backup.exists() && !restored_file.exists());
    let reopened = Rig::open_catalog(live.path());
    reopened.close().unwrap();
    assert_eq!(snapshot_of(&live_file), expected);
    drop(dir);
}

/// Reads through the fake backend, counting requests and adding a fixed
/// latency to each read plus a longer wait every `every` downloads, like a
/// server that asks to slow down.
struct Slow<'a> {
    inner: &'a Fake,
    latency: std::time::Duration,
    every: u64,
    wait: std::time::Duration,
    downloads: std::sync::atomic::AtomicU64,
    reads: std::sync::atomic::AtomicU64,
}

impl<'a> Slow<'a> {
    fn new(inner: &'a Fake, latency_ms: u64, every: u64, wait_ms: u64) -> Self {
        Self {
            inner,
            latency: std::time::Duration::from_millis(latency_ms),
            every,
            wait: std::time::Duration::from_millis(wait_ms),
            downloads: 0.into(),
            reads: 0.into(),
        }
    }

    async fn pause(&self) {
        self.reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if !self.latency.is_zero() {
            tokio::time::sleep(self.latency).await;
        }
    }

    /// Time the latency and the waits added, in seconds.
    fn added(&self) -> f64 {
        let reads = self.reads.load(std::sync::atomic::Ordering::Relaxed);
        let downloads = self.downloads.load(std::sync::atomic::Ordering::Relaxed);
        let waits = downloads.checked_div(self.every).unwrap_or(0);
        (self.latency * reads as u32 + self.wait * waits as u32).as_secs_f64()
    }
}

impl RemoteBackend for Slow<'_> {
    async fn send_document(&self, document: Document) -> SendOutcome {
        self.inner.send_document(document).await
    }

    async fn fetch_message(
        &self,
        locator: RemoteLocator,
    ) -> Result<gramvault_app::remote::RemoteMessage, RemoteError> {
        self.pause().await;
        self.inner.fetch_message(locator).await
    }

    async fn history_page(
        &self,
        chat: ChatId,
        before: Option<gramvault_protocol::scalars::MessageId>,
        limit: u16,
    ) -> Result<Vec<gramvault_app::remote::RemoteMessage>, RemoteError> {
        self.pause().await;
        self.inner.history_page(chat, before, limit).await
    }

    async fn download_document(
        &self,
        locator: RemoteLocator,
        staging: PathBuf,
        max_bytes: u64,
    ) -> Result<(), RemoteError> {
        self.pause().await;
        let count = self
            .downloads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        if self.every > 0 && count.is_multiple_of(self.every) {
            tokio::time::sleep(self.wait).await;
        }
        self.inner
            .download_document(locator, staging, max_bytes)
            .await
    }

    async fn observe_updates(
        &self,
        offset: usize,
        limit: u16,
    ) -> Result<Vec<RemoteUpdate>, RemoteError> {
        self.inner.observe_updates(offset, limit).await
    }

    async fn cancel(
        &self,
        chat: ChatId,
        temporary_message_id: i64,
        caption: &str,
    ) -> Result<bool, RemoteError> {
        self.inner.cancel(chat, temporary_message_id, caption).await
    }
}

/// An archive, a checkpoint, then `events` renames after it.
async fn after_checkpoint(events: usize) -> (Rig, gramvault_app::recovery::CheckpointReport) {
    let rig = Rig::new().await;
    let folder = archive(&rig).await;
    let checkpoint = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &CheckpointOptions::default(),
    )
    .await
    .unwrap();
    let ops = FileOps::new(rig.catalog.handle(), rig.seed.vault_id);
    for index in 0..events {
        ops.rename(
            folder,
            LogicalName::new(format!("name-{index:04}")).unwrap(),
        )
        .await
        .unwrap();
        settle(&rig).await;
    }
    (rig, checkpoint)
}

/// #65: the estimate behind the balanced frequency of automatic checkpoints
/// matches what a checkpoint really sends, also when the registry of applied
/// events is most of it (a small archive renamed many times).
#[tokio::test]
async fn the_checkpoint_estimate_matches_the_bytes_sent() {
    let (rig, first) = after_checkpoint(100).await;
    let catalog = rig.catalog.handle();
    let estimate = catalog
        .checkpoint_estimate(rig.seed.vault_id)
        .await
        .unwrap();
    let second = create_checkpoint(
        &catalog,
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work-2"),
        &CheckpointOptions::default(),
    )
    .await
    .unwrap();
    assert!(
        second.bytes > first.bytes,
        "the registry grew with the renames"
    );
    let ratio = estimate as f64 / second.bytes as f64;
    assert!(
        (0.8..1.25).contains(&ratio),
        "estimate {estimate}, sent {}",
        second.bytes
    );
}

/// Captions of every message on the fake channel, oldest first.
pub(super) async fn channel(rig: &Rig) -> Vec<(RemoteLocator, String)> {
    let mut all = rig
        .fake
        .history_page(ChatId::new(rig.seed.chat_id).unwrap(), None, 1000)
        .await
        .unwrap();
    all.reverse();
    all.into_iter().map(|m| (m.locator, m.caption)).collect()
}

/// An archive with four checkpoints in small parts, a rename between each.
pub(super) async fn four_checkpoints(rig: &Rig) -> Vec<gramvault_app::recovery::CheckpointReport> {
    let folder = archive(rig).await;
    let mut made = Vec::new();
    for index in 0..4 {
        made.push(
            create_checkpoint(
                &rig.catalog.handle(),
                rig.seed.vault_id,
                &rig.fake,
                &rig.path(&format!("checkpoint-work-{index}")),
                &small_parts(),
            )
            .await
            .unwrap(),
        );
        FileOps::new(rig.catalog.handle(), rig.seed.vault_id)
            .rename(folder, LogicalName::new(format!("Photos {index}")).unwrap())
            .await
            .unwrap();
        settle(rig).await;
    }
    made
}

/// #65: the cleanup keeps the two newest checkpoints, deletes every root
/// and part of the older ones and nothing else, and the archive still
/// restores from what is left; a second cleanup has nothing to do.
#[tokio::test]
async fn the_cleanup_keeps_two_checkpoints_and_deletes_only_the_older_ones() {
    let rig = Rig::new().await;
    let made = four_checkpoints(&rig).await;
    assert!(made.iter().all(|c| c.parts > 1));
    let before = channel(&rig).await;
    let report = gramvault_app::recovery::prune_checkpoints(
        &rig.catalog.handle(),
        &rig.seed,
        &rig.fake,
        &rig.path("prune"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(report.kept, vec![made[3].seq, made[2].seq]);
    assert_eq!(report.pruned, vec![made[1].seq, made[0].seq]);
    assert_eq!(report.blocked, None);
    assert!(report.left.is_empty());
    let deleted = (made[0].parts + 1 + made[1].parts + 1) as u64;
    assert_eq!(report.documents, deleted);
    assert_eq!(report.bytes, made[0].bytes + made[1].bytes);
    // Exactly the roots and parts of the two older checkpoints are gone.
    let after = channel(&rig).await;
    assert_eq!(after.len() as u64, before.len() as u64 - deleted);
    let gone: Vec<_> = before.iter().filter(|m| !after.contains(m)).collect();
    assert!(
        gone.iter()
            .all(|(_, caption)| caption.contains("CHECKPOINT"))
    );
    for old in &made[..2] {
        assert!(gone.iter().any(|(locator, _)| *locator == old.root));
    }
    // The catalog forgets them; the restore still starts from the newest.
    let recorded = rig
        .catalog
        .handle()
        .checkpoints(rig.seed.vault_id)
        .await
        .unwrap();
    assert_eq!(
        recorded.iter().map(|c| c.seq).collect::<Vec<_>>(),
        vec![made[3].seq, made[2].seq]
    );
    let restored = target();
    let restore = restored
        .restore_from(&rig, &[made[3].root, made[1].root])
        .await;
    assert_eq!(
        restore.source,
        RestoreSource::Checkpoint {
            root: made[3].root,
            seq: made[3].seq
        }
    );
    assert_eq!(restore.head_seq, head(&rig).await);
    // Nothing more to delete.
    let again = gramvault_app::recovery::prune_checkpoints(
        &rig.catalog.handle(),
        &rig.seed,
        &rig.fake,
        &rig.path("prune"),
        None,
    )
    .await
    .unwrap();
    assert!(again.pruned.is_empty() && again.documents == 0);
    assert_eq!(channel(&rig).await, after);
}

/// #65: when a checkpoint to keep is not whole on the channel nothing is
/// deleted, and a document that is not the expected one is never touched.
#[tokio::test]
async fn the_cleanup_deletes_nothing_when_a_kept_checkpoint_is_broken() {
    let rig = Rig::new().await;
    let made = four_checkpoints(&rig).await;
    // A part of the reserve checkpoint disappears.
    let part = channel(&rig)
        .await
        .into_iter()
        .find(|(locator, caption)| {
            caption.contains("CHECKPOINT_PART")
                && locator.message_id < made[2].root.message_id
                && locator.message_id > made[1].root.message_id
        })
        .unwrap()
        .0;
    rig.fake.delete(part);
    let before = channel(&rig).await;
    let report = gramvault_app::recovery::prune_checkpoints(
        &rig.catalog.handle(),
        &rig.seed,
        &rig.fake,
        &rig.path("prune"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(report.blocked, Some("missing_document"));
    assert!(report.pruned.is_empty() && report.documents == 0);
    assert_eq!(channel(&rig).await, before);
    // The backend refuses a document of another checkpoint or another kind.
    let id = WireId::from_uuid(uuid::Uuid::new_v4()).unwrap();
    assert!(
        !rig.fake
            .delete_checkpoint_document(made[0].root, id, None)
            .await
            .unwrap()
    );
    assert!(
        !rig.fake
            .delete_checkpoint_document(
                made[0].root,
                WireId::from_uuid(made[0].checkpoint_id.as_uuid()).unwrap(),
                Some(1),
            )
            .await
            .unwrap()
    );
    assert_eq!(channel(&rig).await, before);
}

/// Measurement for #27, not a check: restores in the difficult cases (a gap
/// in the events, a missing checkpoint part, a slow server), on the fake
/// backend with simulated latency and waits.
///
///     cargo test --release -p gramvault-app --test fake_remote measure_restore -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement (#27), run by hand"]
async fn measure_restore_in_difficult_cases() {
    use std::time::Instant;
    const EVENTS: usize = 400;
    async fn run(
        label: &str,
        rig: &Rig,
        backend: &Slow<'_>,
        candidates: &[RemoteLocator],
    ) -> gramvault_app::recovery::RestoreReport {
        let restored = target();
        let start = Instant::now();
        let report = restore(
            &restored.catalog.handle(),
            &rig.seed,
            backend,
            candidates,
            &restored.dir.path().join("work"),
            &CheckpointBudget::default(),
            None,
        )
        .await
        .unwrap();
        let total = start.elapsed().as_secs_f64();
        let source = match report.source {
            RestoreSource::Checkpoint { seq, .. } => format!("checkpoint (seq {seq})"),
            RestoreSource::Bootstrap => "bootstrap".to_owned(),
        };
        println!(
            "| {label} | {source} | {} | {} | {} | {} | {:.2} | {:.2} | {:.2} |",
            report.head_seq,
            report.unresolved_events,
            backend.downloads.load(std::sync::atomic::Ordering::Relaxed),
            backend.reads.load(std::sync::atomic::Ordering::Relaxed),
            total,
            backend.added(),
            total - backend.added(),
        );
        report
    }
    println!(
        "| Case | Start | Head | Unresolved events | Downloads | Reads | Total s | Simulated waits s | Rest s |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- |");

    let (rig, checkpoint) = after_checkpoint(EVENTS).await;
    let full = head(&rig).await;
    let report = run(
        "normal",
        &rig,
        &Slow::new(&rig.fake, 0, 0, 0),
        &[checkpoint.root],
    )
    .await;
    assert_eq!(report.head_seq, full);
    // 20 ms per read and a 1 s wait every 100 downloads.
    let report = run(
        "slow server: 20 ms per read, 1 s every 100 downloads",
        &rig,
        &Slow::new(&rig.fake, 20, 100, 1000),
        &[checkpoint.root],
    )
    .await;
    assert_eq!(report.head_seq, full);
    // The event in the middle disappears from the channel.
    let lost_seq = checkpoint.seq as i64 + EVENTS as i64 / 2;
    let lost = Connection::open(rig.path("catalog.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT message_id FROM applied_events WHERE seq=?1",
            [lost_seq],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    rig.fake.delete(RemoteLocator {
        chat_id: rig.chat(),
        message_id: gramvault_protocol::scalars::MessageId::new(lost).unwrap(),
    });
    let report = run(
        "event missing halfway",
        &rig,
        &Slow::new(&rig.fake, 0, 0, 0),
        &[checkpoint.root],
    )
    .await;
    assert_eq!(report.head_seq, lost_seq as u64 - 1);

    // A part of the checkpoint disappears: back to the bootstrap.
    let (rig, checkpoint) = after_checkpoint(EVENTS).await;
    let root = ValidatedCheckpointRoot::parse(
        &read_remote(&rig.fake, rig.path("root-copy"), checkpoint.root).await,
    )
    .unwrap();
    rig.fake.delete(root.root.parts[0].remote);
    let report = run(
        "checkpoint part missing",
        &rig,
        &Slow::new(&rig.fake, 0, 0, 0),
        &[checkpoint.root],
    )
    .await;
    assert_eq!(report.source, RestoreSource::Bootstrap);
    assert_eq!(report.head_seq, head(&rig).await);
}

/// PERF-02: after a checkpoint only the later events are downloaded; those
/// it covers are settled from its registry (same message, same operation).
/// A message the checkpoint does not know is still read: another event with
/// an old seq is a fork.
#[tokio::test]
async fn a_restore_downloads_only_the_events_after_the_checkpoint() {
    use std::sync::atomic::Ordering::Relaxed;
    const LATER: u64 = 3;
    let (rig, checkpoint) = after_checkpoint(LATER as usize).await;
    assert_eq!(checkpoint.parts, 1);
    assert!(checkpoint.seq > 1, "events before the checkpoint");
    let backend = Slow::new(&rig.fake, 0, 0, 0);
    let restored = target();
    let report = restore(
        &restored.catalog.handle(),
        &rig.seed,
        &backend,
        &[checkpoint.root],
        &restored.dir.path().join("work"),
        &CheckpointBudget::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        report.source,
        RestoreSource::Checkpoint {
            root: checkpoint.root,
            seq: checkpoint.seq
        }
    );
    assert_eq!(report.replay.already_applied, checkpoint.seq);
    assert_eq!(report.replay.applied, LATER);
    // The root, its only part and the later events: nothing before them.
    assert_eq!(backend.downloads.load(Relaxed), 2 + LATER);
    assert_eq!(report.unresolved_events, 0);
    assert_eq!(report.replay.blocked, None);
    assert_eq!(
        restored.snapshot(),
        snapshot_of(&rig.path("catalog.sqlite3"))
    );

    // Another event with an old seq reaches the channel after the real one:
    // since STORAGE-03 it loses the fork and is set aside, without blocking.
    let forged = directory_event(&rig, 1, rig.seed.genesis_hash, "Other device");
    publish_event(&rig, &forged).await;
    let again = target();
    let report = again.restore_from(&rig, &[checkpoint.root]).await;
    assert_eq!(report.replay.blocked, None);
    assert_eq!(report.replay.set_aside, 1);
    assert_eq!(
        again
            .catalog
            .handle()
            .vault(rig.seed.vault_id)
            .await
            .unwrap()
            .read_only,
        None
    );
    assert_eq!(again.snapshot(), snapshot_of(&rig.path("catalog.sqlite3")));
}

/// UI-03: a restore reports the checkpoint in bytes, the history read up to
/// its whole extent and the later changes as «X of N», in this order.
#[tokio::test]
async fn a_restore_reports_its_phases_in_order() {
    use gramvault_app::rebuild_progress::{RebuildPhase, RebuildProgress, RebuildReporter};
    use std::sync::Mutex;
    const LATER: u64 = 3;
    let (rig, checkpoint) = after_checkpoint(LATER as usize).await;
    let seen = Arc::new(Mutex::new(Vec::<Option<RebuildProgress>>::new()));
    let sink = seen.clone();
    let reporter = RebuildReporter::new(Arc::new(move |progress| {
        sink.lock().unwrap().push(progress)
    }));
    let restored = target();
    {
        let _scope = reporter.scope();
        gramvault_app::recovery::restore_with_progress(
            &restored.catalog.handle(),
            &rig.seed,
            &rig.fake,
            &[checkpoint.root],
            &restored.dir.path().join("work"),
            &CheckpointBudget::default(),
            None,
            &reporter,
        )
        .await
        .unwrap();
    }
    let channel_messages = rig
        .fake
        .history_page(rig.chat(), None, 100)
        .await
        .unwrap()
        .len() as u64;
    let seen = seen.lock().unwrap();
    assert_eq!(seen.last(), Some(&None), "cleared at the end");
    let reports: Vec<RebuildProgress> = seen.iter().flatten().copied().collect();
    let phases: Vec<RebuildPhase> = reports.iter().map(|p| p.phase).collect();
    let mut order = phases.clone();
    order.dedup();
    assert_eq!(
        order,
        vec![
            RebuildPhase::Checkpoint,
            RebuildPhase::History,
            RebuildPhase::Events
        ]
    );
    let of = |phase| -> Vec<(u64, u64)> {
        reports
            .iter()
            .filter(|p| p.phase == phase)
            .map(|p| (p.done, p.total))
            .collect()
    };
    let bytes = of(RebuildPhase::Checkpoint);
    assert_eq!(bytes.first().unwrap().0, 0);
    assert_eq!(bytes.last().unwrap(), &(checkpoint.bytes, checkpoint.bytes));
    let history = of(RebuildPhase::History);
    let (read, top) = *history.last().unwrap();
    assert!(top > 0 && read == top, "the whole history: {history:?}");
    assert!(
        history.windows(2).all(|w| w[0].0 <= w[1].0),
        "never backwards"
    );
    // The messages read are counted too: the whole channel at the end.
    let messages = reports
        .iter()
        .filter(|p| p.phase == RebuildPhase::History)
        .map(|p| p.messages)
        .max()
        .unwrap();
    assert_eq!(messages, channel_messages);
    let events = of(RebuildPhase::Events);
    assert_eq!(
        events,
        (0..=LATER).map(|done| (done, LATER)).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_gap_after_the_checkpoint_stops_at_the_coherent_head() {
    let rig = Rig::new().await;
    let folder = archive(&rig).await;
    let checkpoint = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &CheckpointOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(checkpoint.parts, 1);
    let ops = FileOps::new(rig.catalog.handle(), rig.seed.vault_id);
    ops.rename(folder, LogicalName::new("first").unwrap())
        .await
        .unwrap();
    settle(&rig).await;
    ops.rename(folder, LogicalName::new("second").unwrap())
        .await
        .unwrap();
    settle(&rig).await;
    // The first event after the checkpoint disappears from the channel.
    let lost = Connection::open(rig.path("catalog.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT message_id FROM applied_events WHERE seq=?1",
            [checkpoint.seq as i64 + 1],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    rig.fake.delete(RemoteLocator {
        chat_id: rig.chat(),
        message_id: gramvault_protocol::scalars::MessageId::new(lost).unwrap(),
    });
    let restored = target();
    let report = restored.restore_from(&rig, &[checkpoint.root]).await;
    assert_eq!(report.head_seq, checkpoint.seq, "stops before the gap");
    assert!(report.unresolved_events >= 1);
    assert!(!report.writable);
}

/// STORAGE-03: another PC's event reached the channel first, then this PC
/// wrote the same seq and made a checkpoint of its branch. Restoring that
/// checkpoint finds the earlier sibling and refuses it; a restore without
/// it follows the other PC's branch and sets this one aside.
#[tokio::test]
async fn a_checkpoint_on_the_losing_branch_is_refused() {
    let rig = Rig::new().await;
    let other = directory_event(&rig, 1, rig.seed.genesis_hash, "Other PC");
    publish_event(&rig, &other).await;
    // This PC has not read the channel: it writes seq 1 too, later.
    let mine = OperationId::new_random();
    rig.enqueue(
        mine,
        Action::CreateDirectory {
            node_id: NodeId::new_random(),
            parent_id: rig.seed.root_id,
            name: LogicalName::new("This PC").unwrap(),
        },
        DataPlan::None,
    )
    .await;
    rig.change(mine, OperationChange::MetadataReady).await;
    assert_eq!(
        rig.committer().advance(time(), 0, &rig.fake).await.unwrap(),
        CommitStep::Received(ApplyOutcome::Applied { seq: 1 })
    );
    let checkpoint = create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &CheckpointOptions::default(),
    )
    .await
    .unwrap();

    let refused = target();
    let attempt = restore(
        &refused.catalog.handle(),
        &rig.seed,
        &rig.fake,
        &[checkpoint.root],
        &refused.dir.path().join("work"),
        &CheckpointBudget::default(),
        None,
    )
    .await;
    assert!(
        matches!(attempt, Err(RecoveryError::LosingCheckpoint(root)) if root == checkpoint.root),
        "{attempt:?}"
    );

    let rebuilt = target();
    let report = rebuilt.restore_from(&rig, &[]).await;
    assert_eq!(report.source, RestoreSource::Bootstrap);
    assert_eq!(report.replay.blocked, None);
    assert_eq!(report.replay.set_aside, 1);
    assert_eq!(report.head_seq, 1);
    let record = rebuilt
        .catalog
        .handle()
        .vault(rig.seed.vault_id)
        .await
        .unwrap();
    assert_eq!(record.read_only, None);
    assert_eq!(
        record.head_hash,
        Hash256::from(other.encode().unwrap().event_hash)
    );
}

/// The driver publishes one document at a time: nothing is sent twice while a
/// confirmation is missing, and changes made in between stay after the
/// checkpoint's head.
#[tokio::test]
async fn a_checkpoint_published_in_steps_waits_and_keeps_its_snapshot() {
    let rig = Rig::new().await;
    let folder = archive(&rig).await;
    let catalog = rig.catalog.handle();
    let seq = head(&rig).await;
    let mut job = CheckpointJob::prepare(
        &catalog,
        rig.seed.vault_id,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap();
    let (mut renamed, mut waits) = (false, 0);
    let report = loop {
        rig.fake.script([Mode::Pending]);
        let sent = rig.fake.requests();
        match job.step(&catalog, &rig.fake).await.unwrap() {
            CheckpointStep::Waiting => {
                waits += 1;
                assert!(matches!(
                    job.step(&catalog, &rig.fake).await.unwrap(),
                    CheckpointStep::Waiting
                ));
                assert_eq!(rig.fake.requests(), sent + 1, "sent once");
                rig.fake.finish_all();
            }
            CheckpointStep::Sent if !renamed => {
                renamed = true;
                FileOps::new(rig.catalog.handle(), rig.seed.vault_id)
                    .rename(folder, LogicalName::new("Renamed meanwhile").unwrap())
                    .await
                    .unwrap();
                // A scripted pause left over from a step may catch the rename.
                settle(&rig).await;
                rig.fake.finish_all();
                settle(&rig).await;
            }
            CheckpointStep::Sent => {}
            CheckpointStep::Done(report) => break report,
        }
    };
    assert!(renamed && waits > 2 && report.parts > 1);
    assert_eq!(report.seq, seq);
    assert!(head(&rig).await > seq);

    let restored = target();
    let outcome = restored.restore_from(&rig, &[report.root]).await;
    assert!(outcome.rejected.is_empty());
    assert_eq!(outcome.head_seq, head(&rig).await);
    assert_eq!(
        restored.snapshot(),
        snapshot_of(&rig.path("catalog.sqlite3"))
    );
}

#[tokio::test]
async fn a_checkpoint_never_confirmed_fails_and_leaves_no_files() {
    let rig = Rig::new().await;
    archive(&rig).await;
    let catalog = rig.catalog.handle();
    let work = rig.path("checkpoint-work");
    let mut job = CheckpointJob::prepare(&catalog, rig.seed.vault_id, &work, &small_parts())
        .await
        .unwrap();
    rig.fake.script([Mode::Pending]);
    let mut looks = 0;
    let error = loop {
        match job.step(&catalog, &rig.fake).await {
            Ok(CheckpointStep::Waiting) => looks += 1,
            Ok(step) => panic!("{step:?}"),
            Err(error) => break error,
        }
    };
    assert!(matches!(error, RecoveryError::Unavailable));
    assert!(looks >= 59);
    let recorded = catalog.checkpoints(rig.seed.vault_id).await.unwrap();
    assert_eq!(recorded[0].state, "failed");
    drop(job);
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
}

/// Losing the channel for a moment costs a look, not the parts already sent.
#[tokio::test]
async fn a_history_not_read_for_a_moment_keeps_the_checkpoint_going() {
    let rig = Rig::new().await;
    archive(&rig).await;
    let catalog = rig.catalog.handle();
    let mut job = CheckpointJob::prepare(
        &catalog,
        rig.seed.vault_id,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap();
    rig.fake.script([Mode::Pending]);
    assert!(matches!(
        job.step(&catalog, &rig.fake).await.unwrap(),
        CheckpointStep::Waiting
    ));
    rig.fake.deny(true);
    assert!(matches!(
        job.step(&catalog, &rig.fake).await.unwrap(),
        CheckpointStep::Waiting
    ));
    rig.fake.deny(false);
    rig.fake.finish_all();
    let sent = rig.fake.requests();
    loop {
        match job.step(&catalog, &rig.fake).await.unwrap() {
            CheckpointStep::Done(report) => break assert!(report.parts > 1),
            step => assert!(matches!(step, CheckpointStep::Sent)),
        }
    }
    assert!(rig.fake.requests() > sent);
}

/// A cursor that gives its own message again must not be asked over and over,
/// and a send that did not leave is tried again.
#[tokio::test]
async fn a_look_ends_at_the_start_of_the_channel_and_a_refused_send_is_retried() {
    let rig = Rig::new().await;
    archive(&rig).await;
    let catalog = rig.catalog.handle();
    let mut job = CheckpointJob::prepare(
        &catalog,
        rig.seed.vault_id,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap();
    rig.fake.inclusive_history();
    rig.fake.script([Mode::Reject]);
    assert!(matches!(
        job.step(&catalog, &rig.fake).await.unwrap(),
        CheckpointStep::Waiting
    ));
    rig.fake.script([Mode::Pending]);
    let before = rig.fake.history_requests();
    for _ in 0..5 {
        assert!(matches!(
            job.step(&catalog, &rig.fake).await.unwrap(),
            CheckpointStep::Waiting
        ));
    }
    // Five looks, one of them further back: not ten pages each.
    assert!(rig.fake.history_requests() - before <= 12);
    rig.fake.finish_all();
    loop {
        match job.step(&catalog, &rig.fake).await.unwrap() {
            CheckpointStep::Done(report) => break assert!(report.parts > 1),
            step => assert!(matches!(step, CheckpointStep::Sent)),
        }
    }
}

/// The root of an encrypted archive is sealed once: a send that did not leave
/// is tried again with the same bytes, which the staging directory accepts.
#[tokio::test]
async fn a_refused_encrypted_root_is_sent_again_with_the_same_bytes() {
    let key = Arc::new(ArchiveKey::generate());
    let rig = Rig::with_recipient(Some(key.recipient_sha256().into())).await;
    let catalog = rig.catalog.handle();
    catalog
        .unlock(rig.seed.vault_id, key.clone())
        .await
        .unwrap();
    let options = CheckpointOptions {
        key: Some(key),
        ..CheckpointOptions::default()
    };
    let mut job = CheckpointJob::prepare(
        &catalog,
        rig.seed.vault_id,
        &rig.path("checkpoint-work"),
        &options,
    )
    .await
    .unwrap();
    // The only part goes through; the root is refused once.
    assert!(matches!(
        job.step(&catalog, &rig.fake).await.unwrap(),
        CheckpointStep::Sent
    ));
    rig.fake.script([Mode::Reject]);
    assert!(matches!(
        job.step(&catalog, &rig.fake).await.unwrap(),
        CheckpointStep::Waiting
    ));
    let CheckpointStep::Done(report) = job.step(&catalog, &rig.fake).await.unwrap() else {
        panic!("the root was accepted");
    };
    assert_eq!(report.parts, 1);
}
