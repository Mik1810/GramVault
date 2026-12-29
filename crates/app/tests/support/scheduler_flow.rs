use super::*;
use gramvault_app::{
    committer::EventDocument,
    session::SessionEffect,
    transfer_progress::UploadFrame,
    transfers::{
        CancelOutcome, CancelRegistry, CancelService, Clock as SchedulerClock, ExpectedDocument,
        Limits, RetryPolicy, Scheduler, Stager, SystemClock, UploadService, UploadStep,
        UploadTransport,
    },
};
use gramvault_catalog::outbox::{FailureCode, TransferState};
use gramvault_protocol::crypto::ArchiveKey;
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
    /// What the progress bar was told of files in parts.
    frames: std::sync::Mutex<Vec<UploadFrame>>,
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
            frames: Default::default(),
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

    async fn upload_frame(&self, _id: OperationId, frame: UploadFrame) {
        self.frames.lock().unwrap().push(frame);
    }
}

struct Bed {
    dir: Home,
    catalog: Catalog,
    seed: VaultSeed,
    clock: Clock,
    /// Staging budget, per-document limit and part size of `upload()`.
    staging: (u64, u64, Option<u64>),
    key: Option<Arc<ArchiveKey>>,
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
                staging: (1 << 20, 1 << 20, None),
                key: None,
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
            staging,
            key,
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
                staging,
                key,
            },
            fake,
        )
    }

    fn upload(&self) -> UploadService {
        let root = self.dir.path().join("staging-files");
        fs::create_dir_all(&root).unwrap();
        let (budget, limit, part) = self.staging;
        let mut stager = Stager::new(root, budget, 0, limit).unwrap();
        if let Some(key) = &self.key {
            stager = stager.with_archive_key(key.clone());
        }
        if let Some(part) = part {
            stager = stager.with_part_size(part);
        }
        UploadService::new(self.catalog.handle(), self.seed.vault_id, stager)
    }

    /// One step of the app: the cleanup, a new scheduler run until nothing is
    /// due, and the cleanup again.
    async fn round(&self, probe: &Probe) {
        self.upload().clean_staging().await;
        let mut scheduler = self.scheduler(probe, Limits::default());
        scheduler.rebuild().await.unwrap();
        scheduler.run_until_idle(self.clock.now()).await.unwrap();
        self.upload().clean_staging().await;
        self.clock.advance_to(self.clock.now() + 20_000);
    }

    /// Sends are left pending, as TDLib does, so they are confirmed in a
    /// later round.
    async fn rounds(&self, probe: &Probe) {
        probe.fake.script(vec![Mode::Early; 64]);
        for _ in 0..12 {
            self.round(probe).await;
        }
    }

    /// Removes the staged copies of an operation.
    fn remove_copies(&self, id: OperationId) {
        for entry in fs::read_dir(self.staged("")).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.starts_with(&id.to_string()) && path.is_file() {
                fs::remove_file(path).unwrap();
            }
        }
    }

    fn staged(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("staging-files").join(name)
    }

    /// Stages `content` as the copy of an operation, as an interrupted run
    /// or a file put back after a fork leaves it.
    fn leave_copy(&self, name: String, content: &[u8]) {
        fs::write(self.staged(&name), content).unwrap();
    }

    fn staged_bytes(&self) -> u64 {
        fn below(folder: &std::path::Path) -> u64 {
            fs::read_dir(folder)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    match entry.metadata().unwrap() {
                        metadata if metadata.is_dir() => below(&entry.path()),
                        metadata => metadata.len(),
                    }
                })
                .sum()
        }
        below(&self.dir.path().join("staging-files"))
    }

    async fn failure(&self, id: OperationId) -> Option<FailureCode> {
        self.state(id).await.failure
    }

    async fn states(&self, ids: &[OperationId]) -> Vec<OperationState> {
        let mut states = Vec::new();
        for id in ids {
            states.push(self.state(*id).await.state);
        }
        states
    }

    fn scheduler<'p>(&self, transport: &'p Probe, limits: Limits) -> Scheduler<'p, Probe> {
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
        // Increasing, so that files are taken in the order they are queued.
        static NEXT: AtomicUsize = AtomicUsize::new(1_000);
        let next = NEXT.fetch_add(1, Ordering::SeqCst) as u128;
        let id = OperationId::from_uuid(uuid(next)).unwrap();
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
    let mut scheduler = bed.scheduler(&probe, limits);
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
async fn a_round_ends_in_time_and_the_next_ones_go_on() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let mut ids = Vec::new();
    for n in 0..30 {
        let name = format!("file-{n}.txt");
        ids.push(bed.submit_file(&name, name.as_bytes()).await);
    }
    let probe = Probe::new(fake, Duration::from_millis(20), false);
    let mut rounds = 0;
    loop {
        let mut scheduler = bed.scheduler(&probe, Limits::default());
        scheduler.rebuild().await.unwrap();
        let budget = Duration::from_millis(30);
        if !scheduler.run_for(0, budget).await.unwrap() {
            break;
        }
        rounds += 1;
        if rounds == 1 {
            let sent = probe.sends.load(Ordering::SeqCst);
            assert!(sent < 30, "all sent in one round");
        }
        assert!(rounds < 200, "the rounds do not go on");
    }
    for id in &ids {
        assert_eq!(bed.state(*id).await.state, OperationState::Complete);
    }
    assert_eq!(probe.sends.load(Ordering::SeqCst), 30, "each sent once");
}

#[tokio::test]
async fn service_wait_is_never_retried_early_and_survives_a_restart() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let id = bed.submit_file("limited.txt", FILE).await;
    fake.script([Mode::WaitUntil(5_000)]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    let mut scheduler = bed.scheduler(&probe, Limits::default());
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
    let mut scheduler = bed.scheduler(&probe, Limits::default());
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
    let mut scheduler = bed.scheduler(&probe, Limits::default());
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
    let mut scheduler = bed.scheduler(&probe, Limits::default());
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
    let scheduler = bed.scheduler(&probe, limits);
    let handle = scheduler.handle();
    let stop = async {
        probe.started.notified().await;
        assert!(!handle.apply_session_effect(SessionEffect::IdentifyAccount));
        // Logout or account change: the session asks every job to stop.
        assert!(handle.apply_session_effect(SessionEffect::StopJobs));
    };
    let (stats, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(scheduler.run(), stop)
    })
    .await
    .unwrap();
    assert!(stats.unwrap().dispatched >= 1);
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

#[tokio::test]
async fn a_queue_larger_than_staging_completes() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let mut ids = Vec::new();
    for n in 0..5_u8 {
        ids.push(bed.submit_file(&format!("file-{n}.bin"), &[n; 4_000]).await);
    }
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.rounds(&probe).await;
    assert_eq!(bed.states(&ids).await, vec![OperationState::Complete; 5]);
    // One document and one event each: waiting sends nothing twice.
    assert_eq!(probe.fake.requests(), 10);
    assert_eq!(bed.staged_bytes(), 0);
}

#[tokio::test]
async fn a_file_in_parts_waits_for_the_staging_taken_by_other_files() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 4_000, Some(4_000));
    let large: Vec<u8> = (0..12_000_u32).map(|n| (n % 251) as u8).collect();
    let ids = vec![
        bed.submit_file("large.bin", &large).await,
        bed.submit_file("a.bin", &[1; 4_000]).await,
        bed.submit_file("b.bin", &[2; 4_000]).await,
    ];
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.rounds(&probe).await;
    assert_eq!(bed.states(&ids).await, vec![OperationState::Complete; 3]);
}

#[tokio::test]
async fn a_file_is_queued_while_staging_is_taken_by_another() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let first = bed.submit_file("first.bin", &[1; 6_000]).await;
    bed.upload().advance(first, 0, &fake).await.unwrap();
    let second = bed.submit_file("second.bin", &[2; 6_000]).await;
    assert_eq!(bed.state(second).await.state, OperationState::Queued);
}

#[tokio::test]
async fn a_large_file_is_not_overtaken_while_staging_is_closed() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let first = bed.submit_file("first.bin", &[1; 6_000]).await;
    let large = bed.submit_file("large.bin", &[2; 6_000]).await;
    let small = bed.submit_file("small.bin", &[3; 1_000]).await;
    let folder = bed.submit_directory("folder").await;
    let probe = Probe::new(fake, Duration::ZERO, false);
    probe.fake.script(vec![Mode::Early; 64]);
    bed.round(&probe).await;
    assert_eq!(bed.state(large).await.state, OperationState::Preparing);
    assert_eq!(bed.state(small).await.state, OperationState::Queued);
    for _ in 0..8 {
        bed.round(&probe).await;
    }
    assert_eq!(
        bed.states(&[first, large, small, folder]).await,
        vec![OperationState::Complete; 4]
    );
}

#[tokio::test]
async fn a_waiting_file_can_be_cancelled_and_the_queue_survives_restarts() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let first = bed.submit_file("first.bin", &[1; 6_000]).await;
    let waiting = bed.submit_file("waiting.bin", &[2; 6_000]).await;
    let last = bed.submit_file("last.bin", &[3; 6_000]).await;
    let probe = Probe::new(fake, Duration::ZERO, false);
    probe.fake.script(vec![Mode::Early; 64]);
    bed.round(&probe).await;
    bed.cancel().cancel(waiting).await.unwrap();
    drop(probe);

    let (bed, fake) = bed.reopen();
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.rounds(&probe).await;
    assert_eq!(
        bed.states(&[first, waiting, last]).await,
        vec![
            OperationState::Complete,
            OperationState::Cancelled,
            OperationState::Complete
        ]
    );
}

#[tokio::test]
async fn files_fail_when_only_copies_that_must_stay_take_the_space() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let uncertain = bed.submit_file("uncertain.bin", &[1; 8_000]).await;
    fake.script([Mode::Timeout]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.round(&probe).await;
    bed.cancel().cancel(uncertain).await.unwrap();
    let ids = [
        bed.submit_file("one.bin", &[2; 6_000]).await,
        bed.submit_file("two.bin", &[3; 6_000]).await,
    ];
    for _ in 0..3 {
        bed.round(&probe).await;
    }
    assert_eq!(bed.states(&ids).await, vec![OperationState::Failed; 2]);
    for id in ids {
        assert_eq!(bed.failure(id).await, Some(FailureCode::DiskBudget));
    }
    assert_eq!(bed.staged_bytes(), 8_000, "the uncertain copy stays");
}

#[tokio::test]
async fn a_file_with_its_copy_already_staged_passes_the_files_that_wait() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let head = [
        bed.submit_file("head-1.bin", &[1; 6_000]).await,
        bed.submit_file("head-2.bin", &[2; 6_000]).await,
    ];
    let ready = bed.submit_file("ready.bin", &[3; 9_000]).await;
    bed.leave_copy(format!("{ready}.ready"), &[3; 9_000]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.rounds(&probe).await;
    assert_eq!(bed.state(ready).await.state, OperationState::Complete);
    assert_eq!(bed.states(&head).await, vec![OperationState::Complete; 2]);
}

/// The bar counts the whole file: every part says where it stands, also when
/// it is only looked for on the channel, as after a restart.
#[tokio::test]
async fn every_part_sent_or_looked_for_tells_the_bar_where_it_stands() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 4_000, Some(4_000));
    let large: Vec<u8> = (0..10_000_u32).map(|n| (n % 251) as u8).collect();
    let id = bed.submit_file("large.bin", &large).await;
    let probe = Probe::new(fake, Duration::ZERO, false);
    probe.fake.script([Mode::Confirm, Mode::Pending]);
    let upload = bed.upload();
    while upload.advance(id, 0, &*probe).await.unwrap() != UploadStep::Reconcile {}
    upload.advance(id, 0, &*probe).await.unwrap();
    let frames = probe.frames.lock().unwrap().clone();
    let seen: Vec<_> = frames
        .iter()
        .map(|frame| (frame.before, frame.part, frame.stored_part, frame.whole))
        .collect();
    let first = frames[0].part;
    assert_eq!(
        seen,
        [
            (0, first, first, 10_000),
            (first, first, first, 10_000),
            (first, first, first, 10_000)
        ]
    );
    assert_eq!(frames[0].staged, format!("{id}.p001.ready"));
    assert_eq!(frames[1].staged, format!("{id}.p002.ready"));
}

#[tokio::test]
async fn sent_parts_left_on_disk_are_removed_before_the_next_one() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 4_000, Some(4_000));
    let large: Vec<u8> = (0..12_000_u32).map(|n| (n % 251) as u8).collect();
    let id = bed.submit_file("large.bin", &large).await;
    let upload = bed.upload();
    // The plan, then three of the four parts: each a byte short of the limit.
    for _ in 0..3 {
        upload.advance(id, 0, &fake).await.unwrap();
    }
    // As after a restart between the confirmations and the removals.
    bed.leave_copy(format!("{id}.p001.ready"), &large[..4_000]);
    bed.leave_copy(format!("{id}.p002.ready"), &large[4_000..8_000]);
    assert_eq!(
        upload.advance(id, 0, &fake).await.unwrap(),
        UploadStep::Prepared
    );
    assert_eq!(
        upload.advance(id, 0, &fake).await.unwrap(),
        UploadStep::ReadyToCommit
    );
    assert_eq!(bed.staged_bytes(), 0);
}

#[tokio::test]
async fn files_in_parts_larger_than_staging_together_all_complete() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 4_000, Some(4_000));
    let mut ids = Vec::new();
    for n in 0..3_u8 {
        ids.push(
            bed.submit_file(&format!("large-{n}.bin"), &[n; 12_000])
                .await,
        );
    }
    for n in 3..6_u8 {
        ids.push(
            bed.submit_file(&format!("small-{n}.bin"), &[n; 3_000])
                .await,
        );
    }
    let probe = Probe::new(fake, Duration::ZERO, false);
    probe.fake.script(vec![Mode::Early; 64]);
    for _ in 0..30 {
        bed.round(&probe).await;
    }
    assert_eq!(bed.states(&ids).await, vec![OperationState::Complete; 6]);
}

#[tokio::test]
async fn identical_files_over_the_budget_and_a_failed_send_still_complete() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let mut ids = Vec::new();
    for n in 0..4 {
        ids.push(bed.submit_file(&format!("same-{n}.bin"), &[9; 4_000]).await);
    }
    fake.script([Mode::WaitUntil(30_000)]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.rounds(&probe).await;
    assert_eq!(bed.states(&ids).await, vec![OperationState::Complete; 4]);
}

#[tokio::test]
async fn a_long_lived_scheduler_reopens_staging_after_cleaning() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let ids = [
        bed.submit_file("one.bin", &[1; 6_000]).await,
        bed.submit_file("two.bin", &[2; 6_000]).await,
    ];
    let probe = Probe::new(fake, Duration::ZERO, false);
    let scheduler = Scheduler::new(
        bed.upload(),
        bed.catalog.handle(),
        probe.as_ref(),
        Arc::new(SystemClock),
        Limits {
            park_ms: 50,
            ..Limits::default()
        },
        RetryPolicy::default(),
    );
    let handle = scheduler.handle();
    let stop = async {
        while bed.states(&ids).await != vec![OperationState::Complete; 2] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(handle.shutdown());
    };
    let (stats, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(scheduler.run(), stop)
    })
    .await
    .unwrap();
    stats.unwrap();
}

/// A folder that lets nothing be removed stands for copies held open.
#[cfg(unix)]
#[tokio::test]
async fn a_copy_that_cannot_be_removed_is_not_waited_for() {
    use std::os::unix::fs::PermissionsExt;
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let done = bed.submit_file("done.bin", &[1; 8_000]).await;
    let probe = Probe::new(fake, Duration::ZERO, false);
    let mut scheduler = bed.scheduler(&probe, Limits::default());
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
    drop(scheduler);
    assert_eq!(bed.state(done).await.state, OperationState::Complete);

    let folder = bed.staged("");
    let writable = fs::metadata(&folder).unwrap().permissions();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(bed.upload().clean_staging().await, 0);
    fs::set_permissions(&folder, writable).unwrap();

    let next = bed.submit_file("next.bin", &[2; 6_000]).await;
    bed.upload()
        .advance(next, 0, &probe.fake)
        .await
        .unwrap_err();
    assert_eq!(bed.failure(next).await, Some(FailureCode::DiskBudget));
    // The next cleanup removes it, and it no longer counts as held.
    assert_eq!(bed.upload().clean_staging().await, 1);
}

#[tokio::test]
async fn an_encrypted_queue_larger_than_staging_completes() {
    let key = Arc::new(ArchiveKey::generate());
    let rig = Rig::with_recipient(Some(key.recipient_sha256().into())).await;
    let (mut bed, fake) = Bed::new(rig);
    bed.catalog
        .handle()
        .unlock(bed.seed.vault_id, key.clone())
        .await
        .unwrap();
    bed.key = Some(key);
    // Each sealed document carries 64 KiB of overhead: room for two.
    bed.staging = (400_000, 200_000, Some(80_000));
    let mut ids = Vec::new();
    for n in 0..4_u8 {
        ids.push(
            bed.submit_file(&format!("file-{n}.bin"), &[n; 100_000])
                .await,
        );
    }
    ids.push(bed.submit_file("large.bin", &[9; 500_000]).await);
    let probe = Probe::new(fake, Duration::ZERO, false);
    probe.fake.script(vec![Mode::Early; 64]);
    for _ in 0..30 {
        bed.round(&probe).await;
    }
    assert_eq!(bed.states(&ids).await, vec![OperationState::Complete; 5]);
    assert_eq!(bed.staged_bytes(), 0);
}

/// A link cannot be removed by the stager: it stands for a part held open.
#[cfg(unix)]
#[tokio::test]
async fn a_sent_part_that_cannot_be_removed_does_not_stop_the_upload() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 4_000, Some(4_000));
    let large: Vec<u8> = (0..12_000_u32).map(|n| (n % 251) as u8).collect();
    let id = bed.submit_file("large.bin", &large).await;
    let upload = bed.upload();
    for _ in 0..2 {
        upload.advance(id, 0, &fake).await.unwrap();
    }
    let stuck = bed.staged(&format!("{id}.p001.ready"));
    std::os::unix::fs::symlink(bed.dir.path().join("elsewhere"), &stuck).unwrap();
    for _ in 0..2 {
        assert_eq!(
            upload.advance(id, 0, &fake).await.unwrap(),
            UploadStep::Prepared
        );
    }
}

#[tokio::test]
async fn every_part_takes_its_turn_before_new_whole_files() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (6_000, 4_000, Some(4_000));
    let large: Vec<u8> = (0..12_000_u32).map(|n| (n % 251) as u8).collect();
    let large = bed.submit_file("large.bin", &large).await;
    let mut small = Vec::new();
    for n in 0..4_u8 {
        small.push(
            bed.submit_file(&format!("small-{n}.bin"), &[n; 3_000])
                .await,
        );
    }
    let probe = Probe::new(fake, Duration::ZERO, false);
    // Confirmed at once: the next part is ready while small files wait.
    let mut scheduler = bed.scheduler(&probe, Limits::default());
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
    assert_eq!(bed.state(large).await.state, OperationState::Complete);
}

/// The copy of an upload cancelled while being sent stays only until the send
/// is known to be over: two large ones would leave no room for others.
#[tokio::test]
async fn a_cancelled_send_gives_its_space_back_once_stopped() {
    let whole = |bed: &mut Bed| bed.staging = (10_000, 10_000, None);
    let parts = |bed: &mut Bed| bed.staging = (10_000, 4_000, Some(4_000));
    for set in [whole as fn(&mut Bed), parts] {
        let (mut bed, fake) = Bed::new(Rig::new().await);
        set(&mut bed);
        let id = bed.submit_file("large.bin", &[1; 8_000]).await;
        fake.script([Mode::Pending]);
        let probe = Probe::new(fake, Duration::ZERO, false);
        bed.round(&probe).await;
        let upload = bed.upload();
        assert_eq!(upload.unsettled().await, [], "not cancelled yet");
        assert_eq!(upload.settle(id, &probe.fake).await, None);
        bed.cancel().cancel(id).await.unwrap();
        let held = bed.staged_bytes();
        assert!(held > 0);
        assert_eq!(upload.clean_staging().await, 0);
        assert_eq!(bed.staged_bytes(), held);
        drop(probe);

        // Closed before it could ask: the next run does.
        let (bed, fake) = bed.reopen();
        let upload = bed.upload();
        assert_eq!(upload.unsettled().await, [id]);
        fake.deny(true);
        assert_eq!(upload.settle(id, &fake).await, None);
        assert_eq!(bed.staged_bytes(), held, "unknown: the copy stays");
        fake.deny(false);
        // A large file meanwhile waits for that space instead of failing.
        let next = bed.submit_file("next.bin", &[2; 8_000]).await;
        let probe = Probe::new(fake, Duration::ZERO, false);
        bed.round(&probe).await;
        assert_ne!(bed.state(next).await.state, OperationState::Failed);
        bed.cancel().cancel(next).await.unwrap();
        let fake = &probe.fake;
        fake.clear_script();
        assert_eq!(upload.settle(id, fake).await, Some(true));
        upload.settle_closed(fake).await;
        upload.clean_staging().await;
        assert_eq!(bed.staged_bytes(), 0);
        assert_eq!(upload.unsettled().await, []);
        assert_eq!(bed.state(id).await.state, OperationState::Cancelled);
    }
}

/// A file cancelled while being sent can be uploaded again, also when the
/// send was never settled and its copy is gone, as with earlier versions.
#[tokio::test]
async fn a_file_cancelled_while_sent_can_be_uploaded_again() {
    let whole = |_: &mut Bed| ();
    let parts = |bed: &mut Bed| bed.staging = (20_000, 4_000, Some(4_000));
    for set in [whole as fn(&mut Bed), parts] {
        for (sent, settled) in [
            (Mode::Pending, true),
            (Mode::Pending, false),
            (Mode::Early, false),
            // No temporary id was ever heard of.
            (Mode::Timeout, false),
        ] {
            let (mut bed, fake) = Bed::new(Rig::new().await);
            set(&mut bed);
            let first = bed.submit_file("first.bin", &[1; 8_000]).await;
            fake.script([sent]);
            let probe = Probe::new(fake, Duration::ZERO, false);
            let upload = bed.upload();
            for _ in 0..5 {
                if upload.advance(first, 0, &*probe).await.unwrap() == UploadStep::Reconcile {
                    break;
                }
            }
            bed.cancel().cancel(first).await.unwrap();
            let phase = |op: OperationSnapshot| op.transfer.unwrap().phase;
            assert_eq!(phase(bed.state(first).await), TransferState::Unknown);
            if settled {
                assert_eq!(upload.settle(first, &probe.fake).await, Some(true));
                assert_eq!(phase(bed.state(first).await), TransferState::Cancelled);
            } else {
                bed.remove_copies(first);
            }
            probe.fake.clear_script();

            let again = bed.submit_file("again.bin", &[1; 8_000]).await;
            for _ in 0..4 {
                upload.settle_closed(&probe.fake).await;
                bed.round(&probe).await;
            }
            assert_eq!(bed.state(again).await.state, OperationState::Complete);
            let first = bed.state(first).await;
            assert_eq!(first.state, OperationState::Cancelled);
            assert_eq!(phase(first), TransferState::Cancelled);
            assert_eq!(bed.head().await, 1);
        }
    }
}

/// While Telegram cannot be asked, the content stays held.
#[tokio::test]
async fn a_cancelled_send_in_doubt_still_holds_its_content() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let first = bed.submit_file("first.bin", FILE).await;
    fake.script([Mode::Pending]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.round(&probe).await;
    bed.cancel().cancel(first).await.unwrap();
    let again = bed.submit_file("again.bin", FILE).await;
    bed.round(&probe).await;
    probe.fake.deny(true);
    bed.upload().settle_closed(&probe.fake).await;
    probe.fake.deny(false);
    bed.round(&probe).await;
    assert_eq!(bed.state(again).await.state, OperationState::Preparing);
    assert_eq!(probe.sends.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_cancelled_send_that_had_arrived_needs_no_copy() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let id = bed.submit_file("arrived.txt", FILE).await;
    fake.script([Mode::Early]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    let upload = bed.upload();
    // Sent, and not yet looked for on the channel.
    for _ in 0..5 {
        if upload.advance(id, 0, &*probe).await.unwrap() == UploadStep::Reconcile {
            break;
        }
    }
    assert_eq!(bed.state(id).await.state, OperationState::DataSending);
    assert!(bed.staged_bytes() > 0);
    bed.cancel().cancel(id).await.unwrap();
    upload.settle_closed(&probe.fake).await;
    assert_eq!(bed.staged_bytes(), 0);
}

/// Files whose names only look like staged ones are nobody's.
#[tokio::test]
async fn a_cleanup_leaves_files_it_did_not_write() {
    let (bed, _fake) = Bed::new(Rig::new().await);
    let id = bed.submit_file("closed.txt", FILE).await;
    bed.cancel().cancel(id).await.unwrap();
    let upload = bed.upload();
    let unknown = [
        format!("{id}.backup.part"),
        format!("{id}.personal.ready"),
        format!("{id}.p1.ready"),
        format!("{id}.p000.ready"),
        format!("{id}.p000.part"),
        format!("event-{id}.part"),
    ];
    for name in &unknown {
        bed.leave_copy(name.clone(), b"keep");
    }
    bed.leave_copy(format!("{id}.ready"), FILE);
    bed.leave_copy(format!("{id}.p001.ready"), FILE);
    assert_eq!(upload.clean_staging().await, 1);
    for name in &unknown {
        assert!(bed.staged(name).exists(), "{name}");
    }
    assert!(!bed.staged(&format!("{id}.ready")).exists());
    assert!(!bed.staged(&format!("{id}.p001.ready")).exists());
}

#[tokio::test]
async fn a_send_of_unknown_outcome_does_not_hold_back_files_that_fit() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 10_000, None);
    let unknown = bed.submit_file("unknown.bin", &[1; 8_000]).await;
    fake.script([Mode::Timeout]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    bed.round(&probe).await;
    let large = bed.submit_file("large.bin", &[2; 6_000]).await;
    let small = bed.submit_file("small.bin", &[3; 1_000]).await;
    for _ in 0..3 {
        bed.round(&probe).await;
    }
    assert_eq!(bed.state(unknown).await.state, OperationState::DataUnknown);
    assert_eq!(bed.state(large).await.state, OperationState::Preparing);
    assert_eq!(bed.state(small).await.state, OperationState::Complete);
}

/// Two files in parts, each with a sent part it cannot remove, must not
/// wait for each other: a folder that lets nothing be removed holds both.
#[cfg(unix)]
#[tokio::test]
async fn two_files_holding_their_parts_do_not_wait_for_each_other() {
    use std::os::unix::fs::PermissionsExt;
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 4_000, Some(4_000));
    let large: Vec<u8> = (0..12_000_u32).map(|n| (n % 251) as u8).collect();
    let ids = [
        bed.submit_file("one.bin", &large).await,
        bed.submit_file("two.bin", &large[1..]).await,
    ];
    let upload = bed.upload();
    for id in ids {
        for _ in 0..2 {
            upload.advance(id, 0, &fake).await.unwrap();
        }
    }
    for id in ids {
        bed.leave_copy(format!("{id}.p001.ready"), &large[..4_000]);
    }
    let folder = bed.staged("");
    let writable = fs::metadata(&folder).unwrap().permissions();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    for _ in 0..30 {
        for id in ids {
            let _ = upload.advance(id, 0, &fake).await;
        }
    }
    fs::set_permissions(&folder, writable).unwrap();
    assert_eq!(bed.states(&ids).await, vec![OperationState::Failed; 2]);
}

/// A folder in the place of a sent part stands for one held open for good.
#[cfg(unix)]
#[tokio::test]
async fn a_part_held_for_good_is_not_waited_for_forever() {
    let (mut bed, fake) = Bed::new(Rig::new().await);
    bed.staging = (10_000, 4_000, Some(4_000));
    let large: Vec<u8> = (0..12_000_u32).map(|n| (n % 251) as u8).collect();
    let id = bed.submit_file("large.bin", &large).await;
    let upload = bed.upload();
    for _ in 0..2 {
        upload.advance(id, 0, &fake).await.unwrap();
    }
    fs::create_dir(bed.staged(&format!("{id}.p001.ready"))).unwrap();
    // Room for the next part only once the held one is gone, whatever the size a folder has here.
    bed.leave_copy("unknown".to_owned(), &[0; 6_010]);
    let wait = async |times: usize| {
        for _ in 0..times {
            assert_eq!(
                upload.advance(id, 0, &fake).await.unwrap(),
                UploadStep::WaitingForSpace
            );
        }
    };
    wait(10).await;
    // Let go: the next part goes, and then it is held in turn. The wait
    // starts from scratch.
    fs::remove_dir(bed.staged(&format!("{id}.p001.ready"))).unwrap();
    fs::remove_file(bed.staged("unknown")).unwrap();
    assert_eq!(
        upload.advance(id, 0, &fake).await.unwrap(),
        UploadStep::Prepared
    );
    fs::create_dir(bed.staged(&format!("{id}.p002.ready"))).unwrap();
    bed.leave_copy("unknown".to_owned(), &[0; 6_010]);
    wait(10).await;
    upload.advance(id, 0, &fake).await.unwrap_err();
    assert_eq!(bed.failure(id).await, Some(FailureCode::DiskBudget));
}

/// Paused while Telegram sends it: nothing more is sent until it is resumed,
/// the others go on, and its staged copy stays to go on from.
#[tokio::test]
async fn a_held_upload_waits_and_then_is_sent_once() {
    let whole = |_: &mut Bed| ();
    let parts = |bed: &mut Bed| bed.staging = (20_000, 4_000, Some(4_000));
    for set in [whole as fn(&mut Bed), parts] {
        let (mut bed, fake) = Bed::new(Rig::new().await);
        set(&mut bed);
        let id = bed.submit_file("held.bin", &[1; 8_000]).await;
        fake.script([Mode::Pending]);
        let probe = Probe::new(fake, Duration::ZERO, false);
        bed.round(&probe).await;
        probe.fake.deny(true);
        assert_eq!(bed.upload().hold(id, &probe.fake).await, None);
        probe.fake.deny(false);
        assert_eq!(bed.upload().hold(id, &probe.fake).await, Some(true));
        assert_eq!(bed.upload().hold(id, &probe.fake).await, Some(false));
        probe.fake.clear_script();
        let staged = bed.staged_bytes();
        assert!(staged > 0);

        let other = bed.submit_file("other.txt", FILE).await;
        let sends = probe.sends.load(Ordering::SeqCst);
        for _ in 0..3 {
            let upload = bed.upload().with_held([id].into());
            let mut scheduler = Scheduler::new(
                upload,
                bed.catalog.handle(),
                &*probe,
                Arc::new(Manual(bed.clock.clone())),
                Limits::default(),
                RetryPolicy::default(),
            );
            scheduler.rebuild().await.unwrap();
            scheduler.run_until_idle(bed.clock.now()).await.unwrap();
            bed.upload().clean_staging().await;
            bed.clock.advance_to(bed.clock.now() + 20_000);
        }
        assert_eq!(bed.state(other).await.state, OperationState::Complete);
        assert!(bed.state(id).await.can_be_held());
        assert_eq!(probe.sends.load(Ordering::SeqCst), sends + 1);
        assert_eq!(bed.staged_bytes(), staged);

        for _ in 0..4 {
            bed.round(&probe).await;
        }
        assert_eq!(bed.state(id).await.state, OperationState::Complete);
        assert_eq!(bed.staged_bytes(), 0);
        assert_eq!(bed.head().await, 2);
    }
}

/// It had arrived when the pause came: it is confirmed, not sent again.
#[tokio::test]
async fn a_held_upload_that_had_arrived_is_confirmed() {
    let (bed, fake) = Bed::new(Rig::new().await);
    let id = bed.submit_file("arrived.txt", FILE).await;
    fake.script([Mode::Early]);
    let probe = Probe::new(fake, Duration::ZERO, false);
    let upload = bed.upload();
    for _ in 0..5 {
        if upload.advance(id, 0, &*probe).await.unwrap() == UploadStep::Reconcile {
            break;
        }
    }
    assert_eq!(upload.hold(id, &probe.fake).await, Some(false));
    let sends = probe.sends.load(Ordering::SeqCst);
    for _ in 0..3 {
        bed.round(&probe).await;
    }
    assert_eq!(bed.state(id).await.state, OperationState::Complete);
    assert_eq!(probe.sends.load(Ordering::SeqCst), sends);
}
