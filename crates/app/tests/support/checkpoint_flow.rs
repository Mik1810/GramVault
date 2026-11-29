use super::*;
use gramvault_app::{
    folders::ImportService,
    recovery::{CheckpointOptions, RestoreSource, create_checkpoint, restore},
    transfers::{Clock as SchedulerClock, Limits, RetryPolicy, Scheduler, Stager, UploadService},
    usecases::{FileOps, Started},
};
use gramvault_protocol::{checkpoint::ValidatedCheckpointRoot, limits::CheckpointBudget};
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
async fn archive(rig: &Rig) -> NodeId {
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

fn snapshot_of(path: &Path) -> Vec<Vec<Vec<Value>>> {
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

struct Target {
    dir: tempfile::TempDir,
    catalog: Catalog,
}

fn target() -> Target {
    let dir = tempfile::tempdir().unwrap();
    let catalog = Rig::open_catalog(dir.path());
    Target { dir, catalog }
}

impl Target {
    async fn restore_from(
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
        )
        .await
        .unwrap()
    }

    fn snapshot(&self) -> Vec<Vec<Vec<Value>>> {
        snapshot_of(&self.dir.path().join("catalog.sqlite3"))
    }
}

fn small_parts() -> CheckpointOptions {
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
