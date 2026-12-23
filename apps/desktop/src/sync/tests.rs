use super::*;
use gramvault_app::sync::Block;
use std::sync::atomic::AtomicUsize;

fn archive(root: &Path) -> Archive {
    let archive = Archive {
        data_root: root.join("data"),
        account: 7,
        vault: VaultId::new_random(),
    };
    std::fs::create_dir_all(archive.folder().unwrap()).unwrap();
    archive
}

fn empty_view() -> SyncView {
    SyncView {
        root: NodeId::new_random(),
        tree: Vec::new(),
        pending: Vec::new(),
        trashed: Vec::new(),
    }
}

#[test]
fn a_folder_is_added_listed_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let archive = archive(&root);
    let view = empty_view();
    let pictures = root.join("Pictures");
    std::fs::create_dir(&pictures).unwrap();

    let source = check(&archive, &pictures).unwrap();
    let id = add(&archive, source, view.root).unwrap();
    let listed = folders(&archive, &view).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].target, Some(Vec::new()));
    assert_eq!(
        check(&archive, &pictures).unwrap_err().code,
        Code::SyncFolderOverlaps
    );
    assert_eq!(
        check(&archive, &archive.data_root).unwrap_err().code,
        Code::SyncFolderReserved
    );
    finished(&archive, id, 3, 1).unwrap();
    let listed = folders(&archive, &view).unwrap();
    assert_eq!((listed[0].uploaded, listed[0].skipped), (3, 1));
    remove(&archive, id).unwrap();
    assert!(folders(&archive, &view).unwrap().is_empty());
}

#[test]
fn one_sync_at_a_time_from_check_to_result() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let archive = archive(&root);
    let view = empty_view();
    let pictures = root.join("Pictures");
    std::fs::create_dir(&pictures).unwrap();
    std::fs::write(pictures.join("a.txt"), b"a").unwrap();
    std::fs::write(pictures.join("b.tmp"), b"b").unwrap();
    let id = add(&archive, pictures, view.root).unwrap();

    let jobs = Jobs::default();
    assert_eq!(jobs.status(archive.vault).phase, "idle");
    let (first, stop, seen) = jobs.begin(archive.vault, id).unwrap();
    assert_eq!(
        jobs.begin(archive.vault, id).unwrap_err().code,
        Code::BusyRetry
    );
    jobs.scanned(first, scan(&archive, &view, id, &stop, &seen));
    // A check dismissed and started again: the late answer is ignored, and
    // the old preview cannot be confirmed.
    jobs.dismiss(first);
    let (preview, stop, seen) = jobs.begin(archive.vault, id).unwrap();
    jobs.scanned(first, Err(UserError::new(Code::Unexpected)));
    assert_eq!(jobs.status(archive.vault).phase, "scanning");
    jobs.scanned(preview, scan(&archive, &view, id, &stop, &seen));
    assert!(jobs.confirm(archive.vault, first).is_err());
    let status = jobs.status(archive.vault);
    assert_eq!(
        (status.phase, status.new, status.ignored, status.files),
        ("ready", 1, 1, 1)
    );
    assert_eq!(jobs.page(archive.vault, false, 0, 10)[0].path, "a.txt");
    // Another archive sees nothing of it.
    assert!(jobs.confirm(VaultId::new_random(), preview).is_err());

    let (folder, run, ..) = jobs.confirm(archive.vault, preview).unwrap();
    assert_eq!((folder, run.files), (id, 1));
    jobs.dismiss(preview);
    assert_eq!(jobs.status(archive.vault).phase, "applying");
    jobs.ended(preview, Ok(run));
    assert_eq!(jobs.status(archive.vault).phase, "done");
    // Another archive sees nothing of it, and it does not come back.
    assert_eq!(jobs.status(VaultId::new_random()).phase, "idle");
    assert_eq!(jobs.status(archive.vault).phase, "idle");
}

#[tokio::test]
async fn stop_ends_the_retries_of_a_queue_that_stays_full() {
    let stop = AtomicBool::new(false);
    let stops = AtomicUsize::new(0);
    let calls = AtomicUsize::new(0);
    let run = drive(
        Run::new(&plan_of(3)),
        Uuid::new_v4(),
        &stop,
        async |command| match command {
            Command::SyncStep { block, .. } if !block.entries.is_empty() => {
                if calls.fetch_add(1, Ordering::SeqCst) == 2 {
                    stop.store(true, Ordering::Relaxed);
                }
                Err(UserError::new(Code::BusyRetry))
            }
            // Nothing of it was queued: all that is watched is gone.
            Command::SyncStep { block, .. } => answer(&block),
            Command::SyncStop { operations, .. } => {
                stops.fetch_add(operations.len(), Ordering::SeqCst);
                Ok(serde_json::Value::Null)
            }
            _ => panic!("unexpected"),
        },
        |_| (),
        Duration::ZERO,
    )
    .await
    .unwrap();
    assert_eq!(stops.load(Ordering::SeqCst), 3);
    assert_eq!((run.outstanding(), run.left.len()), (0, 0));
}

fn plan_of(files: usize) -> Plan {
    let dir = tempfile::tempdir().unwrap();
    for n in 0..files {
        std::fs::write(dir.path().join(format!("{n}.txt")), b"x").unwrap();
    }
    let view = empty_view();
    build(
        dir.path(),
        view.root,
        &view,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        &AtomicBool::new(false),
        &mut |_| (),
    )
    .unwrap()
    .0
}

/// Queues every entry, and confirms what it watches.
fn answer(block: &Block) -> CommandResult {
    let result = BlockResult {
        handled: block
            .entries
            .iter()
            .map(|entry| (entry.operation, None))
            .collect(),
        finished: block
            .watch
            .iter()
            .map(|watched| (watched.operation, true))
            .collect(),
        ..Default::default()
    };
    Ok(serde_json::to_value(result).unwrap())
}

#[tokio::test]
async fn a_plan_is_sent_in_blocks_and_a_busy_queue_is_asked_again() {
    let calls = AtomicUsize::new(0);
    let run = drive(
        Run::new(&plan_of(250)),
        Uuid::new_v4(),
        &AtomicBool::new(false),
        async |command| {
            // Every other call finds the queue full.
            if calls.fetch_add(1, Ordering::SeqCst).is_multiple_of(2) {
                return Err(UserError::new(Code::BusyRetry));
            }
            let Command::SyncStep { block, .. } = command else {
                panic!("a step");
            };
            answer(&block)
        },
        |_| (),
        Duration::ZERO,
    )
    .await
    .unwrap();
    assert_eq!((run.uploaded, run.left.len()), (250, 0));
}

#[tokio::test]
async fn stop_queues_nothing_more_and_waits_for_what_was_sent() {
    let stop = AtomicBool::new(false);
    let stops = AtomicUsize::new(0);
    let queued = AtomicUsize::new(0);
    let run = drive(
        Run::new(&plan_of(250)),
        Uuid::new_v4(),
        &stop,
        async |command| match command {
            Command::SyncStep { block, .. } => {
                queued.fetch_add(block.entries.len(), Ordering::SeqCst);
                stop.store(true, Ordering::Relaxed);
                answer(&block)
            }
            Command::SyncStop { operations, .. } => {
                stops.fetch_add(operations.len(), Ordering::SeqCst);
                Ok(serde_json::Value::Null)
            }
            _ => panic!("unexpected"),
        },
        |_| (),
        Duration::ZERO,
    )
    .await
    .unwrap();
    let sent = queued.load(Ordering::SeqCst);
    // Only the few on their way: what "Stop" cannot cancel stays small.
    assert_eq!(sent, 8);
    assert_eq!(stops.load(Ordering::SeqCst), sent);
    assert_eq!(run.outstanding(), 0);
}

#[tokio::test]
async fn an_error_of_the_session_ends_the_sync() {
    let error = drive(
        Run::new(&plan_of(1)),
        Uuid::new_v4(),
        &AtomicBool::new(false),
        async |_| Err(UserError::new(Code::SessionClosed)),
        |_| (),
        Duration::ZERO,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, Code::SessionClosed);
}

#[test]
fn the_automatic_sync_is_due_after_opening_then_at_intervals() {
    let mut schedule = Schedule::default();
    let vault = VaultId::new_random();
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    assert!(!schedule.due(None, at(0), false));
    assert!(!schedule.due(Some(vault), at(0), false));
    assert!(!schedule.due(Some(vault), at(19), false));
    assert!(schedule.due(Some(vault), at(20), false));
    assert!(!schedule.due(Some(vault), at(25), false));
    assert!(schedule.due(Some(vault), at(30), true));
    assert!(schedule.due(Some(vault), at(30 + 15 * 60), false));
    // Another archive waits again.
    assert!(!schedule.due(Some(VaultId::new_random()), at(2000), false));
}

#[test]
fn an_automatic_folder_that_pauses_is_left_until_looked_at() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let archive = archive(&root);
    let view = empty_view();
    let pictures = root.join("Pictures");
    std::fs::create_dir(&pictures).unwrap();
    let id = add(&archive, check(&archive, &pictures).unwrap(), view.root).unwrap();
    assert!(automatic(&archive).unwrap().is_empty());

    set_automatic(&archive, &view, id, true).unwrap();
    assert_eq!(automatic(&archive).unwrap(), [id]);
    change(&archive, id, |folder| {
        folder.paused = Some(Paused {
            modified: 30,
            total: 40,
        });
    })
    .unwrap();
    assert!(automatic(&archive).unwrap().is_empty());
    assert_eq!(waiting(&archive), 1);
    remember(&archive, id, &Run::default()).unwrap();
    assert_eq!(automatic(&archive).unwrap(), [id]);
}

#[test]
fn an_automatic_check_waits_for_a_preview_to_be_closed() {
    let jobs = Jobs::default();
    let vault = VaultId::new_random();
    let (preview, ..) = jobs.begin(vault, Uuid::from_u128(1)).unwrap();
    assert!(jobs.begin_automatic(vault, Uuid::from_u128(2)).is_none());
    jobs.scanned(preview, Ok(Plan::default()));
    assert!(jobs.begin_automatic(vault, Uuid::from_u128(2)).is_none());
    jobs.dismiss(preview);
    assert!(jobs.begin_automatic(vault, Uuid::from_u128(2)).is_some());
    assert!(jobs.status(vault).automatic);
}

#[test]
fn turning_off_or_removing_a_folder_stops_its_sync() {
    let jobs = Jobs::default();
    let vault = VaultId::new_random();
    let folder = Uuid::from_u128(1);
    let (preview, ..) = jobs.begin_automatic(vault, folder).unwrap();
    jobs.cancel(Uuid::from_u128(2), true);
    assert!(!jobs.stopped(preview));
    jobs.cancel(folder, true);
    assert!(jobs.stopped(preview));
    // What was checked before is not uploaded.
    jobs.scanned(preview, Ok(Plan::default()));
    assert!(jobs.confirm(vault, preview).is_err());

    // A sync asked by the user goes on when only the automatic is turned off.
    let (preview, ..) = jobs.begin(vault, folder).unwrap();
    jobs.cancel(folder, true);
    assert!(!jobs.stopped(preview));
    jobs.cancel(folder, false);
    assert!(jobs.stopped(preview));
}

#[test]
fn a_late_answer_leaves_a_newer_sync_alone() {
    let jobs = Jobs::default();
    let vault = VaultId::new_random();
    let (old, ..) = jobs.begin_automatic(vault, Uuid::from_u128(1)).unwrap();
    jobs.ended(old, Ok(Run::default()));
    let (new, ..) = jobs.begin(vault, Uuid::from_u128(2)).unwrap();

    jobs.stop(old);
    jobs.dismiss(old);
    jobs.ended(old, Err(UserError::new(Code::Unexpected)));

    assert!(!jobs.stopped(new));
    assert_eq!(jobs.status(vault).phase, "scanning");
    // Nor does an automatic check of another archive take its place.
    assert!(
        jobs.begin_automatic(VaultId::new_random(), Uuid::from_u128(3))
            .is_none()
    );
}

#[test]
fn stop_leaves_the_pause_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let archive = archive(&root);
    let view = empty_view();
    let pictures = root.join("Pictures");
    std::fs::create_dir(&pictures).unwrap();
    let id = add(&archive, check(&archive, &pictures).unwrap(), view.root).unwrap();
    set_automatic(&archive, &view, id, true).unwrap();
    change(&archive, id, |folder| {
        folder.paused = Some(Paused {
            modified: 21,
            total: 25,
        });
    })
    .unwrap();

    let mut run = Run::default();
    run.stop();
    remember(&archive, id, &run).unwrap();

    assert!(!eligible(&archive, id));
}

#[test]
fn folders_writing_to_the_same_place_are_not_synced_by_themselves() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let archive = archive(&root);
    let view = empty_view();
    let [one, two] = ["One", "Two"].map(|name| {
        let path = root.join(name);
        std::fs::create_dir(&path).unwrap();
        add(&archive, check(&archive, &path).unwrap(), view.root).unwrap()
    });

    for id in [one, two] {
        assert_eq!(
            set_automatic(&archive, &view, id, true).unwrap_err().code,
            Code::SyncTargetShared
        );
    }
    assert!(automatic(&archive).unwrap().is_empty());
    remove(&archive, two).unwrap();
    set_automatic(&archive, &view, one, true).unwrap();
}

#[test]
fn stop_drops_a_checked_plan_that_waits() {
    let jobs = Jobs::default();
    let vault = VaultId::new_random();
    let (preview, ..) = jobs.begin(vault, Uuid::from_u128(1)).unwrap();
    jobs.scanned(preview, Ok(Plan::default()));

    jobs.stop(preview);

    assert_eq!(jobs.status(vault).phase, "idle");
    assert!(jobs.begin_automatic(vault, Uuid::from_u128(2)).is_some());
}

#[test]
fn exclusions_are_saved_clear_a_pause_and_stay_below_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let archive = archive(dir.path());
    let source = dir.path().join("Pictures");
    std::fs::create_dir_all(source.join("raw/2026")).unwrap();
    let id = add(&archive, source.clone(), NodeId::new_random()).unwrap();
    change(&archive, id, |folder| {
        folder.paused = Some(Paused {
            modified: 30,
            total: 40,
        });
    })
    .unwrap();

    let texts = |value: &str| vec![value.to_owned()];
    assert_eq!(
        set_excluded(&archive, id, &[], &texts("a/b"))
            .unwrap_err()
            .code,
        Code::SyncExcludeInvalid
    );
    set_excluded(&archive, id, &texts("raw"), &texts("*.ISO")).unwrap();
    let saved = folder(&archive, id).unwrap();
    assert_eq!(saved.exclude.folders, texts("raw"));
    assert_eq!(saved.exclude.extensions, texts("iso"));
    assert_eq!(saved.paused, None);

    // The same again changes nothing, so a pause and a running sync stay.
    change(&archive, id, |folder| {
        folder.paused = Some(Paused {
            modified: 30,
            total: 40,
        });
    })
    .unwrap();
    assert!(
        !set_excluded(&archive, id, &texts("raw"), &texts("iso"))
            .unwrap()
            .1
    );
    assert!(folder(&archive, id).unwrap().paused.is_some());

    // A check made before the exclusions changed neither pauses nor uploads.
    change(&archive, id, |folder| folder.paused = None).unwrap();
    let mut stale = Plan::default();
    assert!(!unattended(&archive, &empty_view(), id, &mut stale).unwrap());
    assert_eq!(folder(&archive, id).unwrap().paused, None);

    assert_eq!(
        excluded_folder(&source, &source.join("raw/2026")).unwrap(),
        "raw/2026"
    );
    for outside in [source.as_path(), dir.path()] {
        assert_eq!(
            excluded_folder(&source, outside).unwrap_err().code,
            Code::SyncExcludeOutside
        );
    }
}
