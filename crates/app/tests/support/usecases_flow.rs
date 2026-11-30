use super::*;
use gramvault_app::{
    transfers::{Clock as SchedulerClock, Limits, RetryPolicy, Scheduler, Stager, UploadService},
    usecases::{FileOps, JobProgress, JobRunner, OpsError, RestoreTarget, Started},
};
use gramvault_catalog::{CatalogError, FileMetadata, jobs::JobState};
use gramvault_domain::{DomainError, JobId, Node};
use std::sync::Arc;

struct Frozen;
impl SchedulerClock for Frozen {
    fn now_ms(&self) -> i64 {
        0
    }
}

async fn settle(rig: &Rig) {
    let root = rig.path("staging-files");
    fs::create_dir_all(&root).unwrap();
    let upload = UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(root, 1 << 20, 0, 1 << 20).unwrap(),
    );
    let mut scheduler = Scheduler::new(
        upload,
        rig.catalog.handle(),
        &rig.fake,
        Arc::new(Frozen),
        Limits::default(),
        RetryPolicy::default(),
    );
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
}

fn ops(rig: &Rig) -> FileOps {
    FileOps::new(rig.catalog.handle(), rig.seed.vault_id)
}

fn runner(rig: &Rig) -> JobRunner {
    JobRunner::new(rig.catalog.handle(), rig.seed.vault_id)
}

async fn folder(rig: &Rig, parent: NodeId, name: &str) -> NodeId {
    let id = NodeId::new_random();
    rig.catalog
        .handle()
        .materialize_directory(
            rig.seed.vault_id,
            id,
            parent,
            LogicalName::new(name).unwrap(),
        )
        .await
        .unwrap();
    id
}

async fn file(rig: &Rig, parent: NodeId, name: &str) -> NodeId {
    let id = NodeId::new_random();
    let mut hash = [0_u8; 32];
    hash[..16].copy_from_slice(id.as_bytes());
    rig.catalog
        .handle()
        .materialize_file(FileMetadata {
            vault_id: rig.seed.vault_id,
            node_id: id,
            parent_id: parent,
            name: LogicalName::new(name).unwrap(),
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
            sha256: Hash256::from_bytes(hash),
            size: 1,
            created_at: time(),
        })
        .await
        .unwrap();
    id
}

async fn node(rig: &Rig, id: NodeId) -> Node {
    rig.catalog
        .handle()
        .node(rig.seed.vault_id, id)
        .await
        .unwrap()
        .unwrap()
}

fn count(rig: &Rig, sql: &str) -> i64 {
    Connection::open(rig.path("catalog.sqlite3"))
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

async fn run_job(rig: &Rig, job: JobId) -> JobProgress {
    for _ in 0..64 {
        match runner(rig).advance(job).await.unwrap() {
            JobProgress::Submitted(_) | JobProgress::Waiting(_) => settle(rig).await,
            done => return done,
        }
    }
    panic!("job did not finish");
}

fn job_of(started: Started) -> JobId {
    match started {
        Started::Job(job) => job.job_id,
        Started::Operation(_) => panic!("expected a job"),
    }
}

#[tokio::test]
async fn move_and_rename_touch_only_their_node_and_cycles_are_refused() {
    let rig = Rig::new().await;
    let source = folder(&rig, rig.seed.root_id, "source").await;
    let target = folder(&rig, rig.seed.root_id, "target").await;
    let mut descendants = Vec::new();
    for d in 0..20 {
        let sub = folder(&rig, source, &format!("d{d}")).await;
        descendants.push(sub);
        for f in 0..15 {
            descendants.push(file(&rig, sub, &format!("f{f}")).await);
        }
    }
    let mut before = Vec::new();
    for id in &descendants {
        before.push(node(&rig, *id).await);
    }
    ops(&rig).move_to(source, target).await.unwrap();
    settle(&rig).await;
    assert_eq!(node(&rig, source).await.parent_id, Some(target));
    for (id, old) in descendants.iter().zip(&before) {
        assert_eq!(&node(&rig, *id).await, old, "descendant rows unchanged");
    }
    // Moving a folder below its own descendant is refused before queueing.
    let refused = ops(&rig).move_to(target, descendants[0]).await;
    assert!(matches!(
        refused,
        Err(OpsError::Catalog(CatalogError::Domain(
            DomainError::Cycle { .. }
        )))
    ));
    assert_eq!(
        count(
            &rig,
            "SELECT count(*) FROM operations WHERE kind='node_move'"
        ),
        1
    );
    ops(&rig)
        .rename(source, LogicalName::new("renamed").unwrap())
        .await
        .unwrap();
    settle(&rig).await;
    let renamed = node(&rig, source).await;
    assert_eq!(renamed.name.unwrap().as_str(), "renamed");
    assert_eq!(renamed.parent_id, Some(target));
}

#[tokio::test]
async fn directory_trash_runs_children_first_resumes_once_and_restores_only_its_items() {
    let rig = Rig::new().await;
    let a = folder(&rig, rig.seed.root_id, "A").await;
    let a1 = file(&rig, a, "a1").await;
    let b = folder(&rig, a, "B").await;
    let b1 = file(&rig, b, "b1").await;
    let old = file(&rig, a, "old").await;
    let unrelated = file(&rig, rig.seed.root_id, "unrelated").await;
    ops(&rig).trash(old).await.unwrap();
    settle(&rig).await;
    assert!(node(&rig, old).await.trashed);

    let job = job_of(ops(&rig).trash(a).await.unwrap());
    let plan: Vec<_> = rig
        .catalog
        .handle()
        .job_items(rig.seed.vault_id, job)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.node_id)
        .collect();
    assert_eq!(plan.len(), 4, "the earlier trashed file is not in the plan");
    assert_eq!(plan[0], b1);
    assert_eq!(plan[3], a);
    // The subtree is leased; unrelated nodes are not.
    assert!(matches!(
        ops(&rig).rename(a1, LogicalName::new("x").unwrap()).await,
        Err(OpsError::Leased { .. })
    ));
    ops(&rig)
        .rename(unrelated, LogicalName::new("still free").unwrap())
        .await
        .unwrap();

    // Two items done, a third submitted, then the process stops.
    for _ in 0..2 {
        assert!(matches!(
            runner(&rig).advance(job).await.unwrap(),
            JobProgress::Submitted(_)
        ));
        settle(&rig).await;
    }
    assert!(matches!(
        runner(&rig).advance(job).await.unwrap(),
        JobProgress::Submitted(_)
    ));
    let rig = rig.reopen();
    assert!(matches!(
        ops(&rig).trash(b).await,
        Err(OpsError::Leased { .. })
    ));
    let resumed = runner(&rig).advance_all().await.unwrap();
    assert!(matches!(resumed[0].1, JobProgress::Waiting(_)));
    assert_eq!(run_job(&rig, job).await, JobProgress::Done);
    for id in [a, a1, b, b1] {
        assert!(node(&rig, id).await.trashed);
    }
    assert_eq!(
        count(
            &rig,
            "SELECT count(*) FROM operations WHERE kind='node_trash'"
        ),
        5,
        "one operation per trashed node, none repeated"
    );

    // A new folder took the name: restore reports it instead of overwriting.
    folder(&rig, rig.seed.root_id, "A").await;
    assert!(matches!(
        ops(&rig).restore(a, RestoreTarget::default()).await,
        Err(OpsError::Catalog(CatalogError::Domain(
            DomainError::NameConflict { .. }
        )))
    ));
    let target = RestoreTarget {
        name: Some(LogicalName::new("A (restored)").unwrap()),
        ..RestoreTarget::default()
    };
    let restore = job_of(ops(&rig).restore(a, target).await.unwrap());
    assert_eq!(run_job(&rig, restore).await, JobProgress::Done);
    let restored = node(&rig, a).await;
    assert!(!restored.trashed);
    assert_eq!(restored.name.unwrap().as_str(), "A (restored)");
    for id in [a1, b, b1] {
        assert!(!node(&rig, id).await.trashed, "restored with the folder");
    }
    assert!(
        node(&rig, old).await.trashed,
        "trashed earlier: stays excluded"
    );
}

#[tokio::test]
async fn an_external_change_pauses_the_job_without_skipping_items() {
    let rig = Rig::new().await;
    let folder_id = folder(&rig, rig.seed.root_id, "C").await;
    let child = file(&rig, folder_id, "c1").await;
    let job = job_of(ops(&rig).trash(folder_id).await.unwrap());
    assert!(matches!(
        runner(&rig).advance(job).await.unwrap(),
        JobProgress::Submitted(_)
    ));
    settle(&rig).await;
    // Another writer path adds a child before the folder item runs.
    let late = file(&rig, folder_id, "late").await;
    let paused = runner(&rig).advance(job).await.unwrap();
    assert_eq!(
        paused,
        JobProgress::Paused {
            node: folder_id,
            reason: "new_children".into()
        }
    );
    assert!(!node(&rig, folder_id).await.trashed);
    assert!(node(&rig, child).await.trashed);
    assert!(matches!(
        runner(&rig).resume(job).await.unwrap(),
        JobProgress::Paused { .. }
    ));
    assert!(matches!(
        ops(&rig).trash(late).await,
        Err(OpsError::Leased { .. })
    ));
    assert_eq!(
        runner(&rig).cancel(job).await.unwrap(),
        JobProgress::Finished(JobState::Cancelled)
    );
    let again = job_of(ops(&rig).trash(folder_id).await.unwrap());
    assert_eq!(run_job(&rig, again).await, JobProgress::Done);
    assert!(node(&rig, late).await.trashed);
    assert!(node(&rig, folder_id).await.trashed);
}

#[tokio::test]
async fn overlapping_unconfirmed_edits_are_refused_until_the_first_is_confirmed() {
    let rig = Rig::new().await;
    let docs = folder(&rig, rig.seed.root_id, "Docs").await;
    let a = file(&rig, docs, "a.txt").await;
    let b = file(&rig, docs, "b.txt").await;
    let name = |text: &str| LogicalName::new(text).unwrap();
    ops(&rig).rename(a, name("first.txt")).await.unwrap();
    // A second edit of the same node waits for the first confirmation.
    assert!(matches!(
        ops(&rig).rename(a, name("second.txt")).await,
        Err(OpsError::Unconfirmed)
    ));
    assert!(matches!(
        ops(&rig).trash(a).await,
        Err(OpsError::Unconfirmed)
    ));
    // Another node cannot take the name a waiting edit is about to use,
    // whatever its case.
    assert!(matches!(
        ops(&rig).rename(b, name("FIRST.TXT")).await,
        Err(OpsError::NameReserved)
    ));
    assert!(matches!(
        ops(&rig).name_free(docs, &name("first.txt")).await,
        Err(OpsError::NameReserved)
    ));
    // A different name in the same folder is fine.
    ops(&rig).rename(b, name("other.txt")).await.unwrap();
    settle(&rig).await;
    let renamed: Node = rig
        .catalog
        .handle()
        .node(rig.seed.vault_id, a)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(renamed.name.unwrap().as_str(), "first.txt");
    // Once confirmed, the next edit of the same node is accepted.
    ops(&rig).rename(a, name("second.txt")).await.unwrap();
    settle(&rig).await;
    let renamed: Node = rig
        .catalog
        .handle()
        .node(rig.seed.vault_id, a)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(renamed.name.unwrap().as_str(), "second.txt");
}

#[tokio::test]
async fn closed_operations_are_listed_newest_first_and_pending_ones_are_not() {
    let rig = Rig::new().await;
    let docs = folder(&rig, rig.seed.root_id, "Docs").await;
    let a = file(&rig, docs, "a.txt").await;
    let b = file(&rig, docs, "b.txt").await;
    let name = |text: &str| LogicalName::new(text).unwrap();
    let first = ops(&rig).rename(a, name("first.txt")).await.unwrap();
    settle(&rig).await;
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let second = ops(&rig).rename(b, name("second.txt")).await.unwrap();
    settle(&rig).await;
    let waiting = ops(&rig).rename(a, name("third.txt")).await.unwrap();
    let recent = rig
        .catalog
        .handle()
        .recent_operations(rig.seed.vault_id, 10)
        .await
        .unwrap();
    let ids: Vec<_> = recent.iter().map(|item| item.operation_id).collect();
    assert_eq!(
        ids,
        vec![
            second.intention.command.operation_id,
            first.intention.command.operation_id
        ]
    );
    assert!(!ids.contains(&waiting.intention.command.operation_id));
    assert!(
        rig.catalog
            .handle()
            .recent_operations(rig.seed.vault_id, 0)
            .await
            .is_err()
    );
}
