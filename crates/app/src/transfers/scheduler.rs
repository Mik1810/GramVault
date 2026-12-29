//! Durable job scheduling for one vault (#16).
//!
//! The catalog is the source of truth: after every job the scheduler reloads
//! the operation and places it again from its persisted state, so a restart
//! rebuilds exactly the same queue. Remote effects stay inside the services
//! (`UploadService`, `Committer`), which persist each Begin* before sending.
use super::{
    UploadError, UploadService, UploadStep, UploadTransport,
    cancel::{CancelRegistry, CancelToken},
    retry::RetryPolicy,
};
use crate::{
    committer::{CommitStep, Committer},
    session::SessionEffect,
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    outbox::{
        DataPlan, FailureCode, NextStep, OperationChange, OperationSnapshot, OperationState,
        OperationUpdate, PartState,
    },
};
use gramvault_domain::{DomainError, OperationId, VaultId};
use gramvault_protocol::scalars::Timestamp;
use std::{
    cmp::{Ordering, Reverse},
    collections::{BinaryHeap, HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::Poll,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

/// Independent concurrency budgets. Commit is always serial per vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    /// Metadata-only validation, and files whose copy is already staged.
    Prepare,
    /// Staging copy and hashing, one file at a time: closed for the rest of
    /// the round once a file finds no room.
    Stage,
    Upload,
    /// Reserved for #17; no download jobs are produced yet.
    Download,
}

// Upload before Stage: a file in parts takes the free room first.
const LANES: [Lane; 4] = [Lane::Prepare, Lane::Upload, Lane::Stage, Lane::Download];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub prepare: usize,
    pub upload: usize,
    pub download: usize,
    /// Every `fairness`-th pick in a lane takes the oldest job, whatever its
    /// priority, so a stream of urgent jobs cannot starve normal ones.
    pub fairness: u32,
    /// Fallback recheck of parked jobs if a wake-up signal was missed.
    pub park_ms: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            prepare: 2,
            upload: 3,
            download: 3,
            fairness: 4,
            park_ms: 60_000,
        }
    }
}

impl Limits {
    fn of(&self, lane: Lane) -> usize {
        match lane {
            Lane::Prepare => self.prepare,
            Lane::Stage => 1,
            Lane::Upload => self.upload,
            Lane::Download => self.download,
        }
        .max(1)
    }
}

/// Deterministic order: higher priority, then older, then smaller ID.
/// `Ord` is arranged so the max-heap pops the job that must run first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobKey {
    pub priority: u8,
    pub created_at: Timestamp,
    pub id: OperationId,
}

impl JobKey {
    pub fn of(op: &OperationSnapshot) -> Self {
        Self {
            priority: op.priority,
            created_at: op.created_at.clone(),
            id: op.intention.command.operation_id,
        }
    }

    fn age(&self) -> Reverse<(String, OperationId)> {
        Reverse((self.created_at.as_str().to_owned(), self.id))
    }
}

impl Ord for JobKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.created_at.as_str().cmp(self.created_at.as_str()))
            .then_with(|| other.id.cmp(&self.id))
    }
}

impl PartialOrd for JobKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkReason {
    /// Another operation must complete first (dependencies, or a peer
    /// uploading the same content).
    Dependencies,
    Peer,
    /// The vault must accept writes before the upload can make progress.
    ReadOnly,
    /// Staging must get room back first.
    Space,
    /// Room held by a send whose outcome is unknown: the others go on.
    Unresolved,
}

/// Where an operation goes next, derived only from its persisted state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Ready(Lane),
    At(i64, Lane),
    Park(ParkReason),
    Commit,
    CommitAt(i64),
    Finished,
}

pub fn placement(op: &OperationSnapshot) -> Placement {
    match op.next_step() {
        NextStep::WaitForDependencies => Placement::Park(ParkReason::Dependencies),
        NextStep::ValidateAndPrepare | NextStep::PrepareData => {
            Placement::Ready(preparation_lane(op))
        }
        NextStep::MarkMetadataReady => Placement::Ready(Lane::Prepare),
        NextStep::DispatchPreparedData | NextStep::ReconcileData => Placement::Ready(Lane::Upload),
        NextStep::RevalidateAndFreeze
        | NextStep::DispatchFrozenEvent
        | NextStep::ReconcileEvent
        | NextStep::ApplyConfirmedEvent => Placement::Commit,
        NextStep::WaitForRetry { not_before_ms } => match op.resume_state {
            Some(OperationState::ReadyToCommit | OperationState::EventSending) => {
                Placement::CommitAt(not_before_ms)
            }
            Some(OperationState::DataSending) => Placement::At(not_before_ms, Lane::Upload),
            _ => Placement::At(not_before_ms, preparation_lane(op)),
        },
        NextStep::Done | NextStep::Intervention | NextStep::Cancelled => Placement::Finished,
    }
}

fn preparation_lane(op: &OperationSnapshot) -> Lane {
    if matches!(op.intention.data, DataPlan::Upload { .. }) {
        Lane::Stage
    } else {
        Lane::Prepare
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    Lane(Lane),
    Refresh,
}

#[derive(Default)]
struct LaneQueue {
    urgent: BinaryHeap<(JobKey, u64)>,
    oldest: BinaryHeap<(Reverse<(String, OperationId)>, u64)>,
    picks: u32,
}

/// Pure queue state: no I/O, no clock. Stale heap entries are skipped lazily
/// by generation, so re-placing or forgetting a job is O(log n).
#[derive(Default)]
pub struct ReadyQueue {
    fairness: u32,
    generation: u64,
    live: HashMap<OperationId, (u64, JobKey)>,
    lanes: HashMap<Lane, LaneQueue>,
    timers: BinaryHeap<Reverse<(i64, OperationId, u64)>>,
    waking: HashMap<(OperationId, u64), Wake>,
    parked: HashMap<OperationId, (u64, ParkReason)>,
}

impl ReadyQueue {
    pub fn new(fairness: u32) -> Self {
        Self {
            fairness: fairness.max(1),
            ..Self::default()
        }
    }

    fn bump(&mut self, key: JobKey) -> u64 {
        self.generation += 1;
        let id = key.id;
        self.parked.remove(&id);
        self.live.insert(id, (self.generation, key));
        self.generation
    }

    pub fn ready(&mut self, key: JobKey, lane: Lane) {
        let generation = self.bump(key.clone());
        let queue = self.lanes.entry(lane).or_default();
        queue.oldest.push((key.age(), generation));
        queue.urgent.push((key, generation));
    }

    pub fn at(&mut self, key: JobKey, due_ms: i64, lane: Lane) {
        self.timer(key, due_ms, Wake::Lane(lane));
    }

    /// Reload this job from the catalog at `due_ms`.
    pub fn refresh_at(&mut self, key: JobKey, due_ms: i64) {
        self.timer(key, due_ms, Wake::Refresh);
    }

    fn timer(&mut self, key: JobKey, due_ms: i64, wake: Wake) {
        let id = key.id;
        let generation = self.bump(key);
        self.timers.push(Reverse((due_ms, id, generation)));
        self.waking.insert((id, generation), wake);
    }

    pub fn park(&mut self, key: JobKey, reason: ParkReason, recheck_ms: i64) {
        let id = key.id;
        self.timer(key, recheck_ms, Wake::Refresh);
        let generation = self.generation;
        self.parked.insert(id, (generation, reason));
    }

    pub fn forget(&mut self, id: OperationId) {
        self.live.remove(&id);
        self.parked.remove(&id);
    }

    fn current(&self, id: OperationId, generation: u64) -> bool {
        self.live.get(&id).is_some_and(|(g, _)| *g == generation)
    }

    /// Moves due timers into their lanes. Returns jobs to reload; nothing is
    /// released before its due time.
    pub fn promote(&mut self, now_ms: i64) -> Vec<OperationId> {
        let mut refresh = Vec::new();
        while let Some(Reverse((due, id, generation))) = self.timers.peek().copied() {
            if due > now_ms {
                break;
            }
            self.timers.pop();
            let wake = self.waking.remove(&(id, generation));
            if !self.current(id, generation) {
                continue;
            }
            match wake {
                Some(Wake::Lane(lane)) => {
                    let key = self.live[&id].1.clone();
                    self.ready(key, lane);
                }
                Some(Wake::Refresh) => {
                    self.forget(id);
                    refresh.push(id);
                }
                None => {}
            }
        }
        refresh
    }

    pub fn pop(&mut self, lane: Lane) -> Option<OperationId> {
        let fairness = self.fairness;
        let queue = self.lanes.get_mut(&lane)?;
        let take_oldest = queue.picks % fairness == fairness - 1;
        let picked = loop {
            let next = if take_oldest {
                queue.oldest.pop().map(|(Reverse((_, id)), g)| (id, g))
            } else {
                queue.urgent.pop().map(|(key, g)| (key.id, g))
            };
            let (id, generation) = next?;
            if self.live.get(&id).is_some_and(|(g, _)| *g == generation) {
                break id;
            }
        };
        queue.picks = queue.picks.wrapping_add(1);
        self.live.remove(&picked);
        Some(picked)
    }

    /// Parked jobs whose reason may be resolved; they must be reloaded.
    pub fn unpark(&mut self, reason: ParkReason) -> Vec<OperationId> {
        let ids: Vec<_> = self
            .parked
            .iter()
            .filter(|(_, (_, r))| *r == reason)
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            self.forget(*id);
        }
        ids
    }

    pub fn next_due(&self) -> Option<i64> {
        self.timers.iter().map(|Reverse((due, ..))| *due).min()
    }

    pub fn is_queued(&self, id: OperationId) -> bool {
        self.live.contains_key(&id)
    }
}

pub trait Clock: Send + Sync + 'static {
    /// Unix time in milliseconds; retry deadlines are persisted in this unit.
    fn now_ms(&self) -> i64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    }
}

fn timestamp(now_ms: i64) -> Result<Timestamp, CatalogError> {
    UNIX_EPOCH
        .checked_add(Duration::from_millis(u64::try_from(now_ms).unwrap_or(0)))
        .and_then(Timestamp::from_system_time)
        .ok_or(CatalogError::InvalidOptions)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Operation { id: OperationId, lane: Lane },
    Commit,
}

#[derive(Debug)]
enum Outcome {
    Refresh,
    Reconcile,
    /// Check again in a moment (a verification download is running, or the
    /// folder of a file does not answer).
    Soon,
    Park(ParkReason),
    Error,
    Committed,
    CommitIdle,
    CommitAt(i64),
}

enum Control {
    Refresh(OperationId),
    Shutdown,
}

enum Event {
    Control(Option<Control>),
    Done(Option<(Job, Outcome)>),
    Timer,
}

type JobFuture<'a> = Pin<Box<dyn Future<Output = (Job, Outcome)> + Send + 'a>>;

/// Jobs run as futures of the scheduler's own task, not spawned tasks, so a
/// transport may borrow the live TDLib session (`TdDocuments<'a>`). Lane
/// budgets keep the set small; hashing still runs on blocking threads.
#[derive(Default)]
struct Running<'a> {
    jobs: Vec<JobFuture<'a>>,
}

impl<'a> Running<'a> {
    fn push(&mut self, job: JobFuture<'a>) {
        self.jobs.push(job);
    }

    fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Drops every in-flight future.
    fn clear(&mut self) {
        self.jobs.clear();
    }

    async fn next(&mut self) -> Option<(Job, Outcome)> {
        if self.jobs.is_empty() {
            return None;
        }
        std::future::poll_fn(|cx| {
            for index in 0..self.jobs.len() {
                if let Poll::Ready(done) = self.jobs[index].as_mut().poll(cx) {
                    drop(self.jobs.swap_remove(index));
                    return Poll::Ready(Some(done));
                }
            }
            Poll::Pending
        })
        .await
    }
}

/// Cheap handle for the UI and services: new or changed operations are
/// reloaded; shutdown stops dispatching and drops in-flight futures, whose
/// durable state is resumed or reconciled on the next start.
#[derive(Clone)]
pub struct SchedulerHandle {
    control: mpsc::UnboundedSender<Control>,
    cancel: CancelRegistry,
}

impl SchedulerHandle {
    pub fn refresh(&self, id: OperationId) -> bool {
        self.control.send(Control::Refresh(id)).is_ok()
    }

    pub fn shutdown(&self) -> bool {
        self.control.send(Control::Shutdown).is_ok()
    }

    /// Session authority ended (logout, closed or changed account): no job
    /// may start or continue under it. Other effects are not scheduler work.
    pub fn apply_session_effect(&self, effect: SessionEffect) -> bool {
        effect == SessionEffect::StopJobs && self.shutdown()
    }

    pub fn cancel_registry(&self) -> CancelRegistry {
        self.cancel.clone()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerStats {
    pub dispatched: u64,
    pub completed: u64,
}

pub struct Scheduler<'a, T> {
    catalog: CatalogHandle,
    vault: VaultId,
    upload: UploadService,
    committer: Committer,
    transport: &'a T,
    clock: Arc<dyn Clock>,
    limits: Limits,
    retry: RetryPolicy,
    cancel: CancelRegistry,
    queue: ReadyQueue,
    semaphores: HashMap<Lane, Arc<Semaphore>>,
    running: Running<'a>,
    in_flight: HashMap<OperationId, Lane>,
    errors: HashMap<OperationId, u64>,
    commit_due: Option<i64>,
    commit_running: bool,
    control: mpsc::UnboundedReceiver<Control>,
    handle: SchedulerHandle,
    stopped: bool,
    stats: SchedulerStats,
    /// Set when a file found no room: nothing new is staged in this round.
    /// A scheduler that outlives the round opens again at this time.
    closed_until: Option<i64>,
    /// Files in parts with a part to send, which stage before whole files;
    /// with the index of the part for those about to send one.
    holding: HashMap<OperationId, Option<u16>>,
    /// Parts that already had their turn.
    served: HashSet<(OperationId, u16)>,
}

impl<'a, T: UploadTransport + Sync> Scheduler<'a, T> {
    pub fn new(
        upload: UploadService,
        catalog: CatalogHandle,
        transport: &'a T,
        clock: Arc<dyn Clock>,
        limits: Limits,
        retry: RetryPolicy,
    ) -> Self {
        let vault = upload.vault();
        let upload = upload.with_retry_policy(retry);
        let committer = Committer::new(catalog.clone(), vault).with_retry_policy(retry);
        let (send, control) = mpsc::unbounded_channel();
        let cancel = CancelRegistry::default();
        let semaphores = LANES
            .iter()
            .map(|lane| (*lane, Arc::new(Semaphore::new(limits.of(*lane)))))
            .collect();
        Self {
            catalog,
            vault,
            upload,
            committer,
            transport,
            clock,
            limits,
            retry,
            queue: ReadyQueue::new(limits.fairness),
            semaphores,
            running: Running::default(),
            in_flight: HashMap::new(),
            errors: HashMap::new(),
            commit_due: None,
            commit_running: false,
            control,
            handle: SchedulerHandle {
                control: send,
                cancel: cancel.clone(),
            },
            cancel,
            stopped: false,
            stats: SchedulerStats::default(),
            closed_until: None,
            holding: HashMap::new(),
            served: HashSet::new(),
        }
    }

    pub fn handle(&self) -> SchedulerHandle {
        self.handle.clone()
    }

    pub fn stats(&self) -> SchedulerStats {
        self.stats
    }

    pub fn queue(&self) -> &ReadyQueue {
        &self.queue
    }

    /// Rebuilds the queue from every pending operation in the catalog.
    pub async fn rebuild(&mut self) -> Result<usize, CatalogError> {
        let mut after = None;
        let mut count = 0;
        loop {
            let page = self
                .catalog
                .pending_operations(self.vault, after, 1000)
                .await?;
            for item in &page.items {
                self.refresh(item.operation_id).await?;
                count += 1;
            }
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        // An outstanding outbox entry is resolved before anything new.
        self.wake_commit(self.clock.now_ms());
        Ok(count)
    }

    /// Reloads one operation and places it from its persisted state.
    pub async fn refresh(&mut self, id: OperationId) -> Result<(), CatalogError> {
        if self.in_flight.contains_key(&id) {
            return Ok(()); // Reclassified when the running job returns.
        }
        let op = match self.catalog.operation(self.vault, id).await {
            Err(CatalogError::NotFound) => {
                self.queue.forget(id);
                self.holding.remove(&id);
                return Ok(());
            }
            result => result?,
        };
        // #96: what waits for a creation that failed or was cancelled would
        // wait for ever, also after a restart.
        if op.next_step() == NextStep::WaitForDependencies && self.orphaned(&op).await? {
            fail_precondition(&self.catalog, self.vault, id).await;
            self.queue.forget(id);
            self.holding.remove(&id);
            return Ok(());
        }
        // Until the user resumes it.
        if self.upload.holds(&op) {
            self.queue.forget(id);
            self.holding.remove(&id);
            return Ok(());
        }
        let key = JobKey::of(&op);
        let now = self.clock.now_ms();
        // A copy already staged needs no room: it goes on even while
        // staging is closed.
        let lane = |lane| {
            if lane == Lane::Stage && self.upload.has_copy(id) {
                Lane::Prepare
            } else {
                lane
            }
        };
        let placed = match placement(&op) {
            Placement::Ready(ready) => Placement::Ready(lane(ready)),
            Placement::At(due, later) => Placement::At(due, lane(later)),
            other => other,
        };
        let pending = op
            .parts
            .iter()
            .find(|part| part.phase == PartState::Pending)
            .map(|part| part.index);
        match pending {
            Some(index)
                if placed == Placement::Ready(Lane::Upload)
                    && !self.served.contains(&(id, index)) =>
            {
                self.holding
                    .insert(id, op.next_part().map(|part| part.index));
            }
            _ => {
                self.holding.remove(&id);
            }
        }
        match placed {
            Placement::Ready(lane) => self.queue.ready(key, lane),
            Placement::At(due, lane) => self.queue.at(key, due, lane),
            Placement::Park(reason) => self.queue.park(key, reason, now + self.limits.park_ms),
            Placement::Commit => {
                self.queue.forget(id);
                self.wake_commit(now);
            }
            Placement::CommitAt(due) => {
                self.queue.forget(id);
                self.wake_commit(due);
            }
            Placement::Finished => {
                self.queue.forget(id);
                self.errors.remove(&id);
            }
        }
        Ok(())
    }

    async fn orphaned(&self, op: &OperationSnapshot) -> Result<bool, CatalogError> {
        for dependency in &op.intention.dependencies {
            let state = self.catalog.operation(self.vault, *dependency).await?.state;
            if matches!(state, OperationState::Failed | OperationState::Cancelled) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn wake_commit(&mut self, at_ms: i64) {
        self.commit_due = Some(self.commit_due.map_or(at_ms, |due| due.min(at_ms)));
    }

    /// Starts every job that is due and fits its lane budget.
    pub async fn dispatch(&mut self, now_ms: i64) -> Result<usize, CatalogError> {
        if self.stopped {
            return Ok(0);
        }
        for id in self.queue.promote(now_ms) {
            self.refresh(id).await?;
        }
        let mut started = 0;
        for lane in LANES {
            if lane == Lane::Stage && (self.closed_until.is_some() || !self.holding.is_empty()) {
                continue;
            }
            loop {
                let Ok(permit) = self.semaphores[&lane].clone().try_acquire_owned() else {
                    break;
                };
                let Some(id) = self.queue.pop(lane) else {
                    break;
                };
                self.spawn_operation(id, lane, now_ms, permit);
                started += 1;
            }
        }
        if !self.commit_running && self.commit_due.is_some_and(|due| due <= now_ms) {
            self.commit_due = None;
            self.spawn_commit(now_ms);
            started += 1;
        }
        self.stats.dispatched += started as u64;
        Ok(started)
    }

    fn spawn_operation(
        &mut self,
        id: OperationId,
        lane: Lane,
        now_ms: i64,
        permit: OwnedSemaphorePermit,
    ) {
        let token = self.cancel.register(id);
        let upload = self.upload.clone();
        let catalog = self.catalog.clone();
        let transport = self.transport;
        let job = Job::Operation { id, lane };
        self.running.push(Box::pin(async move {
            let outcome =
                run_operation(&upload, &catalog, transport, id, lane, now_ms, token).await;
            drop(permit);
            (job, outcome)
        }));
        self.in_flight.insert(id, lane);
    }

    fn spawn_commit(&mut self, now_ms: i64) {
        let committer = self.committer.clone();
        let upload = self.upload.clone();
        let transport = self.transport;
        let retry = self.retry;
        self.running.push(Box::pin(async move {
            let outcome = run_commit(&committer, &upload, transport, retry, now_ms).await;
            (Job::Commit, outcome)
        }));
        self.commit_running = true;
    }

    /// Waits for one running job and places its operation again.
    /// Returns false when nothing is running.
    pub async fn complete_one(&mut self) -> Result<bool, CatalogError> {
        let Some((job, outcome)) = self.running.next().await else {
            return Ok(false);
        };
        self.finish(job, outcome).await?;
        Ok(true)
    }

    async fn finish(&mut self, job: Job, outcome: Outcome) -> Result<(), CatalogError> {
        let now = self.clock.now_ms();
        self.stats.completed += 1;
        match job {
            Job::Operation { id, lane } => {
                self.in_flight.remove(&id);
                self.cancel.release(id);
                self.finish_operation(id, lane, outcome, now).await?;
            }
            Job::Commit => {
                self.commit_running = false;
                match outcome {
                    Outcome::Committed => {
                        self.wake_commit(now);
                        for id in self.queue.unpark(ParkReason::Dependencies) {
                            self.refresh(id).await?;
                        }
                    }
                    Outcome::CommitAt(at) => self.wake_commit(at),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    async fn finish_operation(
        &mut self,
        id: OperationId,
        lane: Lane,
        outcome: Outcome,
        now: i64,
    ) -> Result<(), CatalogError> {
        let key = match self.catalog.operation(self.vault, id).await {
            Ok(op) => JobKey::of(&op),
            Err(CatalogError::NotFound) => return Ok(()),
            Err(error) => return Err(error),
        };
        let wakes_peers = releases_peers(lane, &outcome);
        // A file in parts that sent, or tried to send, one has had its turn.
        // Waiting for a peer stages nothing: the turn is not used up.
        if let Some(Some(index)) = self.holding.remove(&id)
            && !matches!(
                outcome,
                Outcome::Park(ParkReason::Peer | ParkReason::Dependencies)
            )
        {
            self.served.insert((id, index));
        }
        match outcome {
            Outcome::Reconcile => {
                self.errors.remove(&id);
                self.queue.at(key, self.retry.reconcile_at(now), lane);
            }
            Outcome::Park(reason) => {
                if reason == ParkReason::Space {
                    self.closed_until.get_or_insert(now + self.limits.park_ms);
                }
                self.queue.park(key, reason, now + self.limits.park_ms);
            }
            Outcome::Soon => self.queue.at(key, now.saturating_add(SOON_MS), lane),
            Outcome::Error => {
                let count = self.errors.entry(id).or_insert(0);
                *count += 1;
                let delay = self.retry.backoff_ms(id, *count);
                self.queue.refresh_at(key, now.saturating_add(delay));
            }
            _ => {
                self.errors.remove(&id);
                self.refresh(id).await?;
            }
        }
        if wakes_peers {
            for peer in self.queue.unpark(ParkReason::Peer) {
                self.refresh(peer).await?;
            }
        }
        Ok(())
    }

    /// Dispatches and completes jobs until nothing is due at `now_ms`.
    /// Intended for deterministic tests and one-shot drains.
    pub async fn run_until_idle(&mut self, now_ms: i64) -> Result<(), CatalogError> {
        loop {
            self.dispatch(now_ms).await?;
            if !self.complete_one().await? {
                return Ok(());
            }
        }
    }

    /// The same, but starts nothing more once `budget` is over: what runs is
    /// waited for. Whether it was cut short, so that there may be more to do.
    pub async fn run_for(&mut self, now_ms: i64, budget: Duration) -> Result<bool, CatalogError> {
        let started = std::time::Instant::now();
        let mut cut = false;
        loop {
            if !cut {
                self.dispatch(now_ms).await?;
            }
            if !self.complete_one().await? {
                return Ok(cut);
            }
            cut = cut || started.elapsed() >= budget;
        }
    }

    pub fn next_wake(&self) -> Option<i64> {
        match (self.queue.next_due(), self.commit_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Event loop: rebuild, then dispatch on timers, completions and
    /// refresh requests, without polling. Returns after `shutdown`.
    pub async fn run(mut self) -> Result<SchedulerStats, CatalogError> {
        self.rebuild().await?;
        while !self.stopped {
            let now = self.clock.now_ms();
            // This scheduler lives across rounds: staging opens again only
            // after the same cleanup a new round would do.
            if self.closed_until.is_some_and(|due| due <= now) {
                self.upload.clean_staging().await;
                self.closed_until = None;
                self.served.clear();
            }
            self.dispatch(now).await?;
            let wake = [self.next_wake(), self.closed_until]
                .into_iter()
                .flatten()
                .min();
            let sleep = wake.map_or(Duration::from_secs(3600), |due| {
                Duration::from_millis(u64::try_from(due.saturating_sub(now)).unwrap_or(0))
            });
            let busy = !self.running.is_empty();
            let event = tokio::select! {
                biased;
                message = self.control.recv() => Event::Control(message),
                done = self.running.next(), if busy => Event::Done(done),
                () = tokio::time::sleep(sleep) => Event::Timer,
            };
            match event {
                Event::Control(Some(Control::Refresh(id))) => self.refresh(id).await?,
                Event::Control(Some(Control::Shutdown) | None) => self.stopped = true,
                Event::Done(Some((job, outcome))) => self.finish(job, outcome).await?,
                Event::Done(None) | Event::Timer => {}
            }
        }
        // Durable state makes dropping in-flight work safe: a send whose
        // result was not recorded is reconciled, never resent blindly.
        self.running.clear();
        self.in_flight.clear();
        Ok(self.stats)
    }
}

/// An upload that ended may free the transfer its peers wait for. One that
/// has just parked waiting for a peer freed nothing: waking peers then would
/// wake itself, and run_until_idle would spin without end.
/// Delay before looking again at a verification download.
const SOON_MS: i64 = 1_000;

fn releases_peers(lane: Lane, outcome: &Outcome) -> bool {
    lane == Lane::Upload
        && !matches!(
            outcome,
            Outcome::Park(ParkReason::Peer | ParkReason::Space | ParkReason::Unresolved)
        )
}

async fn run_operation<T: UploadTransport + Sync>(
    upload: &UploadService,
    catalog: &CatalogHandle,
    transport: &T,
    id: OperationId,
    lane: Lane,
    now_ms: i64,
    mut token: CancelToken,
) -> Outcome {
    crate::debug_marks::mark("op_begin", format_args!("{id} {lane:?}"));
    let vault = upload.vault();
    let op = match catalog.operation(vault, id).await {
        Ok(op) => op,
        Err(_) => return Outcome::Error,
    };
    if token.is_cancelled() || op.state == OperationState::Cancelled {
        return Outcome::Refresh;
    }
    if matches!(op.intention.data, DataPlan::None) {
        return prepare_metadata(catalog, vault, &op).await;
    }
    crate::debug_marks::mark("op_advance", format_args!("{id} {:?}", op.state));
    let work = upload.advance(id, now_ms, transport);
    let result = if matches!(lane, Lane::Prepare | Lane::Stage) {
        // Staging has no remote effect: a cancel may drop it midway.
        tokio::select! {
            result = work => result,
            () = token.cancelled() => return Outcome::Refresh,
        }
    } else {
        work.await
    };
    crate::debug_marks::mark(
        "op_end",
        format_args!("{id} {:?}", result.as_ref().map_err(|e| e.to_string())),
    );
    match result {
        Ok(UploadStep::Reconcile) => Outcome::Reconcile,
        Ok(UploadStep::WaitingForPeer) => Outcome::Park(ParkReason::Peer),
        Ok(UploadStep::WaitingForDependencies) => Outcome::Park(ParkReason::Dependencies),
        Ok(UploadStep::WaitingForSpace) => Outcome::Park(ParkReason::Space),
        Ok(UploadStep::WaitingForUnresolved) => Outcome::Park(ParkReason::Unresolved),
        Ok(UploadStep::WaitingForSource) => Outcome::Soon,
        Ok(_) => Outcome::Refresh,
        // Staging failures were persisted as terminal by the service.
        Err(UploadError::Staging(_)) => Outcome::Refresh,
        Err(UploadError::Catalog(CatalogError::Domain(DomainError::ReadOnly { .. }))) => {
            Outcome::Park(ParkReason::ReadOnly)
        }
        Err(UploadError::Catalog(CatalogError::Domain(_))) => {
            fail_precondition(catalog, vault, id).await
        }
        Err(UploadError::Catalog(CatalogError::DependenciesPending)) => {
            Outcome::Park(ParkReason::Dependencies)
        }
        // TDLib is still fetching the document to verify: look again soon,
        // without counting it as a failure.
        Err(UploadError::Remote(crate::remote::RemoteError::InProgress)) => Outcome::Soon,
        Err(_) => Outcome::Error,
    }
}

async fn prepare_metadata(
    catalog: &CatalogHandle,
    vault: VaultId,
    op: &OperationSnapshot,
) -> Outcome {
    if !matches!(
        op.next_step(),
        NextStep::ValidateAndPrepare | NextStep::MarkMetadataReady
    ) {
        return Outcome::Refresh;
    }
    let id = op.intention.command.operation_id;
    match catalog
        .update_operation(OperationUpdate {
            vault_id: vault,
            operation_id: id,
            expected_revision: op.revision,
            change: OperationChange::MetadataReady,
        })
        .await
    {
        Ok(_) | Err(CatalogError::OperationChanged) => Outcome::Refresh,
        Err(CatalogError::DependenciesPending) => Outcome::Park(ParkReason::Dependencies),
        // The tree no longer accepts the intention: terminal, kept for audit.
        Err(CatalogError::Domain(_) | CatalogError::InvalidTransition) => {
            fail_precondition(catalog, vault, id).await
        }
        Err(_) => Outcome::Error,
    }
}

async fn fail_precondition(catalog: &CatalogHandle, vault: VaultId, id: OperationId) -> Outcome {
    let Ok(op) = catalog.operation(vault, id).await else {
        return Outcome::Error;
    };
    if op.event.is_some() {
        return Outcome::Refresh;
    }
    match catalog
        .update_operation(OperationUpdate {
            vault_id: vault,
            operation_id: id,
            expected_revision: op.revision,
            change: OperationChange::FailKnown {
                code: FailureCode::Precondition,
            },
        })
        .await
    {
        Ok(_) | Err(CatalogError::OperationChanged | CatalogError::InvalidTransition) => {
            Outcome::Refresh
        }
        Err(_) => Outcome::Error,
    }
}

async fn run_commit<T: UploadTransport + Sync>(
    committer: &Committer,
    upload: &UploadService,
    transport: &T,
    retry: RetryPolicy,
    now_ms: i64,
) -> Outcome {
    let Ok(now) = timestamp(now_ms) else {
        return Outcome::CommitAt(now_ms.saturating_add(retry.base_ms));
    };
    match committer.advance(now, now_ms, transport).await {
        Ok(CommitStep::Idle) => Outcome::CommitIdle,
        Ok(CommitStep::Received(_) | CommitStep::Rejected(_)) => Outcome::Committed,
        Ok(CommitStep::Deferred { until_ms, .. }) => Outcome::CommitAt(until_ms),
        Ok(CommitStep::Reconcile(id)) => match upload.reconcile_event(id, transport).await {
            Ok(Some(_)) => Outcome::Committed,
            _ => Outcome::CommitAt(retry.reconcile_at(now_ms)),
        },
        Err(_) => Outcome::CommitAt(now_ms.saturating_add(retry.base_ms)),
    }
}

#[cfg(test)]
mod tests;
