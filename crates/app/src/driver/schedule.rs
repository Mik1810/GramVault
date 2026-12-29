//! When the driver does something nobody asked for: each of these only says
//! whether its moment has come. The loop decides, and in which order.
use super::*;

/// Label of the channel check run once after an archive opens.
pub const STARTUP_CHECK: &str = "startup_check";
/// Label of the channel check run again after the connection came back.
pub const RECONNECT_CHECK: &str = "reconnect_check";
/// Label of the light channel read after another PC wrote to the channel,
/// or after a while with nothing heard (STORAGE-02).
pub const CHANNEL_RECHECK: &str = "channel_recheck";
/// Remote copies verified by the startup and reconnect checks: none, so the
/// archive opens at once; [`CopySweep`] reads them right after.
pub(super) const STARTUP_COPY_CHECKS: u64 = 0;
/// Remote copies read by one step of the sweep (a getMessage each), between
/// two looks at the commands: small, so a command waits at most a moment.
pub(super) const SWEEP_BATCH: u64 = 10;
/// How often an idle driver looks for copies still to check, once a sweep
/// has finished (files uploaded elsewhere arrive with unknown copies).
pub(super) const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Reads every remote copy whose availability is unknown, a few at a time,
/// when nothing else runs: after a rebuild from the channel all of them are,
/// and the explorer shows them as "to check" until read.
#[derive(Debug, Default)]
pub(crate) struct CopySweep {
    last: Option<Instant>,
    /// Copies still unknown after the last step, while they keep decreasing.
    remaining: Option<u64>,
}

impl CopySweep {
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.remaining.is_some_and(|left| left > 0)
            || self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= SWEEP_EVERY)
    }

    /// Records a step. A step that leaves as many unknown copies as before
    /// (network trouble, a copy that keeps failing) ends the sweep until the
    /// next look, instead of reading the same copies every second.
    pub(crate) fn record(&mut self, now: Instant, unknown: Option<u64>) {
        let progressing = match (unknown, self.remaining) {
            (Some(left), Some(before)) => left < before,
            (Some(left), None) => left > 0,
            (None, _) => false,
        };
        self.last = Some(now);
        self.remaining = if progressing { unknown } else { None };
    }
}
/// Shortest time between two checks after a reconnection: a flaky Wi-Fi
/// must not turn into a check every few seconds.
pub(super) const RECHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Wait after the last message from another PC before reading the channel:
/// a burst of changes is read once.
pub(super) const ACTIVITY_SETTLE: Duration = Duration::from_secs(2);
/// A channel read when nothing was heard for this long: the safety net for
/// a message whose update never arrived (STORAGE-02).
pub(super) const IDLE_RECHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Which channel check is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckKind {
    /// Once after an archive opens.
    Startup,
    /// After the connection was lost and came back.
    Reconnect,
    /// A message from another PC reached the channel.
    Activity,
    /// Nothing heard for [`IDLE_RECHECK_EVERY`].
    Idle,
}

impl CheckKind {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Startup => STARTUP_CHECK,
            Self::Reconnect => RECONNECT_CHECK,
            Self::Activity | Self::Idle => CHANNEL_RECHECK,
        }
    }

    /// A light recheck waits while a file is being sent: it would read the
    /// uncertain send back to verify it, which holds the driver for minutes
    /// and reports the channel unreachable when that read stalls. The
    /// scheduler resolves sends on its own.
    pub(super) fn waits_for(self, transfer: Option<TransferProgress>) -> bool {
        matches!(self, Self::Activity | Self::Idle)
            && transfer.is_some_and(|transfer| transfer.direction == Direction::Upload)
    }

    /// Startup and reconnect checks also start the sweep of remote copies;
    /// the light rechecks only read the new history.
    pub(super) fn sweeps_copies(self) -> bool {
        matches!(self, Self::Startup | Self::Reconnect)
    }
}

/// When the driver checks the channel: once after an archive opens; again
/// after the connection was lost and came back (what happened on the
/// channel while offline is not known from updates alone), at most every
/// [`RECHECK_EVERY`]; shortly after another PC wrote to the channel; and
/// every [`IDLE_RECHECK_EVERY`] without a check (STORAGE-02).
#[derive(Debug, Default)]
pub(crate) struct ChannelCheck {
    checked: Option<gramvault_domain::VaultId>,
    lost: bool,
    last: Option<Instant>,
    /// The latest message from another PC not read yet.
    activity: Option<Instant>,
}

impl ChannelCheck {
    /// Remembers a lost connection once the open archive has been checked.
    pub(crate) fn observe(&mut self, connection: crate::session::Connection) {
        if self.checked.is_some() && offline(connection) {
            self.lost = true;
        }
    }

    /// Remembers a message from another PC; before the first check of an
    /// archive the startup check reads it anyway.
    pub(crate) fn activity(&mut self, now: Instant) {
        if self.checked.is_some() {
            self.activity = Some(now);
        }
    }

    pub(crate) fn due(&self, vault: gramvault_domain::VaultId, now: Instant) -> Option<CheckKind> {
        if self.checked != Some(vault) {
            return Some(CheckKind::Startup);
        }
        let since = |at: Instant| now.saturating_duration_since(at);
        if self.lost && self.last.is_none_or(|last| since(last) >= RECHECK_EVERY) {
            return Some(CheckKind::Reconnect);
        }
        if self.activity.is_some_and(|at| since(at) >= ACTIVITY_SETTLE) {
            return Some(CheckKind::Activity);
        }
        self.last
            .is_some_and(|last| since(last) >= IDLE_RECHECK_EVERY)
            .then_some(CheckKind::Idle)
    }

    pub(crate) fn done(&mut self, vault: gramvault_domain::VaultId, now: Instant) {
        self.checked = Some(vault);
        self.lost = false;
        self.last = Some(now);
        self.activity = None;
    }
}

/// Whether a light recheck found something the user did not know yet: changes
/// applied, lost access, or a read-only state that differs from the one
/// `known` from the previous check. Copies already known missing or a block
/// already shown are not repeated every few minutes.
pub(crate) fn recheck_worth_showing(report: &Value, known: &Value) -> bool {
    report["read_only"] != *known
        || report["access"]
            .as_str()
            .is_some_and(|access| access != "Ok")
        || report["replay_applied"].as_u64().unwrap_or(0) > 0
}

/// Automatic quick checks (#124): off until the window sends its setting. One
/// overdue runs at the first quiet moment, so nothing is lost while closed.
#[derive(Debug, Default)]
pub(crate) struct AutoCheck {
    days: u32,
    not_before: Option<Instant>,
}

impl AutoCheck {
    pub(crate) fn set(&mut self, days: u32) {
        *self = Self {
            days,
            not_before: None,
        };
    }

    pub(crate) fn due_to_look(&self, now: Instant) -> bool {
        self.days > 0 && self.not_before.is_none_or(|at| now >= at)
    }

    pub(crate) fn looked(&mut self, now: Instant) {
        self.not_before = Some(now + CHECK_LOOK_EVERY);
    }

    pub(crate) fn failed(&mut self, now: Instant) {
        self.not_before = Some(now + CHECK_RETRY);
    }

    pub(crate) fn stopped(&mut self, now: Instant) {
        self.not_before = Some(now + CHECK_STOPPED);
    }

    /// Whether the check that ended at `last` is old enough at `now`, both in
    /// Unix seconds. One in the future comes from a clock set back.
    pub(crate) fn wanted(&self, last: Option<i64>, now: i64) -> bool {
        last.is_none_or(|last| last > now || now - last >= i64::from(self.days) * 86_400)
    }
}

pub(super) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Label of a checkpoint the driver created by itself.
pub const AUTO_CHECKPOINT: &str = "auto_checkpoint_done";
/// Label of a cleanup of superseded checkpoints the driver ran (#65).
pub const CHECKPOINTS_PRUNED: &str = "checkpoints_pruned";
/// How often the driver looks whether a checkpoint is due.
pub(super) const CHECKPOINT_LOOK_EVERY: Duration = Duration::from_secs(60);
/// Wait after a failed automatic checkpoint.
pub(super) const CHECKPOINT_RETRY: Duration = Duration::from_secs(15 * 60);

/// Automatic checkpoints (#27): one every `every` confirmed changes since the
/// newest complete checkpoint. Off until the window sends its setting, so a
/// user who turned them off never gets one at startup.
#[derive(Debug, Default)]
pub(crate) struct AutoCheckpoint {
    every: Option<u64>,
    looked: Option<Instant>,
    retry_after: Option<Instant>,
    /// STORAGE-03: a realignment just read many changes again; one
    /// checkpoint comes sooner than `every`, so the next rebuild starts
    /// from it.
    soon: bool,
    /// #65: delete superseded checkpoints after each new one (Settings).
    prune: bool,
    /// A cleanup is waiting for a quiet moment.
    prune_due: bool,
    prune_retry_after: Option<Instant>,
}

/// Changes since the newest checkpoint after which a realignment asks for a
/// checkpoint at once.
pub(crate) const CHECKPOINT_AFTER_REALIGN: u64 = 100;

/// Checkpoint bytes worth one change of replay (#65): about 0.4 MB/s of
/// download times 0.1 s to fetch and apply one change after the parallel
/// replay (GV-26).
pub const CHECKPOINT_BYTES_PER_CHANGE: u64 = 40_000;

/// The balanced frequency for a checkpoint of `estimated_bytes` (#65): a new
/// checkpoint once replaying the changes since the last one would cost
/// about as much as downloading it, so a restore stays within about twice
/// the checkpoint download. The setting in Settings is the minimum; this
/// only raises it for large archives.
pub fn balanced_checkpoint_every(estimated_bytes: u64) -> u64 {
    estimated_bytes
        .div_ceil(CHECKPOINT_BYTES_PER_CHANGE)
        .min(MAX_CHECKPOINT_EVERY)
}

impl AutoCheckpoint {
    pub(crate) fn set(&mut self, every: u64) {
        self.every = (every > 0).then_some(every);
        self.looked = None;
        self.retry_after = None;
    }

    /// After a realignment: a checkpoint at the first quiet moment, if
    /// automatic checkpoints are on and enough changes are not covered.
    pub(crate) fn after_realign(&mut self) {
        self.soon = true;
        self.looked = None;
    }

    /// Whether `since` changes call for a checkpoint now, with `every` the
    /// frequency in use. The request after a realignment stays until a
    /// checkpoint is made, or goes when few changes are left to cover.
    pub(crate) fn wanted(&mut self, since: u64, every: u64) -> bool {
        if since < CHECKPOINT_AFTER_REALIGN {
            self.soon = false;
        }
        since >= every || self.soon
    }

    pub(crate) fn created(&mut self) {
        self.soon = false;
        self.prune_due = self.prune;
    }

    /// Turning the cleanup on asks for one at once, for the checkpoints
    /// already superseded; turning it off drops a waiting one.
    pub(crate) fn set_prune(&mut self, on: bool) {
        self.prune_due = on && (self.prune_due || !self.prune);
        self.prune = on;
        self.prune_retry_after = None;
    }

    /// Whether a cleanup should run now: on, asked for, not waiting after a
    /// failure.
    pub(crate) fn prune_wanted(&self, now: Instant) -> bool {
        self.prune && self.prune_due && self.prune_retry_after.is_none_or(|at| now >= at)
    }

    /// A cleanup ran: done, or tried again after `CHECKPOINT_RETRY`.
    pub(crate) fn pruned(&mut self, ok: bool, now: Instant) {
        if ok {
            self.prune_due = false;
            self.prune_retry_after = None;
        } else {
            self.prune_retry_after = Some(now + CHECKPOINT_RETRY);
        }
    }

    /// The frequency to check against now, if it is time to look: on, not
    /// looked at in the last minute, not waiting after a failure.
    pub(crate) fn due_to_look(&self, now: Instant) -> Option<u64> {
        let every = self.every?;
        if self.retry_after.is_some_and(|at| now < at)
            || self
                .looked
                .is_some_and(|at| now.saturating_duration_since(at) < CHECKPOINT_LOOK_EVERY)
        {
            return None;
        }
        Some(every)
    }

    pub(crate) fn looked(&mut self, now: Instant) {
        self.looked = Some(now);
    }

    pub(crate) fn failed(&mut self, now: Instant) {
        self.retry_after = Some(now + CHECKPOINT_RETRY);
    }
}

/// Whether a check found something the user should see. A check after a
/// reconnection that found everything in order stays silent.
pub(crate) fn check_found_something(report: &Value) -> bool {
    let count = |key: &str| report[key].as_u64().unwrap_or(0);
    !report["read_only"].is_null()
        || report["access"]
            .as_str()
            .is_some_and(|access| access != "Ok")
        || count("copies_missing") > 0
        || count("copies_inaccessible") > 0
        || count("still_ambiguous") > 0
        || count("unresolved_events") > 0
        || count("replay_applied") > 0
}
/// First wait between automatic attempts; doubled after each failure.
pub(super) const BACKGROUND_INTERVAL: Duration = Duration::from_secs(60);
pub(super) const BACKGROUND_MAX: Duration = Duration::from_secs(15 * 60);

/// When the driver completes pending operations on its own: vault open,
/// something pending, a usable connection, and the backoff elapsed. A
/// failure doubles the wait so a broken channel is not hammered.
#[derive(Debug, Default)]
pub(crate) struct Background {
    last: Option<Instant>,
    failures: u32,
}

impl Background {
    /// No wait while steps succeed; after a failure one minute, doubling up
    /// to fifteen.
    pub(crate) fn wait(&self) -> Duration {
        match self.failures {
            0 => Duration::ZERO,
            failures => BACKGROUND_INTERVAL
                .saturating_mul(1 << (failures - 1).min(8))
                .min(BACKGROUND_MAX),
        }
    }

    pub(crate) fn due(
        &self,
        pending: Option<u64>,
        connection: crate::session::Connection,
        now: Instant,
    ) -> bool {
        pending.is_some_and(|count| count > 0)
            && !offline(connection)
            && self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= self.wait())
    }

    pub(crate) fn record(&mut self, at: Instant, ok: bool) {
        self.last = Some(at);
        self.failures = if ok { 0 } else { self.failures + 1 };
    }
}

/// Forwards the system's Internet access to TDLib, which does not watch the
/// network itself. Only changes seen while running are forwarded: a network
/// where Windows never reports Internet access (a blocked connectivity probe)
/// is never declared missing, so TDLib keeps trying there as before.
#[derive(Debug, Default)]
pub(crate) struct NetworkWatch {
    last: Option<gramvault_platform::network::Internet>,
    checked: Option<Instant>,
}

/// How often the system connectivity is read.
const NETWORK_CHECK: Duration = Duration::from_secs(1);

impl NetworkWatch {
    /// `Some(available)` when TDLib must be told; `reading` is the system's
    /// answer, `None` when it cannot tell.
    pub(crate) fn change(
        &mut self,
        now: Instant,
        reading: Option<gramvault_platform::network::Internet>,
    ) -> Option<bool> {
        use gramvault_platform::network::Internet;
        if self
            .checked
            .is_some_and(|at| now.saturating_duration_since(at) < NETWORK_CHECK)
        {
            return None;
        }
        self.checked = Some(now);
        let reading = reading?;
        let previous = self.last.replace(reading);
        match (previous, reading) {
            (Some(Internet::Available), Internet::Missing) => Some(false),
            (Some(Internet::Missing), Internet::Available) => Some(true),
            _ => None,
        }
    }
}
