//! The archive check going on (#124), a short step at a time beside the rest.
use super::*;

/// Label of the end of an archive check (#124).
pub const ARCHIVE_CHECK: &str = "archive_check_done";
/// Longest time between two automatic checks.
pub(super) const MAX_CHECK_DAYS: u32 = 366;
/// How often the driver looks whether an automatic check is due.
pub(super) const CHECK_LOOK_EVERY: Duration = Duration::from_secs(60);
/// Wait after an automatic check that could not be made.
pub(super) const CHECK_RETRY: Duration = Duration::from_secs(15 * 60);
/// Wait after the user stopped a check, whoever began it.
pub(super) const CHECK_STOPPED: Duration = Duration::from_secs(24 * 3600);
/// Refusals in a row that end a check: one may come from a connection that is
/// just changing.
const CHECK_REFUSED: u32 = 3;
/// Between two steps of a check that has more to do at once.
pub(super) const CHECK_POLL: Duration = Duration::from_millis(50);

/// Why a check is not going on now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckPause {
    /// No connection, or the archive's channel cannot be read now.
    Network,
    /// The user's own transfers go first.
    Transfers,
}

/// The archive check going on, as the window shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CheckState {
    pub scope: CheckScope,
    /// Started by the driver.
    pub automatic: bool,
    pub stage: CheckStage,
    pub done: u64,
    pub total: u64,
    pub paused: Option<CheckPause>,
}

struct Checking {
    job: ArchiveCheck,
    work: PathBuf,
    automatic: bool,
    paused: Option<CheckPause>,
    /// Its last step has more to do at once.
    busy: bool,
    refused: u32,
    /// Bytes here of the document being read; they stay while it waits.
    reading: u64,
}

impl Checking {
    fn state(&self, live: &LiveSession) -> CheckState {
        let progress = self.job.progress();
        let waiting = if self.paused.is_some() {
            self.reading
        } else {
            0
        };
        CheckState {
            scope: self.job.scope(),
            automatic: self.automatic,
            stage: progress.stage,
            done: (progress.done + live.aside_done().max(waiting)).min(progress.total),
            total: progress.total,
            paused: self.paused,
        }
    }

    fn new(job: ArchiveCheck, work: PathBuf, automatic: bool) -> Self {
        Self {
            job,
            work,
            automatic,
            paused: None,
            busy: true,
            refused: 0,
            reading: 0,
        }
    }

    async fn end(self, live: &mut LiveSession, open: Option<&LiveVault>) {
        if let Some(open) = open {
            open.stop_check_download(live, false).await;
        }
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

/// One at a time, asked for or automatic.
#[derive(Default)]
pub(super) struct Checks {
    current: Option<Checking>,
    pub(super) auto: AutoCheck,
}

impl Checks {
    pub(super) fn idle(&self) -> bool {
        self.current.is_none()
    }

    pub(super) fn state(&self, live: &LiveSession) -> Option<CheckState> {
        self.current.as_ref().map(|current| current.state(live))
    }

    /// How soon the next step is worth it, while one goes on.
    pub(super) fn pace(&self) -> Option<Duration> {
        self.current
            .as_ref()
            .map(|current| if current.busy { CHECK_POLL } else { READ_POLL })
    }

    /// The one going on was started by the driver.
    pub(super) fn automatic(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|current| current.automatic)
    }

    /// In place of one going on, which must have been ended.
    pub(super) fn begin(&mut self, (job, work): (ArchiveCheck, PathBuf), automatic: bool) {
        self.current = Some(Checking::new(job, work, automatic));
    }

    /// Ends the one going on, if any.
    pub(super) async fn end(&mut self, live: &mut LiveSession, vault: Option<&LiveVault>) {
        if let Some(current) = self.current.take() {
            current.end(live, vault).await;
        }
    }

    /// With `others` moving, a check of the content leaves them the line.
    pub(super) async fn step<I>(
        &mut self,
        live: &mut LiveSession,
        open: &LiveVault,
        others: bool,
        sink: &mut dyn DriverSink<I>,
    ) {
        let Some(current) = self.current.as_mut() else {
            return;
        };
        let reachable = live.session().connection() == crate::session::Connection::Ready
            && live.session().destination().is_ok();
        let paused = if !reachable {
            Some(CheckPause::Network)
        } else if others && current.job.stage() == CheckStage::Content {
            Some(CheckPause::Transfers)
        } else {
            None
        };
        if paused == Some(CheckPause::Transfers) && current.paused != paused {
            open.stop_check_download(live, true).await;
        }
        if paused.is_none() {
            current.reading = live.aside_done();
        }
        current.paused = paused;
        current.busy = false;
        if paused.is_none() {
            let outcome = open
                .step_archive_check(live, &mut current.job, &current.work)
                .await;
            let refused = matches!(
                outcome,
                Err(crate::vault::VaultError::Recovery(
                    crate::recovery::RecoveryError::Denied
                ))
            );
            current.refused = if refused { current.refused + 1 } else { 0 };
            let ended = match outcome {
                Err(_) if refused && current.refused < CHECK_REFUSED => {
                    current.paused = Some(CheckPause::Network);
                    None
                }
                Ok(CheckStep::Working) => {
                    current.busy = true;
                    None
                }
                Ok(CheckStep::Waiting) => None,
                Ok(CheckStep::Done) => Some(Ok(())),
                Err(error) => Some(Err(error)),
            };
            if let Some(ended) = ended
                && let Some(current) = self.current.take()
            {
                let automatic = current.automatic;
                if automatic && ended.is_err() {
                    self.auto.failed(Instant::now());
                }
                tracing::info!(event = "archive_checked", automatic, ok = ended.is_ok());
                current.end(live, Some(open)).await;
                // Files may have become missing, or be back.
                sink.catalog_changed();
                match ended {
                    // Nobody asked: it is tried again later.
                    Err(error) if automatic => {
                        tracing::warn!(event = "auto_check_failed", error = %error)
                    }
                    // With its archive: another may be open by then.
                    Err(error) => sink.background(
                        ARCHIVE_CHECK,
                        Ok(json!({
                            "vault_id": open.vault().as_uuid(),
                            "automatic": false,
                            "error": UserError::from(error),
                        })),
                    ),
                    Ok(()) => {
                        let outcome = open.check_status().await.map(|mut status| {
                            status["automatic"] = json!(automatic);
                            status
                        });
                        sink.background(ARCHIVE_CHECK, outcome.map_err(UserError::from));
                    }
                }
            }
        }
    }
}
