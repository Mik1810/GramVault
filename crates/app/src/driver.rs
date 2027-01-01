//! Session driver for interactive frontends (#23): one ordered loop owns the
//! TDLib session and the open vault, takes typed commands from a bounded
//! queue and publishes a redacted state snapshot after every change.
//!
//! The loop keeps consuming TDLib updates while it waits for a command, so a
//! quiet UI never stalls the session. Secrets typed by the user (phone, code,
//! password) only reach [`AuthInput`]: they are never echoed in a snapshot,
//! an outcome or a log line.
use crate::live_session::{LiveError, LiveSession};
use crate::recovery::{
    ArchiveCheck, CheckScope, CheckStage, CheckStep, CheckpointJob, CheckpointStep,
};
use crate::stream::{OpenStream, Player};
use crate::transfer_progress::{Direction, TransferProgress};
use crate::user_error::UserError;
use crate::vault::{
    Allowed, Batch, CopyCheck, DownloadRunner, LiveVault, SavedImport, Source, checkpoint_json,
};
use gramvault_domain::{JobId, NodeId, Revision, VaultId, VersionId};
use gramvault_protocol::crypto::{ArchiveKey, ExposeSecret, SecretString};
use gramvault_telegram::auth::{AuthInput, AuthKind, Challenge};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

mod checking;
mod command;
mod commands;
mod inbox;
mod publishing;
mod reads;
mod schedule;
mod setup;
mod snapshot;
pub use checking::*;
pub use command::*;
pub use commands::*;
use inbox::Inbox;
use publishing::*;
use reads::*;
pub use schedule::*;
use setup::*;
pub use snapshot::*;

/// How often an idle driver republishes a changed snapshot.
const REFRESH: Duration = Duration::from_secs(1);

/// Receives the driver's output, in order.
pub trait DriverSink<I> {
    fn state(&mut self, snapshot: &Snapshot);
    /// The command `id` finished. `Ok` carries a report without secrets.
    fn finished(&mut self, id: I, label: &'static str, outcome: Result<Value, UserError>);
    /// The open catalog changed (after `finished`): views must reload.
    fn catalog_changed(&mut self) {}
    /// Work started by the driver itself (completing pending uploads).
    fn background(&mut self, _label: &'static str, _outcome: Result<Value, UserError>) {}
    /// File content requested from outside the window (the File Explorer
    /// folder, #52), served by the driver with the session. None without it.
    fn mirror(&self) -> Option<crate::mirror::Hydrations> {
        None
    }
    /// Where the file open for the window's player is offered (#117).
    fn player(&self) -> Option<Player> {
        None
    }
    /// Where the window takes the small pictures (#121).
    fn pictures(&self) -> Option<crate::previews::Pictures> {
        None
    }
    /// Where it takes those of the files in the Saved Messages, by message.
    fn saved_pictures(&self) -> Option<crate::previews::Pictures<i64>> {
        None
    }
    /// Where it takes the photos of the chats, by chat.
    fn chat_photos(&self) -> Option<crate::previews::Pictures<i64>> {
        None
    }
    /// Where the files of the changes left out are told to the window.
    fn left_out_files(&self) -> Option<crate::previews::LeftOutFiles> {
        None
    }
    /// STORAGE-03: a realignment is about to rebuild and replace the catalog
    /// of `vault` (Some), or is over (None). A window that keeps the catalog
    /// open lets it go meanwhile: Windows renames no open file.
    fn rebuilding(&mut self, _vault: Option<Uuid>) {}
}

/// TDLib's own files are temporary sources: while idle the driver keeps them
/// below this size (files used in the last hour are always kept).
pub const TDLIB_CACHE_TARGET: u64 = 256 * 1024 * 1024;
/// How often an idle driver applies that limit.
const TRIM_EVERY: Duration = Duration::from_secs(10 * 60);

/// Label of the report listing queued operations that failed.
pub const QUEUE_FAILED: &str = "queue_failed";

/// Pause of the queue after the session revoked the write authority.
const STOP_PAUSE: Duration = Duration::from_secs(2);

/// Label of the end of an import from the Saved Messages.
pub const SAVED_IMPORT: &str = "saved_import";

/// Label of the automatic completion of pending operations.
pub const BACKGROUND_DRAIN: &str = "background_drain";
/// How the session should end once the loop returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Close,
    Logout,
    /// The QR code is given up for a phone number: the session begins again.
    SignInAgain,
    /// TDLib closed by itself (e.g. the session was terminated elsewhere).
    Closed,
}

/// Refused reauthorizations in a row, some seconds apart and with the
/// connection there, after which the player is closed.
const REFUSALS_TO_STOP: u32 = 3;

/// Between two looks at what a player left when the app was stopped.
const TIDY_EVERY: Duration = Duration::from_secs(60);

/// The file open in the window's player (#117), and where it is offered.
struct Watching {
    player: Player,
    open: Option<OpenStream>,
}

impl Watching {
    async fn close(&mut self, live: &mut LiveSession) {
        self.player.withdraw();
        if let Some(open) = self.open.take() {
            open.close(live).await;
        }
    }
}

/// The open archive, what goes on in it beside the commands, a step at a
/// time, and what was last said of it.
struct Ongoing<I> {
    vault: Option<LiveVault>,
    checkpoints: Checkpoints<I>,
    checks: Checks,
    /// Chat and message of deletions heard of and not looked into yet.
    gone: Vec<(i64, i64)>,
    watching: Watching,
    reads: Reads<I>,
    /// The queue of downloads.
    downloads: DownloadRunner,
    /// What comes from the Saved Messages; None without an archive.
    saved: Option<SavedImport>,
    /// What of it the user lets be read.
    allowed: Allowed,
    /// Where the new ones go by themselves, if they do.
    auto_saved: Option<crate::vault::AutoSaved>,
    work: Work,
    /// The state last published.
    shown: Option<Snapshot>,
}

/// The next command, or None when the periodic work is due. The deadline
/// stays where it is while commands arrive (a shorter `tick` only brings it
/// closer), so a caller asking often cannot keep the queue from moving.
async fn next_command<T>(
    due: &mut Option<tokio::time::Instant>,
    tick: Duration,
    commands: &mut Inbox<'_, T>,
) -> Option<Option<T>> {
    let now = tokio::time::Instant::now();
    let deadline = due.map_or(now + tick, |at| at.min(now + tick));
    *due = Some(deadline);
    // Checked first: a command already waiting would win over the timeout.
    if now < deadline
        && let Ok(next) = tokio::time::timeout_at(deadline, commands.next()).await
    {
        return Some(next);
    }
    // The next deadline is counted from after the work.
    *due = None;
    None
}

/// Runs the session until a `Close`/`Logout` command, the end of the queue
/// or TDLib closing. The open vault is closed before returning, so the caller
/// only has to close or log out the session according to [`Exit`].
pub async fn run<I>(
    live: &mut LiveSession,
    data_root: &Path,
    commands: &mut mpsc::Receiver<(I, Command)>,
    sink: &mut dyn DriverSink<I>,
) -> Result<Exit, LiveError> {
    let mut ongoing = Ongoing {
        vault: None,
        checkpoints: Checkpoints::default(),
        checks: Checks::default(),
        gone: Vec::new(),
        watching: Watching {
            player: sink.player().unwrap_or_default(),
            open: None,
        },
        reads: Reads::default(),
        downloads: DownloadRunner::default(),
        saved: None,
        allowed: Allowed::default(),
        auto_saved: None,
        work: Work::default(),
        shown: None,
    };
    let exit = drive(live, data_root, commands, sink, &mut ongoing).await;
    let Ongoing {
        mut vault,
        mut checkpoints,
        mut checks,
        mut watching,
        mut reads,
        downloads,
        ..
    } = ongoing;
    reads.save().await;
    // Whoever waits for a file is let go before the archive closes.
    drop((downloads, reads));
    watching.close(live).await;
    checks.end(live, vault.as_ref()).await;
    // However the session ends, a checkpoint in progress is given up and
    // whoever asked for it is told.
    let ended = UserError::from(CommandError::VaultChanged);
    checkpoints.give_up(vault.as_ref(), sink, ended).await;
    if let Some(open) = vault.take()
        && let Err(error) = open.close(live).await
    {
        tracing::warn!(event = "vault_close_failed", error = %error);
    }
    exit
}

async fn drive<I>(
    live: &mut LiveSession,
    data_root: &Path,
    commands: &mut mpsc::Receiver<(I, Command)>,
    sink: &mut dyn DriverSink<I>,
    ongoing: &mut Ongoing<I>,
) -> Result<Exit, LiveError> {
    let mut commands = Inbox::new(commands);
    let mut background = Background::default();
    // First housekeeping shortly after start, then every TRIM_EVERY.
    let mut tidied = None::<Instant>;
    let mut trimmed = Instant::now()
        .checked_sub(TRIM_EVERY - Duration::from_secs(30))
        .unwrap_or_else(Instant::now);
    let mut step_wait = Duration::from_secs(1);
    let mut work_due = None;
    let mut asked = Instant::now();
    let mut watched = std::collections::BTreeSet::new();
    let mut failed_in_batch = 0_usize;
    let mirror = sink.mirror();
    let mut hydrating: Vec<crate::mirror::Hydration> = Vec::new();
    let mut reauthorized_at = None::<Instant>;
    let mut reauthorize_refused = None::<UserError>;
    let mut refusals = 0_u32;
    let mut network = NetworkWatch::default();
    // Channel checks: after an archive opens and after a reconnection.
    let mut channel_check = ChannelCheck::default();
    let mut sweep = CopySweep::default();
    // The archive's channel as opened in TDLib, so that its new messages
    // arrive as updates (STORAGE-02), and the read-only state last reported.
    let mut open_chat = None::<i64>;
    let mut known_read_only = Value::Null;
    // More files of the Saved Messages may be had at once.
    let mut saved_ready = false;
    loop {
        let Ongoing {
            vault,
            checkpoints,
            checks,
            gone,
            watching,
            reads,
            downloads,
            saved,
            allowed,
            auto_saved,
            work,
            shown,
        } = &mut *ongoing;
        let challenge = live.advance().await?;
        if let Some(available) =
            network.change(Instant::now(), gramvault_platform::network::internet())
            && let Err(error) = live.set_network(available).await
        {
            tracing::warn!(event = "set_network_failed", error = %error);
        }
        // A revoked authority (connection change, permissions) pauses the
        // queue briefly: the next step re-verifies before writing. It is not
        // a failure, so it never feeds the backoff; revocations are frequent
        // (every connection change) and would otherwise starve the queue.
        while let Some(effect) = live.take_effect() {
            match effect {
                crate::session::SessionEffect::StopJobs => {
                    step_wait = STOP_PAUSE;
                    work_due = None;
                }
                crate::session::SessionEffect::ChannelActivity => {
                    channel_check.activity(Instant::now())
                }
                crate::session::SessionEffect::SavedActivity => {
                    if let Some(import) = saved.as_mut() {
                        import.heard();
                    }
                }
                _ => {}
            }
        }
        channel_check.observe(live.session().connection());
        if let Some(open) = vault.as_ref() {
            gone.extend(live.take_deleted());
            // A few at a time, and only while the channel can answer: losing
            // access to it is not a deletion.
            for _ in 0..5 {
                if live.session().connection() != crate::session::Connection::Ready
                    || live.session().destination().is_err()
                {
                    break;
                }
                let Some(message) = gone.last().copied() else {
                    break;
                };
                match open.note_deleted(live, message).await {
                    Ok(marked) => {
                        gone.pop();
                        if marked {
                            tracing::info!(event = "copy_deleted_elsewhere");
                            sink.catalog_changed();
                        }
                    }
                    // Asked again at the next turn, behind the others.
                    Err(error) => {
                        tracing::warn!(event = "deletion_not_noted", error = %error);
                        gone.rotate_right(1);
                        break;
                    }
                }
            }
        }
        let queue_ready = work.downloads.unwrap_or(0) > 0
            && live.session().connection() == crate::session::Connection::Ready;
        let task = reads.label().or(queue_ready.then_some("download_file"));
        let mut snapshot = Snapshot::of(live, challenge, vault.as_ref(), None, *work, task);
        snapshot.checkpointing = checkpoints.asked_for();
        snapshot.check = checks.state(live);
        snapshot.saved = saved.as_ref().and_then(SavedImport::progress);
        snapshot.reading = reads.imports();
        snapshot.saved_new = saved.as_ref().and_then(SavedImport::unnamed);
        if shown.as_ref() != Some(&snapshot) {
            sink.state(&snapshot);
            *shown = Some(snapshot);
        }
        if matches!(
            challenge.kind,
            AuthKind::Closed | AuthKind::Closing | AuthKind::LoggingOut
        ) {
            return Ok(Exit::Closed);
        }
        // A short wait lets the snapshot follow changes that arrive without a
        // command (connection, authority revoked, session closed elsewhere).
        // With work queued the next step comes as soon as it is worth it.
        // File Explorer requests (#52) are picked up within REFRESH, then
        // followed as often as downloads.
        let tick = if reads.ready() || saved_ready {
            Duration::from_millis(1)
        } else if reads.busy() || !hydrating.is_empty() || queue_ready {
            READ_POLL
        } else if saved.as_ref().is_some_and(SavedImport::working) {
            if work.total().unwrap_or(0) > 0 {
                step_wait.min(READ_POLL)
            } else {
                READ_POLL
            }
        } else if let Some(pace) = checks.pace() {
            pace
        } else if work.total().unwrap_or(0) > 0 {
            step_wait.min(REFRESH)
        } else {
            REFRESH
        };
        let next = next_command(&mut work_due, tick, &mut commands);
        let next = match live.wait_for_input(next).await {
            // Ended from another device: the state is shown, then it is over.
            Err(_) if live.closed() => continue,
            next => next?,
        };
        let Some(next) = next else {
            // First the check at the opening of the archive: uncertain sends
            // and what other PCs did come before a download of hours.
            if vault.as_ref().is_some_and(|open| {
                channel_check.due(open.vault(), Instant::now()) != Some(CheckKind::Startup)
            }) {
                reads.release();
            }
            // Queued downloads, or a look at the channel that is due.
            let check_due = |open: &LiveVault| {
                let due = channel_check.due(open.vault(), Instant::now());
                due.is_some_and(|kind| !kind.waits_for(live.transfer_progress()))
            };
            let others = queue_ready
                || live.session().connection() == crate::session::Connection::Ready
                    && vault.as_ref().is_some_and(check_due);
            reads.share(others && live.session().destination().is_ok());
            let importing = reads.importing();
            reads.advance(live, vault.as_ref(), sink).await;
            if importing {
                *work = Work::of(vault.as_ref()).await;
            }
            if queue_ready
                && !reads.busy()
                && live.session().destination().is_ok()
                && let Some(open) = vault.as_ref()
            {
                match open.step_download(live, downloads).await {
                    Ok(true) => work.downloads = open.pending_downloads().await.ok(),
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(event = "download_queue_step_failed", error = %error)
                    }
                }
            }
            saved_ready = false;
            if let (Some(open), Some(import)) = (vault.as_ref(), saved.as_mut())
                && import.active()
                && import.told(*allowed)
                && channel_check.due(open.vault(), Instant::now()) != Some(CheckKind::Startup)
            {
                // Left by an archive that was closed when it was turned off.
                let mut refused = Ok(());
                for source in [Source::SavedMessages, Source::Chats] {
                    let off = allowed.of(source) == Some(false);
                    if refused.is_ok() && import.refused(source, off) {
                        refused = open.refuse_saved(live, import, source).await;
                        *work = Work::of(Some(open)).await;
                        sink.catalog_changed();
                    }
                }
                let step = match refused {
                    Ok(()) => open.step_saved(live, import).await,
                    Err(error) => Err(error),
                };
                match step {
                    Ok(step) => {
                        saved_ready = step.changed && import.working();
                        if step.changed {
                            *work = Work::of(Some(open)).await;
                            sink.catalog_changed();
                        }
                        if let Some(report) = step.ended {
                            sink.background(SAVED_IMPORT, Ok(report));
                        }
                    }
                    Err(error) => {
                        import.rest();
                        tracing::warn!(event = "saved_import_step_failed", error = %error);
                    }
                }
            }
            if let (Some(open), Some(import), true) =
                (vault.as_ref(), saved.as_mut(), allowed.saved.is_some())
                && channel_check.due(open.vault(), Instant::now()) != Some(CheckKind::Startup)
            {
                match open.watch_saved(live, import, *auto_saved).await {
                    Ok(more) => saved_ready |= more,
                    Err(error) => {
                        tracing::warn!(event = "saved_watch_failed", error = %error)
                    }
                }
            }
            if let Some(mirror) = &mirror {
                hydrating.extend(mirror.take().into_iter().map(crate::mirror::Hydration::new));
                let mut still = Vec::with_capacity(hydrating.len());
                for mut hydration in std::mem::take(&mut hydrating) {
                    if !hydration.advance(live, data_root).await {
                        still.push(hydration);
                    }
                }
                hydrating = still;
            }
            // An archive check, a short step at a time. Its downloads leave
            // the line to the user's own transfers.
            if let Some(open) = vault.as_ref() {
                let others = reads.busy()
                    || !hydrating.is_empty()
                    || watching.open.is_some()
                    || work.downloads.unwrap_or(0) > 0
                    || live.transfer_progress().is_some();
                checks.step(live, open, others, sink).await;
            }
            let now = Instant::now();
            // Housekeeping waits for a pause in the commands, as the queue and
            // the channel checks do not.
            let quiet = now.saturating_duration_since(asked) >= REFRESH;
            let wanted = vault.as_ref().map(|open| open.chat_id());
            if wanted != open_chat
                && live.session().connection() == crate::session::Connection::Ready
            {
                if let Some(chat) = open_chat
                    && let Err(error) = live.set_chat_open(chat, false).await
                {
                    tracing::warn!(event = "close_chat_failed", error = %error);
                }
                if let Some(chat) = wanted
                    && let Err(error) = live.set_chat_open(chat, true).await
                {
                    tracing::warn!(event = "open_chat_failed", error = %error);
                }
                // Not retried on failure: the light rechecks still read the channel.
                open_chat = wanted;
                continue;
            }
            // Whoever asked for a checkpoint does not wait for ever.
            let able = live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok();
            if checkpoints.kept_waiting(able) {
                let refused = reauthorize_refused
                    .clone()
                    .unwrap_or_else(|| UserError::from(CommandError::Offline));
                checkpoints.give_up(vault.as_ref(), sink, refused).await;
            }
            // The connection is back but the write authority is not: get it
            // back now (one bootstrap check), at most every few seconds.
            if let Some(open) = vault.as_ref()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_err()
                && reauthorized_at.is_none_or(|at: Instant| {
                    now.saturating_duration_since(at) >= REAUTHORIZE_EVERY
                })
            {
                reauthorized_at = Some(now);
                reauthorize_refused = None;
                let outcome = open.reauthorize(live).await;
                // Lost again meanwhile: not a refusal.
                if matches!(outcome, Err(crate::vault::VaultError::NoConnection)) {
                    continue;
                }
                if let Err(error) = outcome {
                    tracing::warn!(event = "reauthorize_failed", error = %error);
                    reauthorize_refused = Some(UserError::from(error));
                    refusals += 1;
                    // The archive is not ours to read any more, or not the
                    // same: no film from it goes on.
                    if refusals == REFUSALS_TO_STOP {
                        watching.close(live).await;
                    }
                } else {
                    refusals = 0;
                }
                continue;
            }
            // Whoever asked for it does not wait for the network to return.
            if checkpoints.asked_for() && offline(live.session().connection()) {
                let refused = UserError::from(CommandError::Offline);
                checkpoints.give_up(vault.as_ref(), sink, refused).await;
            }
            // One send or one look, then on with everything else.
            if let Some(open) = vault.as_ref()
                && checkpoints.due(now)
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                let queued = work.total().unwrap_or(0) > 0;
                checkpoints.step(live, open, queued, sink).await;
            }
            // Once per opened archive, and again after the connection was
            // lost and came back, when the connection is ready and no
            // download is running: resolve uncertain sends, apply confirmed
            // events, check a few remote copies, and report what was found.
            // Never put off by commands: after a reconnection the channel is
            // read again before the queue writes more.
            if let Some(open) = vault.as_ref()
                && let Some(kind) = channel_check.due(open.vault(), now)
                && !kind.waits_for(live.transfer_progress())
                && !reads.busy()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                match open
                    // Never holds the session to read a large file back.
                    .reconcile(live, STARTUP_COPY_CHECKS, kind.label(), false)
                    .await
                {
                    // Our own sends in flight can make the history look
                    // incomplete for a moment: try again at a later tick.
                    Err(crate::vault::VaultError::Bootstrap(
                        crate::live_session::BootstrapError::IncompleteHistory
                        | crate::live_session::BootstrapError::HistoryChanged,
                    )) => {}
                    outcome => {
                        channel_check.done(open.vault(), Instant::now());
                        // The copies are read right after, a few at a time.
                        if kind.sweeps_copies() {
                            sweep = CopySweep::default();
                        }
                        let changed = outcome
                            .as_ref()
                            .is_ok_and(|report| report["replay_applied"].as_u64() > Some(0));
                        *work = Work::of(Some(open)).await;
                        // After a reconnection only findings are shown; a
                        // failure there is logged, the next loss retries.
                        let show = match (&outcome, kind) {
                            (_, CheckKind::Startup) => true,
                            (Ok(report), CheckKind::Reconnect) => check_found_something(report),
                            (Ok(report), CheckKind::Activity | CheckKind::Idle) => {
                                recheck_worth_showing(report, &known_read_only)
                            }
                            (Err(error), _) => {
                                tracing::warn!(event = "channel_recheck_failed", kind = kind.label(), error = %error);
                                false
                            }
                        };
                        if let Ok(report) = &outcome {
                            known_read_only = report["read_only"].clone();
                        }
                        tracing::info!(
                            event = "channel_checked",
                            kind = kind.label(),
                            shown = show
                        );
                        if show {
                            sink.background(kind.label(), outcome.map_err(UserError::from));
                        }
                        if changed {
                            sink.catalog_changed();
                        }
                    }
                }
                continue;
            }
            if let Some(open) = vault.as_ref()
                && background.due(work.total(), live.session().connection(), now)
                // Going through a queue that grows would hold the commands.
                && !reads.importing()
                // Getting the authority back while still connecting would
                // hold the session until the connection is there.
                && (live.session().destination().is_ok()
                    || live.session().connection() == crate::session::Connection::Ready)
            {
                // One bounded step, then back to the commands: the window
                // stays usable while a large upload runs in TDLib.
                let before = work.total().unwrap_or(0);
                watched.extend(open.queued_ids().await);
                // The step may wait for Telegram to confirm what it sent: not
                // while the user waits for something.
                let hurry = live.hurry();
                let wanted = |(_, command): &(I, Command)| !command.can_wait();
                let step = commands.during(open.step(live), wanted, || {
                    hurry.send_replace(true);
                });
                let step = step.await;
                hurry.send_replace(false);
                match step {
                    // Lost at that moment: not a failure, the queue goes on
                    // when the connection is back.
                    Err(crate::vault::VaultError::NoConnection) => step_wait = STOP_PAUSE,
                    Ok(report) => {
                        background.record(Instant::now(), true);
                        step_wait = report.wait;
                        *work = Work::of(Some(open)).await;
                        if report.completed > 0 {
                            sink.catalog_changed();
                        }
                        // Report each failed operation once, with its name.
                        let ids: Vec<_> = watched.iter().copied().collect();
                        let (settled, failed) = open.settled(&ids).await;
                        for id in settled {
                            watched.remove(&id);
                        }
                        if !failed.is_empty() {
                            failed_in_batch += failed.len();
                            sink.background(QUEUE_FAILED, Ok(json!({ "failed": failed })));
                        }
                        if before > 0 && work.total() == Some(0) {
                            // One file after the other: told once, at the end.
                            let more = saved.as_ref().is_some_and(SavedImport::active);
                            if !more {
                                sink.background(
                                    BACKGROUND_DRAIN,
                                    Ok(json!({
                                        "all_confirmed": failed_in_batch == 0,
                                        "failed": failed_in_batch,
                                    })),
                                );
                            }
                            failed_in_batch = 0;
                        }
                    }
                    // Our own sends still in flight can make the history look
                    // incomplete for a moment: retry soon, without backoff.
                    Err(crate::vault::VaultError::Bootstrap(
                        crate::live_session::BootstrapError::IncompleteHistory
                        | crate::live_session::BootstrapError::HistoryChanged,
                    )) => step_wait = Duration::from_secs(2),
                    Err(error) => {
                        background.record(Instant::now(), false);
                        sink.background(BACKGROUND_DRAIN, Err(UserError::from(error)));
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && checkpoints.idle()
                && let Some(every) = checkpoints.auto.due_to_look(now)
                && work.total() == Some(0)
                && !reads.busy()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // With nothing queued: a checkpoint once `every` changes have
                // been confirmed since the newest complete one, or more for a
                // large archive (#65).
                checkpoints.auto.looked(now);
                match open.changes_since_checkpoint().await {
                    Ok((since, balanced))
                        if checkpoints.auto.wanted(since, every.max(balanced)) =>
                    {
                        match open.begin_checkpoint(live).await {
                            Ok(job) => {
                                tracing::info!(
                                    event = "auto_checkpoint_started",
                                    since,
                                    every,
                                    balanced
                                );
                                checkpoints.begin(job, Vec::new());
                            }
                            Err(error) => {
                                checkpoints.auto.failed(Instant::now());
                                tracing::warn!(event = "auto_checkpoint_failed", error = %error);
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(event = "auto_checkpoint_look_failed", error = %error)
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && checkpoints.idle()
                && checkpoints.auto.prune_wanted(now)
                && work.total() == Some(0)
                && !reads.busy()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // #65: after a new checkpoint, with the cleanup on in Settings,
                // superseded checkpoints leave the channel at a quiet moment.
                match open.prune_checkpoints(live).await {
                    Ok(report) => {
                        checkpoints.auto.pruned(true, Instant::now());
                        let pruned = report["pruned"].as_array().is_some_and(|p| !p.is_empty());
                        tracing::info!(event = "checkpoints_pruned", report = %report);
                        if pruned {
                            sink.background(CHECKPOINTS_PRUNED, Ok(report));
                        }
                    }
                    Err(error) => {
                        checkpoints.auto.pruned(false, Instant::now());
                        tracing::warn!(event = "checkpoint_prune_failed", error = %error);
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && channel_check.due(open.vault(), now).is_none()
                && sweep.due(now)
                && work.total() == Some(0)
                && !reads.busy()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // A few remote copies of unknown availability, then back to
                // the commands; the explorer shows their new state.
                match open.check_unknown_copies(live, SWEEP_BATCH).await {
                    Ok((checked, unknown)) => {
                        sweep.record(Instant::now(), Some(unknown));
                        if checked > 0 {
                            tracing::info!(event = "copies_swept", checked, unknown);
                            sink.catalog_changed();
                        }
                    }
                    Err(error) => {
                        sweep.record(Instant::now(), None);
                        tracing::warn!(event = "copy_sweep_failed", error = %error);
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && checks.idle()
                && checkpoints.idle()
                && checks.auto.due_to_look(now)
                && channel_check.due(open.vault(), now).is_none()
                && work.total() == Some(0)
                && work.downloads == Some(0)
                && !reads.busy()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                checks.auto.looked(now);
                let begun = match open.last_presence_check().await {
                    Ok(last) if checks.auto.wanted(last, unix_now()) => {
                        open.begin_archive_check(CheckScope::Quick).map(Some)
                    }
                    Ok(_) => Ok(None),
                    Err(error) => Err(error),
                };
                match begun {
                    Ok(Some(job)) => checks.begin(job, true),
                    Ok(None) => {}
                    Err(error) => {
                        checks.auto.failed(now);
                        tracing::warn!(event = "auto_check_failed", error = %error);
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && watching.open.is_none()
                && tidied.is_none_or(|at| now.saturating_duration_since(at) >= TIDY_EVERY)
                // The total leaves the downloads out.
                && work.downloads == Some(0)
                && work.total() == Some(0)
                && !reads.busy()
                && hydrating.is_empty()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // What a film open at a crash or a power cut left on the disk.
                let cleared = open.clear_watched(live).await;
                tidied = Some(Instant::now());
                if cleared > 0 {
                    tracing::info!(event = "watched_copies_cleared", cleared);
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && checkpoints.idle()
                && now.saturating_duration_since(trimmed) >= TRIM_EVERY
                // It verifies the channel, and would wait for the connection.
                && live.session().connection() == crate::session::Connection::Ready
                && live.transfer_progress().is_none()
            {
                // Quiet housekeeping: the result is not shown to the user.
                trimmed = now;
                open.clean_staging().await;
                open.settle_uploads(live).await;
                if live.session().connection() == crate::session::Connection::Ready
                    && let Err(error) = open.trim_tdlib_cache(live, TDLIB_CACHE_TARGET).await
                {
                    tracing::warn!(event = "tdlib_cache_trim_failed", error = %error);
                }
            }
            continue;
        };
        let Some(next) = next else {
            return Ok(Exit::Close);
        };
        asked = Instant::now();
        let turn = Turn {
            challenge,
            task,
            hydrating: !hydrating.is_empty(),
        };
        if let Some(exit) = serve(live, data_root, ongoing, sink, turn, next).await {
            return Ok(exit);
        }
    }
}

/// Least time between two automatic attempts to get the write authority back.
const REAUTHORIZE_EVERY: Duration = Duration::from_secs(5);

/// How often a download or export running in the background is looked at.
const READ_POLL: Duration = Duration::from_millis(500);

/// Observation sink for interactive frontends. The driver takes session and
/// channel state from the ordered update queue; nothing about an update
/// (payload, title, account) is written to disk here.
pub struct QuietSink;

impl gramvault_telegram::updates::ObservationSink for QuietSink {
    fn commit(
        &mut self,
        _observation: &gramvault_telegram::updates::Observation,
    ) -> Result<(), gramvault_telegram::requests::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
