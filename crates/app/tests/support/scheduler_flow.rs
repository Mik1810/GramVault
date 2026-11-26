use super::*;
use gramvault_app::{
    committer::EventDocument,
    session::SessionEffect,
    transfers::{
        CancelOutcome, CancelRegistry, CancelService, Clock as SchedulerClock, ExpectedDocument,
        Limits, RetryPolicy, Scheduler, Stager, UploadService, UploadTransport,
    },
};
use gramvault_catalog::outbox::TransferState;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

struct Manual(Clock);
impl SchedulerClock for Manual {
    fn now_ms(&self) -> i64 {
        self.0.now()
    }
}

/// Transport wrapper: optional delay or block before delegating to the fake,
/// with a counter of concurrent data sends.
struct Probe {
    fake: Fake,
    delay: Duration,
    block: bool,
    started: Notify,
    active: AtomicUsize,
    peak: AtomicUsize,
    sends: AtomicUsize,
}

impl Probe {
    fn new(fake: Fake, delay: Duration, block: bool) -> Arc<Self> {
        Arc::new(Self {
            fake,
            delay,
            block,
            started: Notify::new(),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            sends: AtomicUsize::new(0),
        })
    }
}

impl EventTransport for Probe {
    async fn send_event(&self, document: EventDocument) -> SendOutcome {
        self.fake.send_event(document).await
    }
}

impl UploadTransport for Probe {
    async fn send_data(&self, document: Document) -> SendOutcome {
        self.sends.fetch_add(1, Ordering::SeqCst);
        let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        self.started.notify_one();
        if self.block {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(self.delay).await;
        let outcome = self.fake.send_data(document).await;
        self.active.fetch_sub(1, Ordering::SeqCst);
        outcome
    }

    async fn find_confirmed(
        &self,
        expected: ExpectedDocument,
    ) -> Result<Option<RemoteLocator>, RemoteError> {
        self.fake.find_confirmed(expected).await
    }
}

struct Bed {
    dir: tempfile::TempDir,
    catalog: Catalog,
    seed: VaultSeed,
    clock: Clock,
}

impl Bed {
    fn new(rig: Rig) -> (Self, Fake) {
        let Rig {
            dir,
            catalog,
            seed,
            clock,
            fake,
        } = rig;
        (
            Self {
                dir,
                catalog,
                seed,
                clock,
            },
            fake,
        )
    }

    fn reopen(self) -> (Self, Fake) {
        let Self {
            dir,
            catalog,
            seed,
            clock,
        } = self;
        catalog.close().unwrap();
        let catalog = Rig::open_catalog(dir.path());
        let fake = Fake::open(dir.path().join("remote.json"), clock.clone());
        (
            Self {
                dir,
                catalog,
                seed,
                clock,
            },
            fake,
        )
    }

    fn upload(&self) -> UploadService {
        let root = self.dir.path().join("staging-files");
        fs::create_dir_all(&root).unwrap();
        UploadService::new(
            self.catalog.handle(),
            self.seed.vault_id,
            Stager::new(root, 1 << 20, 0, 1 << 20).unwrap(),
        )
    }

    fn scheduler(&self, transport: Arc<Probe>, limits: Limits) -> Scheduler<Probe> {
        Scheduler::new(
            self.upload(),
            self.catalog.handle(),
            transport,
            Arc::new(Manual(self.clock.clone())),
            limits,
            RetryPolicy::default(),
        )
    }

    async fn submit_file(&self, name: &str, content: &[u8]) -> OperationId {
        let source = self.dir.path().join(format!("source-{name}"));
        fs::write(&source, content).unwrap();
        let id = OperationId::new_random();
        let intention = Intention::new(
            Command {
                operation_id: id,
                vault_id: self.seed.vault_id,
                action: Action::CreateFile {
                    node_id: NodeId::new_random(),
                    parent_id: self.seed.root_id,
                    name: LogicalName::new(name).unwrap(),
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
            },
            DataPlan::Upload { source },
        );
        self.upload().submit(intention).await.unwrap();
        id
    }

    async fn submit_directory(&self, name: &str) -> OperationId {
        let id = OperationId::new_random();
        self.catalog
            .handle()
            .enqueue(
                Intention::new(
                    Command {
                        operation_id: id,
                        vault_id: self.seed.vault_id,
                        action: Action::CreateDirectory {
                            node_id: NodeId::new_random(),
                            parent_id: self.seed.root_id,
                            name: LogicalName::new(name).unwrap(),
                        },
                    },
                    DataPlan::None,
                ),
                time(),
            )
            .await
            .unwrap();
        id
    }

    async fn state(&self, id: OperationId) -> OperationSnapshot {
        self.catalog
            .handle()
            .operation(self.seed.vault_id, id)
            .await
            .unwrap()
    }

    async fn head(&self) -> u64 {
        self.catalog
            .handle()
            .vault(self.seed.vault_id)
            .await
            .unwrap()
            .head_seq
    }

    fn cancel(&self) -> CancelService {
        CancelService::new(
            self.catalog.handle(),
            self.seed.vault_id,
            CancelRegistry::default(),
        )
    }
}

#[tokio::test]
async fn scheduler_completes_mixed_work_within_lane_limits() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let mut ids = Vec::new();
    for n in 0..5 {
        ids.push(
            bed.submit_file(
                &format!("file-{n}.txt"),
                format!("content {n}\n").as_bytes(),
            )
            .await,
        );
    }
    ids.push(bed.submit_directory("folder").await);
    let probe = Probe::new(fake, Duration::from_millis(20), false);
    let limits = Limits {
        upload: 2,
        ..Limits::default()
    };
    let mut scheduler = bed.scheduler(probe.clone(), limits);
    assert_eq!(scheduler.rebuild().await.unwrap(), 6);
    scheduler.run_until_idle(0).await.unwrap();
    for id in &ids {
        assert_eq!(bed.state(*id).await.state, OperationState::Complete);
    }
    assert_eq!(bed.head().await, 6);
    assert_eq!(probe.sends.load(Ordering::SeqCst), 5);
    let peak = probe.peak.load(Ordering::SeqCst);
    assert!(
        (1..=2).contains(&peak),
        "peak concurrent data sends: {peak}"
    );
    assert!(scheduler.next_wake().is_none());
}

#[tokio::test]
async fn service_wait_is_never_retried_early_and_survives_a_restart() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let id = bed.submit_file("limited.txt", FILE).await;
    fake.script([Mode::WaitUntil(5_000)]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    let mut scheduler = bed.scheduler(probe.clone(), Limits::default());
    scheduler.rebuild().await.unwrap();
    bed.clock.advance_to(1_000);
    scheduler.run_until_idle(1_000).await.unwrap();
    let waiting = bed.state(id).await;
    assert_eq!(waiting.state, OperationState::RetryWait);
    assert_eq!(waiting.retry_due_ms, Some(5_000));
    assert_eq!(scheduler.next_wake(), Some(5_000));
    bed.clock.advance_to(4_999);
    scheduler.run_until_idle(4_999).await.unwrap();
    assert_eq!(probe.sends.load(Ordering::SeqCst), 1);
    drop(scheduler);
    drop(probe);

    let (bed, fake) = bed.reopen();
    let probe = Probe::new(fake, Duration::ZERO, false);
    let mut scheduler = bed.scheduler(probe.clone(), Limits::default());
    assert_eq!(scheduler.rebuild().await.unwrap(), 1);
    scheduler.run_until_idle(4_999).await.unwrap();
    assert_eq!(scheduler.next_wake(), Some(5_000));
    assert_eq!(probe.sends.load(Ordering::SeqCst), 0);
    bed.clock.advance_to(5_000);
    scheduler.run_until_idle(5_000).await.unwrap();
    assert_eq!(bed.state(id).await.state, OperationState::Complete);
    assert_eq!(probe.sends.load(Ordering::SeqCst), 1);
    assert_eq!(probe.fake.requests(), 3, "blocked try, data, event");
}

#[tokio::test]
async fn repeated_cancel_is_idempotent_and_never_rewrites_history() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let cancel = bed.cancel();

    let queued = bed.submit_file("queued.txt", FILE).await;
    assert_eq!(
        cancel.cancel(queued).await.unwrap(),
        CancelOutcome::Cancelled {
            remote_copy_possible: false
        }
    );
    let revision = bed.state(queued).await.revision;
    assert_eq!(
        cancel.cancel(queued).await.unwrap(),
        CancelOutcome::AlreadyCancelled
    );
    assert_eq!(bed.state(queued).await.revision, revision);

    let ambiguous = bed.submit_directory("ambiguous").await;
    fake.script([Mode::Timeout]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    let mut scheduler = bed.scheduler(probe.clone(), Limits::default());
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
    let pending = bed.state(ambiguous).await;
    assert_eq!(pending.state, OperationState::EventUnknown);
    for _ in 0..2 {
        assert_eq!(
            cancel.cancel(ambiguous).await.unwrap(),
            CancelOutcome::PendingReconciliation
        );
    }
    assert!(bed.state(ambiguous).await.cancel_requested);
    assert!(probe.fake.finish(-probe.fake.requests()).is_some());
    let later = RetryPolicy::default().reconcile_at(0);
    bed.clock.advance_to(later);
    scheduler.run_until_idle(later).await.unwrap();
    let done = bed.state(ambiguous).await;
    assert_eq!(done.state, OperationState::Complete, "the commit stands");
    assert_eq!(bed.head().await, 1);
    assert_eq!(
        cancel.cancel(ambiguous).await.unwrap(),
        CancelOutcome::AlreadyComplete
    );
    assert!(bed.state(queued).await.transfer.is_none(), "never staged");
}

#[tokio::test]
async fn cancel_during_an_unconfirmed_data_send_keeps_the_orphan_tracked() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let id = bed.submit_file("inflight.txt", FILE).await;
    fake.script([Mode::Pending]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    let mut scheduler = bed.scheduler(probe.clone(), Limits::default());
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
    assert_eq!(bed.state(id).await.state, OperationState::DataSending);
    let outcome = bed.cancel().cancel(id).await.unwrap();
    assert_eq!(
        outcome,
        CancelOutcome::Cancelled {
            remote_copy_possible: true
        }
    );
    let cancelled = bed.state(id).await;
    assert_eq!(
        cancelled.transfer.map(|t| t.phase),
        Some(TransferState::Unknown)
    );
    assert_eq!(bed.head().await, 0);
    assert_eq!(probe.sends.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn shutdown_with_a_full_queue_keeps_every_intention() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let mut ids = Vec::new();
    for n in 0..10 {
        ids.push(
            bed.submit_file(
                &format!("queued-{n}.txt"),
                format!("queued {n}\n").as_bytes(),
            )
            .await,
        );
    }
    let probe = Probe::new(fake, Duration::ZERO, true);
    let limits = Limits {
        upload: 1,
        ..Limits::default()
    };
    let scheduler = bed.scheduler(probe.clone(), limits);
    let handle = scheduler.handle();
    let task = tokio::spawn(scheduler.run());
    tokio::time::timeout(Duration::from_secs(10), probe.started.notified())
        .await
        .unwrap();
    assert!(!handle.apply_session_effect(SessionEffect::IdentifyAccount));
    // Logout or account change: the session asks every job to stop.
    assert!(handle.apply_session_effect(SessionEffect::StopJobs));
    let stats = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(stats.dispatched >= 1);
    assert!(!handle.refresh(ids[0]), "the stopped loop accepts no work");
    assert_eq!(probe.sends.load(Ordering::SeqCst), 1);
    drop(probe);

    let (bed, _fake) = bed.reopen();
    let mut sending = 0;
    for id in &ids {
        let op = bed.state(*id).await;
        assert!(
            matches!(
                op.state,
                OperationState::Queued | OperationState::Preparing | OperationState::DataSending
            ),
            "{:?}",
            op.state
        );
        if op.state == OperationState::DataSending {
            sending += 1;
            assert_eq!(op.next_step(), NextStep::ReconcileData);
        }
    }
    assert_eq!(sending, 1, "only the interrupted send needs reconciliation");
    assert_eq!(bed.head().await, 0);
}
