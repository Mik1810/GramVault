use super::*;
use gramvault_app::{
    cache::{BlobCache, CacheConfig},
    folders::{ImportService, export_folder, verify_export},
    transfers::{
        Clock as SchedulerClock, DownloadService, Limits, RetryPolicy, Scheduler, Stager,
        UploadService,
    },
};
use gramvault_catalog::jobs::{ItemState, JobState};
use std::sync::Arc;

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

fn mixed_source(rig: &Rig) -> PathBuf {
    let src = rig.path("Holiday");
    fs::create_dir_all(src.join("sub/deep")).unwrap();
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::write(src.join("a.txt"), b"alpha\n").unwrap();
    fs::write(src.join("sub/b.bin"), [9_u8; 300]).unwrap();
    fs::write(src.join("sub/deep/c.txt"), b"deep file\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src.join("a.txt"), src.join("link.txt")).unwrap();
        fs::write(src.join("bad\u{1}name"), b"control character").unwrap();
    }
    src
}

fn import(rig: &Rig) -> ImportService {
    ImportService::new(rig.catalog.handle(), uploads(rig))
}

fn same_tree(left: &Path, right: &Path) {
    let mut names: Vec<_> = fs::read_dir(left)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| {
            n.to_str()
                .is_some_and(|s| !s.contains('\u{1}') && s != "link.txt")
        })
        .collect();
    names.sort();
    for name in names {
        let (a, b) = (left.join(&name), right.join(&name));
        if a.is_dir() {
            assert!(b.is_dir(), "{b:?}");
            same_tree(&a, &b);
        } else {
            assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap(), "{name:?}");
        }
    }
}

#[tokio::test]
async fn a_mixed_folder_is_imported_downloaded_and_compared_byte_for_byte() {
    let rig = Rig::new().await;
    let src = mixed_source(&rig);
    let service = import(&rig);
    let started = service.import_folder(&src, rig.seed.root_id).await.unwrap();
    let expected_skips = if cfg!(unix) { 2 } else { 0 };
    assert_eq!(
        started.skipped, expected_skips,
        "links and invalid names are skipped"
    );
    settle(&rig).await;
    let summary = service.summary(started.job).await.unwrap();
    assert_eq!(summary.pending, 0);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.completed, 7, "root, three folders, three files");
    assert_eq!(summary.skipped, expected_skips);
    let job = rig
        .catalog
        .handle()
        .job(rig.seed.vault_id, started.job)
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Complete);
    let skipped: Vec<_> = rig
        .catalog
        .handle()
        .job_items(rig.seed.vault_id, started.job)
        .await
        .unwrap()
        .into_iter()
        .filter(|i| i.state == ItemState::Skipped)
        .map(|i| i.error.unwrap())
        .collect();
    if cfg!(unix) {
        assert!(skipped.contains(&"link".to_string()));
        assert!(skipped.contains(&"invalid_name".to_string()));
    }

    let cache = BlobCache::open(
        rig.catalog.handle(),
        rig.seed.vault_id,
        CacheConfig {
            root: rig.path("cache"),
            budget_bytes: 1 << 22,
        },
    )
    .unwrap();
    let downloads = DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache);
    let out = rig.path("roundtrip");
    fs::create_dir(&out).unwrap();
    let report = export_folder(
        &downloads,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(started.root),
        &out,
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert!(report.complete);
    assert!(report.root.join("empty").is_dir());
    same_tree(&src, &report.root);
    assert!(verify_export(&report.root).unwrap().mismatched.is_empty());
}

/// Real Windows: a directory junction inside an imported folder is skipped
/// as a link, so nothing outside the chosen folder is uploaded; the source
/// folder itself as a junction is refused.
#[cfg(windows)]
#[tokio::test]
async fn junctions_are_never_followed_by_an_import() {
    let rig = Rig::new().await;
    let outside = rig.path("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.txt"), b"not chosen\n").unwrap();
    let src = rig.path("Chosen");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("a.txt"), b"alpha\n").unwrap();
    super::export_flow::junction(&src.join("shortcut"), &outside);
    let service = import(&rig);
    let started = service.import_folder(&src, rig.seed.root_id).await.unwrap();
    assert_eq!(started.skipped, 1, "the junction is skipped");
    settle(&rig).await;
    let summary = service.summary(started.job).await.unwrap();
    assert_eq!(
        (summary.completed, summary.failed),
        (2, 0),
        "root and a.txt"
    );
    let reasons: Vec<_> = rig
        .catalog
        .handle()
        .job_items(rig.seed.vault_id, started.job)
        .await
        .unwrap()
        .into_iter()
        .filter(|i| i.state == ItemState::Skipped)
        .map(|i| i.error.unwrap())
        .collect();
    assert_eq!(reasons, vec!["link".to_string()]);
    // The chosen folder may not itself be a junction.
    let link = rig.path("LinkedFolder");
    super::export_flow::junction(&link, &outside);
    assert!(
        service
            .import_folder(&link, rig.seed.root_id)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn rescanning_an_interrupted_import_never_duplicates_and_cancel_keeps_committed_items() {
    let rig = Rig::new().await;
    let src = mixed_source(&rig);
    let service = import(&rig);
    let started = service.import_folder(&src, rig.seed.root_id).await.unwrap();
    let operations = count_rows(&rig, "operations");
    let items = count_rows(&rig, "job_items");
    // The walker restarts after a crash: identical intentions, no new rows.
    let rig = rig.reopen();
    let service = import(&rig);
    let again = service
        .resume(started.job, &src, rig.seed.root_id)
        .await
        .unwrap();
    assert_eq!(again.root, started.root);
    assert_eq!(count_rows(&rig, "operations"), operations);
    assert_eq!(count_rows(&rig, "job_items"), items);

    // Commit only the folder structure, then cancel the rest.
    rig.fake.deny(true);
    settle(&rig).await;
    rig.fake.deny(false);
    let summary = service.cancel(started.job).await.unwrap();
    assert_eq!(summary.pending, 0);
    assert!(summary.cancelled + summary.failed > 0);
    let job = rig
        .catalog
        .handle()
        .job(rig.seed.vault_id, started.job)
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    // Nothing committed is removed by the cancel.
    let head = rig
        .catalog
        .handle()
        .vault(rig.seed.vault_id)
        .await
        .unwrap()
        .head_seq;
    assert_eq!(head as i64, count_applied(&rig));
    assert!(
        rig.catalog
            .handle()
            .node(rig.seed.vault_id, started.root)
            .await
            .unwrap()
            .is_none_or(|root| !root.trashed)
    );
}

fn count_rows(rig: &Rig, table: &str) -> i64 {
    Connection::open(rig.path("catalog.sqlite3"))
        .unwrap()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn count_applied(rig: &Rig) -> i64 {
    count_rows(rig, "applied_events")
}
