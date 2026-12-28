//! "Sync now" (#96) from a folder of this PC to the archive on the fake
//! channel: scan, apply in blocks, confirm, scan again.
use super::*;
use gramvault_app::{
    sync::{
        Block, BlockResult, Change, Exclusions, Failed, HashCache, Hold, Memory, Plan, Run, Seen,
        apply, build, stop, version_may_be_retried, without_failed,
    },
    transfers::{
        CancelRegistry, CancelService, Clock as SchedulerClock, Limits, RetryPolicy, Scheduler,
        Stager, UploadService,
    },
};
use gramvault_catalog::CatalogReader;
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

struct Still;
impl SchedulerClock for Still {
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

fn cancel(rig: &Rig) -> CancelService {
    CancelService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        CancelRegistry::default(),
    )
}

async fn settle(rig: &Rig) {
    let mut scheduler = Scheduler::new(
        uploads(rig),
        rig.catalog.handle(),
        &rig.fake,
        Arc::new(Still),
        Limits::default(),
        RetryPolicy::default(),
    );
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
}

fn pictures(rig: &Rig) -> PathBuf {
    let source = rig.path("Pictures");
    fs::create_dir_all(source.join("2026/summer")).unwrap();
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("cover.jpg"), b"cover").unwrap();
    fs::write(source.join("2026/summer/sea.jpg"), b"sea").unwrap();
    source
}

fn scan(rig: &Rig, source: &Path) -> Plan {
    scan_after(rig, source, &Seen::new())
}

/// A check that remembers what the last one saw.
fn scan_after(rig: &Rig, source: &Path, seen: &Seen) -> Plan {
    scan_held(rig, source, seen, &[])
}

fn scan_held(rig: &Rig, source: &Path, seen: &Seen, holds: &[Hold]) -> Plan {
    let view = CatalogReader::open(&rig.path("catalog.sqlite3"))
        .unwrap()
        .sync_view(rig.seed.vault_id)
        .unwrap();
    build(
        source,
        rig.seed.root_id,
        &view,
        &HashCache::new(),
        seen,
        holds,
        &Exclusions::default(),
        &AtomicBool::new(false),
        &mut |_| (),
    )
    .unwrap()
    .0
}

async fn send(rig: &Rig, block: &Block) -> BlockResult {
    apply(
        &rig.catalog.handle(),
        &uploads(rig),
        rig.seed.vault_id,
        block,
        Instant::now() + Duration::from_secs(60),
    )
    .await
    .unwrap()
}

/// Sends blocks until nothing is left, the queue moving in between.
async fn finish(rig: &Rig, run: &mut Run) {
    for _ in 0..50 {
        let Some(block) = run.next_block() else {
            return;
        };
        let result = send(rig, &block).await;
        run.record(&result);
        settle(rig).await;
    }
    panic!("the run never ends");
}

fn left(run: &Run) -> Vec<(&str, &str)> {
    let mut left: Vec<_> = run
        .left
        .iter()
        .map(|item| (item.relative.as_str(), item.reason.as_str()))
        .collect();
    left.sort_unstable();
    left
}

#[tokio::test]
async fn a_folder_is_synced_then_only_its_changes() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let plan = scan(&rig, &source);
    assert_eq!((plan.items.len(), plan.folders.len()), (2, 3));
    let mut run = Run::new(&plan);
    finish(&rig, &mut run).await;
    assert_eq!((run.uploaded, left(&run)), (2, vec![]));

    let again = scan(&rig, &source);
    assert_eq!(again.unchanged, 2);
    assert!(again.items.is_empty() && again.folders.is_empty());

    fs::write(source.join("2026/summer/sea.jpg"), b"a rougher sea").unwrap();
    fs::remove_file(source.join("cover.jpg")).unwrap();
    let changed = scan(&rig, &source);
    assert_eq!(changed.items.len(), 1);
    let mut run = Run::new(&changed);
    finish(&rig, &mut run).await;
    assert_eq!((run.uploaded, left(&run)), (1, vec![]));
    // The file gone from the PC is still in the archive.
    let last = scan(&rig, &source);
    assert!(last.items.is_empty());
    let tree = CatalogReader::open(&rig.path("catalog.sqlite3"))
        .unwrap()
        .tree(rig.seed.vault_id)
        .unwrap();
    assert!(
        tree.iter()
            .any(|entry| entry.node.name.as_ref().unwrap().as_str() == "cover.jpg")
    );
}

#[tokio::test]
async fn a_renamed_and_a_moved_file_keep_their_node() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let plan = scan(&rig, &source);
    finish(&rig, &mut Run::new(&plan)).await;
    settle(&rig).await;
    // The check after the upload is what remembers the files.
    let plan = scan(&rig, &source);

    fs::rename(source.join("cover.jpg"), source.join("front.jpg")).unwrap();
    fs::rename(
        source.join("2026/summer/sea.jpg"),
        source.join("2026/sea.jpg"),
    )
    .unwrap();
    let moved = scan_after(&rig, &source, &plan.seen);
    assert_eq!(moved.items.len(), 2);
    assert!(
        moved
            .items
            .iter()
            .all(|item| !matches!(item.change, Change::New { .. }))
    );
    let mut run = Run::new(&moved);
    finish(&rig, &mut run).await;
    settle(&rig).await;

    assert_eq!(left(&run), Vec::<(&str, &str)>::new());
    assert_eq!(run.uploaded, 2);
    let after = scan_after(&rig, &source, &moved.seen);
    assert!(after.items.is_empty(), "{:?}", after.items);
    assert_eq!(after.unchanged, 2);
}

#[tokio::test]
async fn what_changed_since_the_preview_is_left_out() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let mut run = Run::new(&scan(&rig, &source));
    finish(&rig, &mut run).await;

    fs::write(source.join("cover.jpg"), b"a new cover").unwrap();
    fs::write(source.join("2026/summer/sea.jpg"), b"a rougher sea").unwrap();
    fs::write(source.join("2026/sky.jpg"), b"sky").unwrap();
    let plan = scan(&rig, &source);

    // The folder above two of them is renamed in the archive, and one file
    // changes again on this PC, which is uploaded as it is now.
    let year = plan
        .known
        .iter()
        .find(|(_, (_, name))| name.as_str() == "2026")
        .map(|(node, _)| *node)
        .unwrap();
    let node = rig
        .catalog
        .handle()
        .node(rig.seed.vault_id, year)
        .await
        .unwrap()
        .unwrap();
    rig.enqueue(
        OperationId::new_random(),
        Action::Rename {
            node_id: year,
            expected_revision: node.revision,
            name: LogicalName::new("Last year").unwrap(),
        },
        DataPlan::None,
    )
    .await;
    settle(&rig).await;
    fs::write(source.join("cover.jpg"), b"yet another cover").unwrap();

    let mut run = Run::new(&plan);
    finish(&rig, &mut run).await;
    assert_eq!(run.uploaded, 1);
    assert_eq!(
        left(&run),
        vec![
            ("2026/sky.jpg", "changed"),
            ("2026/summer/sea.jpg", "changed"),
        ]
    );
    assert_eq!(scan(&rig, &source).unchanged, 1);
}

#[tokio::test]
async fn a_second_preview_queues_nothing_twice_and_stop_leaves_nothing_behind() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let plan = scan(&rig, &source);
    let mut run = Run::new(&plan);
    let block = run.next_block().unwrap();
    let result = send(&rig, &block).await;
    run.record(&result);
    assert_eq!(run.outstanding(), 5);
    // The same block sent again, and the same plan applied again.
    assert!(
        send(&rig, &block)
            .await
            .handled
            .iter()
            .all(|(_, reason)| reason.is_none())
    );
    let mut second = Run::new(&plan);
    let result = send(&rig, &second.next_block().unwrap()).await;
    second.record(&result);
    assert_eq!(second.outstanding(), 0);
    assert!(second.left.iter().any(|item| item.reason == "queued"));

    let operations = run.stop();
    let cancelled = stop(
        &rig.catalog.handle(),
        &cancel(&rig),
        rig.seed.vault_id,
        &operations,
    )
    .await
    .unwrap();
    assert_eq!(cancelled, 5);
    finish(&rig, &mut run).await;
    assert_eq!(
        rig.catalog
            .handle()
            .pending_claims(rig.seed.vault_id)
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(rig.fake.requests(), 0);
}

#[tokio::test]
async fn a_folder_that_fails_takes_what_waits_for_it() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let mut run = Run::new(&scan(&rig, &source));
    let block = run.next_block().unwrap();
    let result = send(&rig, &block).await;
    run.record(&result);
    // The user cancels the first folder from the Transfers page.
    let year = block
        .entries
        .iter()
        .find(|entry| entry.name == "2026")
        .unwrap()
        .operation;
    cancel(&rig).cancel(year).await.unwrap();
    finish(&rig, &mut run).await;
    assert_eq!(run.uploaded, 1);
    assert!(
        rig.catalog
            .handle()
            .pending_claims(rig.seed.vault_id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn files_waiting_for_a_folder_of_an_earlier_run_do_not_wait_for_ever() {
    let rig = Rig::new().await;
    let source = rig.path("Pictures");
    fs::create_dir_all(source.join("2026")).unwrap();
    fs::write(source.join("2026/one.jpg"), b"one").unwrap();
    let mut first = Run::new(&scan(&rig, &source));
    let block = first.next_block().unwrap();
    send(&rig, &block).await;
    let folder = block.entries[0].operation;

    // A file added since goes into the folder still on its way.
    fs::write(source.join("2026/two.jpg"), b"two").unwrap();
    let mut second = Run::new(&scan(&rig, &source));
    let block = second.next_block().unwrap();
    let result = send(&rig, &block).await;
    second.record(&result);
    assert_eq!(second.outstanding(), 1);
    cancel(&rig).cancel(folder).await.unwrap();
    finish(&rig, &mut second).await;
    assert_eq!(left(&second), vec![("2026/two.jpg", "failed")]);
}

/// The app closed in between: nothing is left that knows about the run.
#[tokio::test]
async fn the_queue_itself_closes_what_waits_for_a_cancelled_folder() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let mut run = Run::new(&scan(&rig, &source));
    let block = run.next_block().unwrap();
    send(&rig, &block).await;
    drop(run);
    let year = block.entries.iter().find(|e| e.name == "2026").unwrap();
    cancel(&rig).cancel(year.operation).await.unwrap();
    for _ in 0..3 {
        settle(&rig).await;
    }
    assert!(
        rig.catalog
            .handle()
            .pending_claims(rig.seed.vault_id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_folder_of_this_run_moved_before_its_files_are_queued_is_noticed() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let mut run = Run::new(&scan(&rig, &source));
    let mut block = run.next_block().unwrap();
    // Only the folders go in the first block.
    let files: Vec<_> = block.entries.split_off(3);
    let result = send(&rig, &block).await;
    assert_eq!(result.handled.len(), 3);
    settle(&rig).await;
    let year = block.entries.iter().find(|e| e.name == "2026").unwrap();
    let node = rig
        .catalog
        .handle()
        .node(rig.seed.vault_id, year.node)
        .await
        .unwrap()
        .unwrap();
    rig.enqueue(
        OperationId::new_random(),
        Action::Rename {
            node_id: year.node,
            expected_revision: node.revision,
            name: LogicalName::new("Elsewhere").unwrap(),
        },
        DataPlan::None,
    )
    .await;
    settle(&rig).await;
    let result = send(
        &rig,
        &Block {
            entries: files,
            ..Block::default()
        },
    )
    .await;
    let mut reasons: Vec<_> = result.handled.into_iter().map(|(_, r)| r).collect();
    reasons.sort();
    // cover.jpg is queued; sea.jpg was under the renamed folder.
    assert_eq!(reasons, vec![None, Some("changed".to_owned())]);
}

#[tokio::test]
async fn stop_keeps_a_folder_another_run_waits_for() {
    let rig = Rig::new().await;
    let source = rig.path("Pictures");
    fs::create_dir_all(source.join("2026")).unwrap();
    let mut first = Run::new(&scan(&rig, &source));
    let block = first.next_block().unwrap();
    let result = send(&rig, &block).await;
    first.record(&result);
    fs::write(source.join("2026/one.jpg"), b"one").unwrap();
    let mut second = Run::new(&scan(&rig, &source));
    let result = send(&rig, &second.next_block().unwrap()).await;
    second.record(&result);
    assert_eq!(second.outstanding(), 1);

    let cancelled = stop(
        &rig.catalog.handle(),
        &cancel(&rig),
        rig.seed.vault_id,
        &first.stop(),
    )
    .await
    .unwrap();
    assert_eq!(cancelled, 0);
    finish(&rig, &mut second).await;
    assert_eq!((second.uploaded, left(&second)), (1, vec![]));
}

#[tokio::test]
async fn an_old_new_version_is_not_retried_over_a_newer_one() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let mut run = Run::new(&scan(&rig, &source));
    finish(&rig, &mut run).await;
    fs::write(source.join("cover.jpg"), b"second").unwrap();
    let plan = scan(&rig, &source);
    let gramvault_app::sync::Change::Modified { node, revision } = plan.items[0].change else {
        panic!("a new version");
    };
    let catalog = rig.catalog.handle();
    let may = async |catalog: &gramvault_catalog::CatalogHandle| {
        version_may_be_retried(catalog, rig.seed.vault_id, node, revision)
            .await
            .unwrap()
    };
    assert!(may(&catalog).await);
    let mut run = Run::new(&plan);
    let block = run.next_block().unwrap();
    let result = send(&rig, &block).await;
    run.record(&result);
    assert!(!may(&catalog).await, "a version is on its way");
    finish(&rig, &mut run).await;
    assert!(!may(&catalog).await, "the file has newer content");
}

#[tokio::test]
async fn a_rename_that_stopped_being_evident_is_left_out() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    finish(&rig, &mut Run::new(&scan(&rig, &source))).await;
    settle(&rig).await;
    let seen = scan(&rig, &source).seen;
    fs::rename(source.join("cover.jpg"), source.join("front.jpg")).unwrap();
    let plan = scan_after(&rig, &source, &seen);
    // The old file comes back before the rename is queued.
    fs::write(source.join("cover.jpg"), b"cover").unwrap();

    let mut run = Run::new(&plan);
    finish(&rig, &mut run).await;

    assert_eq!(left(&run), [("front.jpg", "changed_on_pc")]);
}

/// A run driven with its own uploader, as an encrypted archive needs.
async fn finish_with(rig: &Rig, run: &mut Run, upload: &dyn Fn() -> UploadService) {
    for _ in 0..50 {
        let Some(block) = run.next_block() else {
            return;
        };
        let result = apply(
            &rig.catalog.handle(),
            &upload(),
            rig.seed.vault_id,
            &block,
            Instant::now() + Duration::from_secs(60),
        )
        .await
        .unwrap();
        run.record(&result);
        let mut scheduler = Scheduler::new(
            upload(),
            rig.catalog.handle(),
            &rig.fake,
            Arc::new(Still),
            Limits::default(),
            RetryPolicy::default(),
        );
        scheduler.rebuild().await.unwrap();
        scheduler.run_until_idle(0).await.unwrap();
    }
    panic!("the run does not end");
}

#[tokio::test]
async fn a_refused_upload_is_left_alone_until_its_file_changes() {
    let rig = Rig::new().await;
    let source = rig.path("Documents");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("report.txt"), b"report").unwrap();
    rig.fake.script([Mode::Reject]);

    let mut run = Run::new(&scan(&rig, &source));
    finish(&rig, &mut run).await;

    assert_eq!(left(&run), [("report.txt", "failed")]);
    let Some(Failed::Content { size, sha256 }) = run.left[0].attempted else {
        panic!("{:?}", run.left[0].attempted);
    };
    assert_eq!((size, run.confirmed.len()), (6, 0));
    assert_eq!(sha256, gramvault_protocol::sha256(b"report").into());
    let mut failed = std::collections::BTreeMap::from([(
        "report.txt".to_owned(),
        run.left[0].attempted.unwrap(),
    )]);
    // Saved again with the same content: still not tried.
    fs::write(source.join("report.txt"), b"report").unwrap();
    let mut plan = scan(&rig, &source);
    assert_eq!(without_failed(&mut plan, &mut failed, &source), 1);
    assert!(plan.items.is_empty());
    // Changed: tried, and accepted this time.
    fs::write(source.join("report.txt"), b"a better report").unwrap();
    let mut plan = scan(&rig, &source);
    assert_eq!(without_failed(&mut plan, &mut failed, &source), 0);
    let mut run = Run::new(&plan);
    finish(&rig, &mut run).await;
    assert_eq!(
        (run.confirmed.as_slice(), left(&run)),
        (&["report.txt".to_owned()][..], vec![])
    );
}

#[tokio::test]
async fn an_encrypted_archive_syncs_changes_renames_and_nothing_twice() {
    let key = Arc::new(gramvault_protocol::crypto::ArchiveKey::generate());
    let rig = Rig::with_recipient(Some(key.recipient_sha256().into())).await;
    rig.catalog
        .handle()
        .unlock(rig.seed.vault_id, key.clone())
        .await
        .unwrap();
    let staging = rig.path("sealed");
    fs::create_dir_all(&staging).unwrap();
    let upload = || {
        UploadService::new(
            rig.catalog.handle(),
            rig.seed.vault_id,
            Stager::new(staging.clone(), 1 << 22, 0, 1 << 20)
                .unwrap()
                .with_archive_key(key.clone()),
        )
    };
    let source = pictures(&rig);
    let mut run = Run::new(&scan(&rig, &source));
    finish_with(&rig, &mut run, &upload).await;
    assert_eq!((run.uploaded, left(&run)), (2, vec![]));

    // The hashes of the archive are of the plain content: nothing to redo.
    let again = scan(&rig, &source);
    assert_eq!((again.items.len(), again.unchanged), (0, 2));

    fs::rename(source.join("cover.jpg"), source.join("front.jpg")).unwrap();
    fs::write(source.join("2026/summer/sea.jpg"), b"a rougher sea").unwrap();
    let changed = scan_after(&rig, &source, &again.seen);
    let renamed = changed
        .items
        .iter()
        .filter(|item| matches!(item.change, Change::Renamed { .. }))
        .count();
    assert_eq!((changed.items.len(), renamed), (2, 1));
    let mut run = Run::new(&changed);
    finish_with(&rig, &mut run, &upload).await;
    assert_eq!((run.uploaded, left(&run)), (2, vec![]));
    let last = scan(&rig, &source);
    assert_eq!((last.items.len(), last.unchanged), (0, 2));
}

/// Restoring an earlier version (#115) through the real queue: the synced
/// folder leaves the file alone, also after a second restore and one that
/// was cancelled, until it changes on the PC.
#[tokio::test]
async fn a_restored_version_is_not_undone_by_the_next_sync() {
    use gramvault_app::usecases::FileOps;
    let rig = Rig::new().await;
    let source = rig.path("Notes");
    fs::create_dir_all(&source).unwrap();
    let file = source.join("notes.txt");
    let vault = rig.seed.vault_id;
    let current = || {
        let view = CatalogReader::open(&rig.path("catalog.sqlite3"))
            .unwrap()
            .sync_view(vault)
            .unwrap();
        let entry = view.tree.into_iter().next().unwrap();
        let version = entry.version_id.unwrap();
        (
            entry.node,
            version,
            (entry.size.unwrap(), entry.sha256.unwrap()),
        )
    };
    let mut versions = Vec::new();
    for content in ["A", "second", "third one"] {
        fs::write(&file, content).unwrap();
        let mut run = Run::new(&scan(&rig, &source));
        finish(&rig, &mut run).await;
        versions.push(current());
    }
    let ops = FileOps::new(rig.catalog.handle(), vault);
    let mut memory = Memory::default();
    let look = |memory: &Memory| scan_held(&rig, &source, &Seen::new(), &memory.holds);
    let restore = async |memory: &mut Memory, version| {
        let (node, now, content) = current();
        let added = VersionId::new_random();
        memory.hold(node.id, added, now, content, Some("notes.txt".to_owned()));
        ops.restore_version(node.id, version, node.revision, added)
            .await
            .unwrap()
    };

    restore(&mut memory, versions[0].1).await;
    assert_eq!(look(&memory).queued, 1, "waits like any edit");
    settle(&rig).await;
    assert_eq!(current().2, versions[0].2);
    let plan = look(&memory);
    assert_eq!((plan.held.len(), plan.items.len()), (1, 0));
    assert_eq!(
        scan(&rig, &source).items.len(),
        1,
        "without the hold it goes"
    );

    // A restore that never happens leaves the first hold in force.
    let queued = restore(&mut memory, versions[1].1).await;
    cancel(&rig)
        .cancel(queued.intention.command.operation_id)
        .await
        .unwrap();
    assert_eq!(look(&memory).held.len(), 1);

    // Another one: the PC has what the first restore gave up.
    restore(&mut memory, versions[1].1).await;
    settle(&rig).await;
    assert_eq!(current().2, versions[1].2);
    let plan = look(&memory);
    assert_eq!((plan.held.len(), plan.items.len()), (1, 0));

    fs::write(&file, "mine").unwrap();
    let plan = look(&memory);
    assert_eq!(plan.released, [current().1]);
    let mut run = Run::new(&plan);
    finish(&rig, &mut run).await;
    assert_eq!(run.uploaded, 1);
    assert_eq!(look(&memory).unchanged, 1);
}

#[tokio::test]
async fn a_folder_that_goes_away_says_nothing_of_its_files() {
    let rig = Rig::new().await;
    let source = pictures(&rig);
    let elsewhere = rig.path("Elsewhere");

    // Before they are queued.
    let mut run = Run::new(&scan(&rig, &source));
    fs::rename(&source, &elsewhere).unwrap();
    let result = send(&rig, &run.next_block().unwrap()).await;
    assert!(result.away && result.handled.is_empty());
    run.record(&result);
    assert_eq!(left(&run), vec![]);

    // Queued, and not copied yet: they fail, and that is not remembered.
    fs::rename(&elsewhere, &source).unwrap();
    let result = send(&rig, &run.next_block().unwrap()).await;
    assert!(!result.away);
    run.record(&result);
    fs::rename(&source, &elsewhere).unwrap();
    settle(&rig).await;
    let result = send(&rig, &run.next_block().unwrap()).await;
    assert!(result.away && result.failed.is_empty());
    run.record(&result);
    assert_eq!((run.uploaded, left(&run)), (0, vec![]));

    // Back: the next sync uploads them.
    fs::rename(&elsewhere, &source).unwrap();
    let mut run = Run::new(&scan(&rig, &source));
    finish(&rig, &mut run).await;
    assert_eq!((run.uploaded, left(&run)), (2, vec![]));
}
