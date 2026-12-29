//! Crashes of a real process (#125). The parent prepares an archive, a child
//! process works in it and ends at once after the n-th change kept by the
//! fake channel, before hearing of it; the parent then starts from what is on
//! disk. Every n is tried, and one more, where the child gets to the end.
use super::checkpoint_flow::{archive, channel, four_checkpoints, small_parts, target};
use super::fake::CRASHED;
use super::*;
use gramvault_app::{
    folders::export_folder,
    recovery::{create_checkpoint, prune_checkpoints},
    transfers::{Clock as SchedulerClock, Limits, RetryPolicy, Scheduler, Stager, UploadService},
};
use std::{
    collections::BTreeMap,
    process::{Command as Process, Stdio},
    sync::Arc,
};

/// Crashes tried at the same time, each in its own copy of the archive.
const TOGETHER: i64 = 4;

struct At(i64);
impl SchedulerClock for At {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

/// Lets the queue work until nothing is left to do, waits included.
async fn drain(rig: &Rig) {
    let root = rig.path("staging-parts");
    fs::create_dir_all(&root).unwrap();
    for round in 0..10 {
        let now = round * 600_000;
        let uploads = UploadService::new(
            rig.catalog.handle(),
            rig.seed.vault_id,
            Stager::new(root.clone(), 1 << 22, 0, 64 << 10)
                .unwrap()
                .with_part_size(40 << 10),
        );
        let mut scheduler = Scheduler::new(
            uploads,
            rig.catalog.handle(),
            &rig.fake,
            Arc::new(At(now)),
            Limits::default(),
            RetryPolicy::default(),
        );
        scheduler.rebuild().await.unwrap();
        scheduler.run_until_idle(now).await.unwrap();
    }
}

async fn checkpoint(rig: &Rig) -> gramvault_app::recovery::CheckpointReport {
    create_checkpoint(
        &rig.catalog.handle(),
        rig.seed.vault_id,
        &rig.fake,
        &rig.path("checkpoint-work"),
        &small_parts(),
    )
    .await
    .unwrap()
}

async fn prune(rig: &Rig) -> gramvault_app::recovery::PruneReport {
    prune_checkpoints(
        &rig.catalog.handle(),
        &rig.seed,
        &rig.fake,
        &rig.path("prune"),
        None,
    )
    .await
    .unwrap()
}

/// The child: works in a directory made by the parent, and dies there.
#[tokio::test]
#[ignore = "the process that crashes, started by the tests below on a synthetic archive"]
async fn child_that_crashes() {
    let path = PathBuf::from(std::env::var_os("GRAMVAULT_CRASH_DIRECTORY").expect("a directory"));
    let rig = Rig::attach(Home { path, _owner: None });
    rig.fake.die_after(
        std::env::var("GRAMVAULT_CRASH_AFTER")
            .unwrap()
            .parse()
            .unwrap(),
    );
    match std::env::var("GRAMVAULT_CRASH_JOB").unwrap().as_str() {
        "upload" => drain(&rig).await,
        "checkpoint" => assert!(checkpoint(&rig).await.parts > 1),
        "prune" => assert!(prune(&rig).await.blocked.is_none()),
        job => panic!("unknown job {job}"),
    }
}

/// A copy of a prepared archive: preparing one takes far longer than a crash.
fn copy_of(prepared: &Home) -> Rig {
    fn copy(from: &Path, to: &Path) {
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                fs::create_dir(&target).unwrap();
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let owner = tempfile::tempdir().unwrap();
    copy(prepared.path(), owner.path());
    Rig::attach(Home {
        path: owner.path().to_path_buf(),
        _owner: Some(owner),
    })
}

/// Runs `job` in a child that dies after `changes`; true if it did, false if
/// it finished first.
fn crash(rig: Rig, job: &str, changes: i64) -> (Rig, bool) {
    let dir = rig.leave();
    let child = Process::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "crash_flow::child_that_crashes",
            "--ignored",
            "--nocapture",
        ])
        .env("GRAMVAULT_CRASH_DIRECTORY", dir.path())
        .env("GRAMVAULT_CRASH_JOB", job)
        .env("GRAMVAULT_CRASH_AFTER", changes.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let crashed = child.status.code() == Some(CRASHED);
    assert!(
        crashed || child.status.success(),
        "{job}, change {changes}: {}",
        String::from_utf8_lossy(&child.stderr)
    );
    (Rig::attach(dir), crashed)
}

/// Crashes `job` after each of its `total` changes, then lets it finish, and
/// hands every archive left to `check` with the number of changes.
fn after_every_crash<F: Future<Output = ()>>(
    prepared: &Home,
    job: &str,
    total: i64,
    check: impl Fn(Rig, i64) -> F + Sync,
) {
    let check = &check;
    std::thread::scope(|scope| {
        for first in 1..=TOGETHER {
            scope.spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                for changes in (first..=total + 1).step_by(TOGETHER as usize) {
                    let (rig, crashed) = crash(copy_of(prepared), job, changes);
                    assert_eq!(crashed, changes <= total, "{job}, change {changes}");
                    println!("{job}: change {changes} of {total}, crashed: {crashed}");
                    runtime.block_on(check(rig, changes));
                }
            });
        }
    });
}

/// Every file of the archive by its path, read back from the channel.
async fn files(rig: &Rig) -> BTreeMap<String, Vec<u8>> {
    let out = tempfile::tempdir().unwrap();
    let export = export_folder(
        &super::export_flow::downloads(rig),
        &rig.catalog.handle(),
        rig.seed.vault_id,
        None,
        out.path(),
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert!(export.complete, "every file matches its fingerprint");
    let mut found = BTreeMap::new();
    let mut folders = vec![export.root.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(&export.root).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                found.insert(format!("{name}/"), Vec::new());
                folders.push(path);
            } else if path != export.manifest {
                found.insert(name, fs::read(path).unwrap());
            }
        }
    }
    found
}

/// How many documents of each kind the channel holds.
async fn kinds(rig: &Rig) -> BTreeMap<String, usize> {
    let mut kinds = BTreeMap::new();
    for (_, caption) in channel(rig).await {
        let kind = caption.split(' ').nth(1).unwrap().to_owned();
        *kinds.entry(kind).or_default() += 1;
    }
    kinds
}

/// Three changes waiting in the queue: a file in parts, a folder, a file.
async fn queued() -> Rig {
    let rig = Rig::new().await;
    let large: Vec<u8> = (0..100 * 1024_u32).map(|i| (i % 251) as u8).collect();
    for (name, bytes) in [("large.bin", large.as_slice()), ("small.txt", FILE)] {
        let source = rig.path(&format!("source-{name}"));
        fs::write(&source, bytes).unwrap();
        rig.enqueue(
            OperationId::new_random(),
            Action::CreateFile {
                node_id: NodeId::new_random(),
                parent_id: rig.seed.root_id,
                name: LogicalName::new(name).unwrap(),
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
            DataPlan::Upload { source },
        )
        .await;
        if name == "large.bin" {
            rig.enqueue(
                OperationId::new_random(),
                Action::CreateDirectory {
                    node_id: NodeId::new_random(),
                    parent_id: rig.seed.root_id,
                    name: LogicalName::new("folder").unwrap(),
                },
                DataPlan::None,
            )
            .await;
        }
    }
    rig
}

/// A crash after any document reached the channel, a part, a file or an
/// event: what was confirmed stays, nothing is sent twice, and the queue
/// ends as if nothing had happened.
#[tokio::test]
async fn uploads_survive_a_crash_after_every_document_sent() {
    let prepared = queued().await.leave();
    let whole = copy_of(&prepared);
    drain(&whole).await;
    let (expected, sent, on_channel) = (
        files(&whole).await,
        whole.fake.requests(),
        kinds(&whole).await,
    );
    assert_eq!(expected.len(), 3);
    assert_eq!(sent, 7, "three parts, one file, three events");
    let (expected, on_channel) = (&expected, &on_channel);
    after_every_crash(&prepared, "upload", sent, async |rig, changes| {
        let confirmed = rig.snapshot()[5].clone();
        assert_eq!(rig.fake.requests(), changes.min(sent));
        drain(&rig).await;
        let rig = rig.reopen();
        assert_eq!(&files(&rig).await, expected, "crash after change {changes}");
        assert_eq!(rig.fake.requests(), sent, "crash after change {changes}");
        assert_eq!(
            &kinds(&rig).await,
            on_channel,
            "crash after change {changes}"
        );
        let applied = rig.snapshot()[5].clone();
        assert_eq!(applied.len(), 3, "each change once");
        assert_eq!(applied[..confirmed.len()], confirmed);
    });
}

/// Roots of the checkpoints on the channel, newest first, as a new
/// installation finds them.
async fn roots(rig: &Rig) -> Vec<RemoteLocator> {
    let mut roots: Vec<_> = channel(rig)
        .await
        .into_iter()
        .filter(|(_, caption)| caption.split(' ').nth(1) == Some("CHECKPOINT"))
        .map(|(locator, _)| locator)
        .collect();
    roots.reverse();
    roots
}

/// A new installation rebuilds the same archive, starting from a checkpoint.
async fn rebuilds(rig: &Rig, from: u64) {
    let restored = target();
    let report = restored.restore_from(rig, &roots(rig).await).await;
    assert!(
        matches!(report.source, gramvault_app::recovery::RestoreSource::Checkpoint { seq, .. } if seq == from),
        "{:?}, not {from}",
        report.source
    );
    assert!(report.rejected.is_empty());
    assert_eq!(report.unresolved_events, 0);
    assert_eq!(
        restored.snapshot(),
        super::checkpoint_flow::snapshot_of(&rig.path("catalog.sqlite3"))
    );
}

/// A crash while a newer checkpoint is published: until its root is there
/// the older one is used, and the next attempt completes.
#[tokio::test]
async fn a_checkpoint_survives_a_crash_after_every_document_sent() {
    let rig = Rig::new().await;
    let folder = archive(&rig).await;
    let old = checkpoint(&rig).await;
    gramvault_app::usecases::FileOps::new(rig.catalog.handle(), rig.seed.vault_id)
        .rename(folder, LogicalName::new("Renamed").unwrap())
        .await
        .unwrap();
    drain(&rig).await;
    let before = (rig.snapshot(), files(&rig).await);
    let head = rig
        .catalog
        .handle()
        .vault(rig.seed.vault_id)
        .await
        .unwrap()
        .head_seq;
    assert!(head > old.seq);
    let prepared = rig.leave();
    let whole = copy_of(&prepared);
    let parts = checkpoint(&whole).await.parts as i64;
    assert!(parts > 1);
    let before = &before;
    after_every_crash(&prepared, "checkpoint", parts + 1, async |rig, changes| {
        assert_eq!(&(rig.snapshot(), files(&rig).await), before);
        let published = roots(&rig).await.len() == 2;
        assert_eq!(published, changes > parts, "the root goes last");
        rebuilds(&rig, if published { head } else { old.seq }).await;

        let next = checkpoint(&rig).await;
        assert_eq!(next.seq, head);
        rebuilds(&rig, head).await;
    });
}

/// A crash while older checkpoints are deleted: the two kept stay whole, and
/// the next cleanup leaves on the channel exactly what it had but the older.
#[tokio::test]
async fn the_checkpoint_cleanup_survives_a_crash_after_every_deletion() {
    let rig = Rig::new().await;
    let made = four_checkpoints(&rig).await;
    let mut expected = kinds(&rig).await;
    *expected.get_mut("CHECKPOINT").unwrap() -= 2;
    *expected.get_mut("CHECKPOINT_PART").unwrap() -= made[0].parts + made[1].parts;
    let before = rig.snapshot();
    let prepared = rig.leave();
    let total = (made[0].parts + made[1].parts + 2) as i64;
    let (made, expected, before) = (&made, &expected, &before);
    after_every_crash(&prepared, "prune", total, async |rig, changes| {
        assert_eq!(&rig.snapshot(), before);
        rebuilds(&rig, made[3].seq).await;

        let report = prune(&rig).await;
        assert_eq!(report.kept, [made[3].seq, made[2].seq]);
        assert!(report.left.is_empty() && report.blocked.is_none());
        assert_eq!(
            &kinds(&rig).await,
            expected,
            "crash after deletion {changes}"
        );
        let known = rig
            .catalog
            .handle()
            .checkpoints(rig.seed.vault_id)
            .await
            .unwrap();
        assert_eq!(known.len(), 2);
        assert_eq!(
            files(&rig).await.len(),
            4,
            "files and folders are all there"
        );
    });
}
