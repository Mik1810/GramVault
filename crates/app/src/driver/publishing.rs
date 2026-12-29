//! The checkpoint being published, a document at a time beside everything else.
use super::*;

struct Publishing<I> {
    job: CheckpointJob,
    /// Not before this: an unconfirmed send is looked for now and then.
    resume_at: Instant,
    /// Since when no step can be taken (connection, write authority).
    blocked_since: Option<Instant>,
    /// The commands that asked for it; none for an automatic one.
    waiters: Vec<I>,
}

/// How long a checkpoint asked for may stay unable to take a step.
pub(super) const STEP_LIMIT: Duration = Duration::from_secs(120);

pub(super) fn overdue(blocked_since: Option<Instant>, now: Instant) -> bool {
    blocked_since.is_some_and(|since| now.saturating_duration_since(since) >= STEP_LIMIT)
}

impl<I> Publishing<I> {
    fn kept_waiting(&self, now: Instant) -> bool {
        !self.waiters.is_empty() && overdue(self.blocked_since, now)
    }

    fn answer(&mut self, sink: &mut dyn DriverSink<I>, outcome: Result<Value, UserError>) {
        for id in self.waiters.drain(..) {
            sink.finished(id, "create_checkpoint", outcome.clone());
        }
    }
}

/// The pause between two looks for a checkpoint document not yet confirmed.
const CONFIRM_INTERVAL: Duration = Duration::from_secs(2);

/// One at a time, asked for or automatic.
pub(super) struct Checkpoints<I> {
    current: Option<Publishing<I>>,
    pub(super) auto: AutoCheckpoint,
}

impl<I> Default for Checkpoints<I> {
    fn default() -> Self {
        Self {
            current: None,
            auto: AutoCheckpoint::default(),
        }
    }
}

impl<I> Checkpoints<I> {
    /// None is being published.
    pub(super) fn idle(&self) -> bool {
        self.current.is_none()
    }

    /// Somebody waits for the one being published.
    pub(super) fn asked_for(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|current| !current.waiters.is_empty())
    }

    /// Asked again while one is wanted: the same answers both. Gives the
    /// command back when there is none to wait for.
    pub(super) fn join(&mut self, id: I) -> Option<I> {
        match self.current.as_mut() {
            Some(current) if !current.waiters.is_empty() => {
                current.waiters.push(id);
                None
            }
            _ => Some(id),
        }
    }

    /// In place of one going on, which must have been given up.
    pub(super) fn begin(&mut self, job: CheckpointJob, waiters: Vec<I>) {
        self.current = Some(Publishing {
            job,
            resume_at: Instant::now(),
            blocked_since: None,
            waiters,
        });
    }

    /// Gives up the one being published, if any, and tells whoever asked.
    pub(super) async fn give_up(
        &mut self,
        vault: Option<&LiveVault>,
        sink: &mut dyn DriverSink<I>,
        why: UserError,
    ) {
        if let Some(mut current) = self.current.take() {
            if let Some(open) = vault {
                open.abandon_checkpoint(&mut current.job).await;
            }
            current.answer(sink, Err(why));
        }
    }

    /// Whether who asked has waited too long for an authority that does not
    /// come back (rights removed, the channel no longer the archive, a
    /// connection stuck). Time spent busy elsewhere does not count. To be told
    /// at every turn whether a step can be taken: the wait is counted here.
    pub(super) fn kept_waiting(&mut self, able: bool) -> bool {
        let Some(current) = self.current.as_mut() else {
            return false;
        };
        current.blocked_since = match able {
            true => None,
            false => current.blocked_since.or(Some(Instant::now())),
        };
        current.kept_waiting(Instant::now())
    }

    pub(super) fn due(&self, now: Instant) -> bool {
        self.current.as_ref().is_some_and(|p| now >= p.resume_at)
    }

    /// One send or one look. With `queued` uploads share the line.
    pub(super) async fn step(
        &mut self,
        live: &mut LiveSession,
        open: &LiveVault,
        queued: bool,
        sink: &mut dyn DriverSink<I>,
    ) {
        let Some(mut current) = self.current.take() else {
            return;
        };
        match open.step_checkpoint(live, &mut current.job).await {
            Ok(CheckpointStep::Done(report)) => {
                self.auto.created();
                tracing::info!(event = "checkpoint", seq = report.seq);
                if current.waiters.is_empty() {
                    sink.background(AUTO_CHECKPOINT, Ok(checkpoint_json(&report)));
                } else {
                    current.answer(sink, Ok(checkpoint_json(&report)));
                    sink.catalog_changed();
                }
            }
            Ok(step) => {
                // Uploads of the queue share the line: look less
                // often, so that the limit of looks lasts longer.
                let pause = if queued {
                    CONFIRM_INTERVAL * 5
                } else {
                    CONFIRM_INTERVAL
                };
                current.resume_at = match step {
                    CheckpointStep::Waiting => Instant::now() + pause,
                    _ => Instant::now(),
                };
                self.current = Some(current);
            }
            Err(error) => {
                open.abandon_checkpoint(&mut current.job).await;
                self.auto.failed(Instant::now());
                tracing::warn!(event = "checkpoint_failed", error = %error);
                current.answer(sink, Err(UserError::from(error)));
            }
        }
    }
}
