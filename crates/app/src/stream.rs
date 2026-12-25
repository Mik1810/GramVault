//! Reads a document of the channel by ranges while TDLib downloads it, for a
//! player (#117).
//!
//! TDLib keeps one download range per file and fills it from its start on.
//! [`StreamFile`] is the only one to aim it: among the reads waiting, the
//! newest decides, because a player that seeks has lost interest in what it
//! asked before; the others go on waiting and get their turn afterwards.
//! Only bytes TDLib confirms are returned, every wait has an end, and a
//! revoked reader answers nothing more. The SHA-256 of the archive can only
//! be checked once the whole file has arrived: a player has shown part of it
//! by then, and stops if it does not match.

use crate::live_session::LiveSession;
use crate::transfers::{FileLease, close_reader_copy};
use gramvault_domain::Hash256;
use gramvault_telegram::{
    client::Requests,
    documents,
    requests::{Error, Request},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The longest answer to one read.
pub const MAX_READ: u64 = 1024 * 1024;

/// A read this close after the bytes already there waits for them: aiming
/// again costs a few seconds.
const NEAR: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StreamError {
    #[error("the range is outside the file")]
    Range,
    #[error("the bytes did not arrive in time")]
    Timeout,
    #[error("the file is not open for reading any more")]
    Revoked,
    #[error("Telegram gave other bytes than those asked")]
    Mismatch,
    #[error("Telegram cannot give this file now")]
    Unavailable,
    #[error("this kind of file cannot be read by ranges yet")]
    Unsupported,
    #[error("the file is open in another player")]
    AlreadyOpen,
}

impl StreamError {
    /// For the window, which has a text for each.
    pub fn code(self) -> &'static str {
        match self {
            Self::Range => "range",
            Self::Timeout => "timeout",
            Self::Revoked => "revoked",
            Self::Mismatch => "mismatch",
            Self::Unavailable => "unavailable",
            Self::Unsupported => "unsupported",
            Self::AlreadyOpen => "already_open",
        }
    }
}

/// Where the requests go: TDLib, or a simulation in the tests.
pub trait Source: Send + Sync {
    fn ask(&self, request: Value) -> impl Future<Output = Result<Value, Error>> + Send;
}

/// One answer of TDLib about a local file: it takes milliseconds.
const ANSWER_LIMIT: Duration = Duration::from_secs(10);

impl Source for Requests {
    async fn ask(&self, request: Value) -> Result<Value, Error> {
        self.request(Request::new(request)?, ANSWER_LIMIT)
            .await
            .map(|response| response.payload().clone())
    }
}

#[derive(Debug, Clone, Copy)]
struct Timing {
    /// Between two looks at what has arrived.
    look: Duration,
    /// Without new bytes for this long, TDLib is asked whether it is still
    /// downloading.
    idle: Duration,
    /// The end of any read, also of one overtaken by newer ones.
    limit: Duration,
    /// Without other reads coming or going for this long, one overtaken may
    /// aim the download. A player reads on every second or so: an old read it
    /// has forgotten must not pull the download back in between.
    quiet: Duration,
}

/// Times in a row TDLib may be found to have given a download up.
const GIVEN_UP: u32 = 5;

const TIMING: Timing = Timing {
    look: Duration::from_millis(50),
    idle: Duration::from_secs(2),
    limit: Duration::from_secs(60),
    quiet: Duration::from_secs(2),
};

struct Waiting {
    next: u64,
    reads: BTreeSet<u64>,
    /// When a read last came or went.
    changed: Instant,
}

/// A document being read by ranges. Shared by the reads of one player.
pub struct StreamFile<S> {
    source: S,
    file: i32,
    size: u64,
    timing: Timing,
    waiting: Mutex<Waiting>,
    /// Where TDLib was last aimed; None when unknown. Held while aiming, so
    /// that what TDLib does is what is written here.
    aimed: tokio::sync::Mutex<Option<u64>>,
    /// Why nothing is answered any more.
    ended: watch::Sender<Option<StreamError>>,
}

/// The place of a read among those waiting, left when it ends or is dropped.
struct Turn<'a> {
    waiting: &'a Mutex<Waiting>,
    number: u64,
    quiet: Duration,
}

impl Turn<'_> {
    /// Whether this read decides where the download goes: the last asked, or
    /// the newest still waiting once things are quiet.
    fn decides(&self) -> bool {
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.reads.last() == Some(&self.number)
            && (self.number + 1 == waiting.next || waiting.changed.elapsed() >= self.quiet)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.reads.remove(&self.number);
        waiting.changed = Instant::now();
    }
}

impl<S: Source> StreamFile<S> {
    pub fn new(source: S, file: i32, size: u64) -> Self {
        Self {
            source,
            file,
            size,
            timing: TIMING,
            waiting: Mutex::new(Waiting {
                next: 0,
                reads: BTreeSet::new(),
                changed: Instant::now(),
            }),
            aimed: tokio::sync::Mutex::new(None),
            ended: watch::Sender::new(None),
        }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Ends the reads under way and refuses new ones.
    pub fn revoke(&self) {
        self.end(StreamError::Revoked);
    }

    /// Why it answers nothing any more, if so.
    pub(crate) fn ended(&self) -> Option<StreamError> {
        *self.ended.borrow()
    }

    /// The first reason stays.
    fn end(&self, reason: StreamError) {
        self.ended.send_if_modified(|ended| {
            let first = ended.is_none();
            ended.get_or_insert(reason);
            first
        });
    }

    /// Waits for the whole file, without asking for any of it, and compares
    /// it with the archive's SHA-256: other bytes end the reads.
    async fn verify(&self, expected: Hash256) -> Result<(), StreamError> {
        while self.prefix(0).await? != Some(self.size) {
            tokio::time::sleep(self.timing.idle).await;
        }
        let mut hash = Sha256::new();
        let mut at = 0;
        while at < self.size {
            let length = MAX_READ.min(self.size - at);
            hash.update(self.part(at, length).await?);
            at += length;
            // The player's own reads come first.
            tokio::time::sleep(self.timing.look).await;
        }
        if hash.finalize()[..] != expected.as_bytes()[..] {
            self.end(StreamError::Mismatch);
            return Err(StreamError::Mismatch);
        }
        Ok(())
    }

    /// The bytes from `offset`: `length` of them, less at the end of the file
    /// or past [`MAX_READ`], never fewer than that for any other reason.
    pub async fn read(&self, offset: u64, length: u64) -> Result<Vec<u8>, StreamError> {
        if offset >= self.size || length == 0 {
            return Err(StreamError::Range);
        }
        let length = length.min(MAX_READ).min(self.size - offset);
        let mut ended = self.ended.subscribe();
        let bytes = tokio::select! {
            biased;
            _ = ended.wait_for(Option::is_some) => Err(StreamError::Revoked),
            bytes = tokio::time::timeout(self.timing.limit, self.fetch(offset, length)) =>
                bytes.unwrap_or(Err(StreamError::Timeout)),
        };
        // Also when it ended while the last answer was being decoded.
        match *self.ended.borrow() {
            Some(reason) => Err(reason),
            None => bytes,
        }
    }

    async fn fetch(&self, offset: u64, length: u64) -> Result<Vec<u8>, StreamError> {
        let turn = self.take_turn();
        let mut held = 0;
        let mut since = Instant::now();
        let mut given_up = 0;
        loop {
            if let Some(there) = self.prefix(offset).await? {
                if there >= length {
                    break;
                }
                if there > held {
                    held = there;
                    since = Instant::now();
                    given_up = 0;
                }
                if turn.decides() {
                    self.aim(&turn, offset + there).await?;
                    if since.elapsed() >= self.timing.idle {
                        if self.given_up().await? {
                            given_up += 1;
                        }
                        if given_up == GIVEN_UP {
                            return Err(StreamError::Unavailable);
                        }
                        since = Instant::now();
                    }
                } else {
                    // Its time starts when it decides.
                    since = Instant::now();
                }
            }
            tokio::time::sleep(self.timing.look).await;
        }
        drop(turn);
        self.part(offset, length).await
    }

    /// Bytes already there.
    async fn part(&self, offset: u64, length: u64) -> Result<Vec<u8>, StreamError> {
        loop {
            if let Some(answer) = self
                .ask(documents::read_part(self.file, offset, length))
                .await?
            {
                return documents::part_bytes(&answer)
                    .filter(|bytes| bytes.len() as u64 == length)
                    .ok_or(StreamError::Mismatch);
            }
            tokio::time::sleep(self.timing.look).await;
        }
    }

    fn take_turn(&self) -> Turn<'_> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let number = waiting.next;
        waiting.next += 1;
        waiting.reads.insert(number);
        waiting.changed = Instant::now();
        Turn {
            waiting: &self.waiting,
            number,
            quiet: self.timing.quiet,
        }
    }

    /// Makes TDLib download the byte at `point` soon.
    async fn aim(&self, turn: &Turn<'_>, point: u64) -> Result<(), StreamError> {
        let mut aimed = self.aimed.lock().await;
        // A newer read may have come while waiting for the other to finish.
        if !turn.decides() {
            return Ok(());
        }
        if let Some(start) = *aimed
            && start <= point
        {
            let Some(there) = self.prefix(start).await? else {
                return Ok(());
            };
            if point <= (start + there).saturating_add(NEAR) {
                return Ok(());
            }
        }
        // Unknown until TDLib has answered, also if this read is dropped.
        *aimed = None;
        if self
            .ask(documents::download_from(self.file, point))
            .await?
            .is_some()
        {
            *aimed = Some(point);
        }
        Ok(())
    }

    /// With nothing arriving, whether TDLib gave the download up (a failed
    /// connection, a message deleted): it is then aimed again at the next
    /// look.
    async fn given_up(&self) -> Result<bool, StreamError> {
        let mut aimed = self.aimed.lock().await;
        if let Some(state) = self.ask(documents::get_file(self.file)).await?
            && state["local"]["is_downloading_active"] != true
            && state["local"]["is_downloading_completed"] != true
        {
            *aimed = None;
            return Ok(true);
        }
        Ok(false)
    }

    async fn prefix(&self, offset: u64) -> Result<Option<u64>, StreamError> {
        let answer = self
            .ask(documents::downloaded_prefix(self.file, offset))
            .await?;
        match answer {
            None => Ok(None),
            Some(answer) => documents::prefix_size(&answer)
                .map(Some)
                .ok_or(StreamError::Mismatch),
        }
    }

    /// None when TDLib was too busy to answer: the caller looks again later.
    async fn ask(&self, request: Value) -> Result<Option<Value>, StreamError> {
        match self.source.ask(request).await {
            Ok(answer) => Ok(Some(answer)),
            Err(Error::Timeout | Error::Backpressure) => Ok(None),
            Err(Error::Closed) => Err(StreamError::Revoked),
            Err(_) => Err(StreamError::Unavailable),
        }
    }
}

/// A document of the archive open for a player. To be closed with
/// [`OpenStream::close`], since only the session can delete TDLib's copy;
/// dropping it still ends every read, for a session that is closing.
pub struct OpenStream {
    reader: Arc<StreamFile<Requests>>,
    lease: Option<FileLease>,
    check: JoinHandle<()>,
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        // Before the lease goes: nobody reads a file that is not leased.
        self.reader.revoke();
        self.check.abort();
    }
}

impl OpenStream {
    pub(crate) fn new(
        requests: Requests,
        file: i32,
        size: u64,
        sha256: Hash256,
        lease: FileLease,
    ) -> Self {
        let reader = Arc::new(StreamFile::new(requests, file, size));
        let checked = reader.clone();
        let check = tokio::spawn(async move {
            if let Err(error) = checked.verify(sha256).await {
                tracing::warn!(event = "stream_not_verified", error = %error);
            }
        });
        Self {
            reader,
            lease: Some(lease),
            check,
        }
    }

    /// For the reads of the player: they fail once this is closed.
    pub(crate) fn reader(&self) -> Arc<StreamFile<Requests>> {
        self.reader.clone()
    }

    /// Ends the reads, stops the download and deletes what was downloaded,
    /// unless another part of the app is waiting for the same file.
    pub async fn close(mut self, live: &mut LiveSession) {
        self.reader.revoke();
        let unwanted = self.lease.take().is_some_and(FileLease::release);
        close_reader_copy(live, self.reader.file, unwanted).await;
    }
}

mod serve;
pub use serve::{Answer, Player};

#[cfg(test)]
mod tests;
