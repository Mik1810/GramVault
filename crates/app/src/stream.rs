//! Reads a file of the archive by ranges while TDLib downloads it, for a
//! player (#117). The file may be in several documents (#87), each of them
//! sealed or not (#90): a read opens the chunks it needs, in memory.
//!
//! TDLib keeps one download range per document and fills it from its start
//! on. [`StreamFile`] is the only one to aim it, in one document at a time: among the reads waiting, the
//! newest decides, because a player that seeks has lost interest in what it
//! asked before; the others go on waiting and get their turn afterwards.
//! Only bytes TDLib confirms are returned, every wait has an end, and a
//! revoked reader answers nothing more. The SHA-256 of the archive can only
//! be checked once a whole document has arrived: a player has shown part of it
//! by then, and stops if it does not match.

use crate::live_session::LiveSession;
use crate::transfers::{FileLease, close_reader_copy};
use crate::vault::watched::{Watched, WatchedDocument};
use gramvault_domain::Hash256;
use gramvault_protocol::crypto::{ArchiveKey, SealedLayout};
use gramvault_telegram::{
    client::Requests,
    documents,
    requests::{Error, Request},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

/// This close to the end of a document, with nothing left to fetch before it,
/// the next one is begun: a player goes on without a pause.
const AHEAD: u64 = 32 * 1024 * 1024;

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

/// One of the documents that hold a file, in order.
pub struct Piece {
    /// TDLib's id of the document.
    file: i32,
    /// Bytes of the document.
    stored: u64,
    /// Where its content begins in the file, and how long it is.
    from: u64,
    size: u64,
    seal: Option<Seal>,
    /// Its content has been asked for.
    begun: AtomicBool,
    /// Something of it was downloaded here: closing has to look after it.
    touched: AtomicBool,
}

struct Seal {
    key: Arc<ArchiveKey>,
    layout: SealedLayout,
    header: Mutex<Option<Arc<[u8]>>>,
}

impl Piece {
    pub fn plain(file: i32, size: u64) -> Self {
        Self {
            file,
            stored: size,
            from: 0,
            size,
            seal: None,
            begun: AtomicBool::new(false),
            touched: AtomicBool::new(false),
        }
    }

    /// A sealed document, with the key that opens it.
    pub fn sealed(file: i32, layout: SealedLayout, key: Arc<ArchiveKey>) -> Self {
        Self {
            stored: layout.stored(),
            seal: Some(Seal {
                key,
                layout,
                header: Mutex::new(None),
            }),
            ..Self::plain(file, layout.plain())
        }
    }

    /// Something of it may have been downloaded: closing looks at it.
    pub(crate) fn touch(&self) {
        self.touched.store(true, Ordering::Relaxed);
    }

    fn begin(&self) {
        self.begun.store(true, Ordering::Relaxed);
        self.touched.store(true, Ordering::Relaxed);
    }
}

/// The download the reads share.
#[derive(Default)]
struct Aimed {
    /// The document last aimed at.
    piece: Option<usize>,
    /// Where in it; None when unknown.
    start: Option<u64>,
}

/// A file being read by ranges. Shared by the reads of one player.
pub struct StreamFile<S> {
    source: S,
    pieces: Vec<Piece>,
    size: u64,
    timing: Timing,
    waiting: Mutex<Waiting>,
    /// The document of the last read; past the last one before any read.
    reading: AtomicUsize,
    /// Held while aiming, so that what TDLib does is what is written here.
    aimed: tokio::sync::Mutex<Aimed>,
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
    /// The file made of `pieces`, in their order.
    pub fn new(source: S, mut pieces: Vec<Piece>) -> Self {
        let mut size = 0;
        for piece in &mut pieces {
            piece.from = size;
            size += piece.size;
        }
        Self {
            source,
            pieces,
            size,
            timing: TIMING,
            waiting: Mutex::new(Waiting {
                next: 0,
                reads: BTreeSet::new(),
                changed: Instant::now(),
            }),
            reading: AtomicUsize::new(usize::MAX),
            aimed: tokio::sync::Mutex::default(),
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

    /// Compares document `index`, if all of it has arrived, with the archive's
    /// SHA-256 of what is stored: other bytes end the reads.
    async fn check(&self, index: usize, expected: Hash256) -> Result<bool, StreamError> {
        let piece = &self.pieces[index];
        if self.prefix(piece, 0).await? != Some(piece.stored) {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        let mut at = 0;
        while at < piece.stored {
            let length = MAX_READ.min(piece.stored - at);
            hash.update(self.part(piece, at, length).await?);
            at += length;
            // The player's own reads come first.
            tokio::time::sleep(self.timing.look).await;
        }
        if hash.finalize()[..] != expected.as_bytes()[..] {
            self.end(StreamError::Mismatch);
            return Err(StreamError::Mismatch);
        }
        Ok(true)
    }

    /// What goes on besides the reads, until they end: `expected` holds the
    /// SHA-256 of each document, `wanted` says whether somebody else is
    /// waiting for one. An error of Telegram is tried again later.
    async fn accompany(&self, expected: &[Hash256], wanted: impl Fn(usize) -> bool) {
        let mut ended = self.ended.subscribe();
        tokio::select! {
            _ = ended.wait_for(Option::is_some) => {}
            // Apart, since checking a large document takes minutes.
            _ = async { tokio::join!(self.check_all(expected), self.serve_others(wanted)) } => {}
        }
    }

    async fn check_all(&self, expected: &[Hash256]) {
        let mut unchecked: Vec<usize> = (0..self.pieces.len()).collect();
        while !unchecked.is_empty() {
            for index in std::mem::take(&mut unchecked) {
                let begun = self.pieces[index].begun.load(Ordering::Relaxed);
                if !begun || !self.tried(self.check(index, expected[index]).await) {
                    unchecked.push(index);
                }
            }
            tokio::time::sleep(self.timing.idle).await;
        }
    }

    /// Whether it was done; an error only means not yet.
    fn tried(&self, outcome: Result<bool, StreamError>) -> bool {
        outcome.unwrap_or_else(|error| {
            tracing::debug!(event = "stream_background_retry", error = %error);
            false
        })
    }

    async fn serve_others(&self, wanted: impl Fn(usize) -> bool) {
        // The first seek into another sealed document would wait twice, for
        // its header and for its place.
        let mut headers: Vec<usize> = (1..self.pieces.len())
            .rev()
            .filter(|index| self.pieces[*index].seal.is_some())
            .collect();
        let mut last = 0;
        loop {
            if let Some(index) = headers.pop() {
                self.tried(self.fetch_header(index, &wanted).await);
                tokio::time::sleep(self.timing.look).await;
                continue;
            }
            // Each in turn: one that cannot come does not stop the others.
            let count = self.pieces.len();
            for index in (1..=count).map(|n| (last + n) % count) {
                if wanted(index) && self.tried(self.fill(index, &wanted).await) {
                    last = index;
                    break;
                }
            }
            tokio::time::sleep(self.timing.idle).await;
        }
    }

    /// Asks for the header of a sealed document nobody has touched: the only
    /// download beside the one aimed, and a moment long.
    async fn fetch_header(
        &self,
        index: usize,
        wanted: impl Fn(usize) -> bool,
    ) -> Result<bool, StreamError> {
        // Held, so that no read aims at this document in between.
        let _aimed = self.aimed.lock().await;
        let piece = &self.pieces[index];
        if let Some(seal) = &piece.seal
            && !piece.touched.load(Ordering::Relaxed)
            && !wanted(index)
        {
            piece.touched.store(true, Ordering::Relaxed);
            let head = documents::download_head(piece.file, seal.layout.header());
            self.ask(head).await?;
        }
        Ok(true)
    }

    /// Goes on with a document somebody else is waiting for, when the player
    /// has nothing left to fetch: it holds the lease, so nobody else can.
    /// Whether there was something to do, or it is not the time.
    async fn fill(
        &self,
        index: usize,
        wanted: impl Fn(usize) -> bool,
    ) -> Result<bool, StreamError> {
        let current = self.aimed.lock().await.piece;
        if let Some(current) = current {
            match self
                .ask(documents::get_file(self.pieces[current].file))
                .await?
            {
                Some(state) if state["local"]["is_downloading_active"] != true => {}
                _ => return Ok(true),
            }
        }
        let piece = &self.pieces[index];
        match self.prefix(piece, 0).await? {
            Some(there) if there < piece.stored => {
                // Asked again: it may have been given up meanwhile.
                self.aim(|| self.quiet() && wanted(index), index, there, true)
                    .await?;
                Ok(true)
            }
            Some(_) => {
                piece.begun.store(true, Ordering::Relaxed);
                Ok(false)
            }
            None => Ok(true),
        }
    }

    /// Stops the download of document `index`, which somebody else wanted
    /// and has given up, unless the player needs it: it reads there, or is
    /// about to. What has come is deleted at the close. `asked` is the id the
    /// other used: one document can have several. Whether it stopped.
    async fn give_up(&self, index: usize, asked: i32) -> Result<bool, StreamError> {
        let mut aimed = self.aimed.lock().await;
        let piece = &self.pieces[index];
        piece.touch();
        if aimed.piece == Some(index) {
            let reading = self.reading.load(Ordering::Relaxed);
            if index == reading || index == reading.saturating_add(1) {
                return Ok(false);
            }
            // Still the one aimed at, until TDLib says it stopped.
            aimed.start = None;
        }
        let other = (asked != piece.file).then_some(asked);
        for file in [Some(piece.file), other].into_iter().flatten() {
            while self.ask(documents::cancel_download(file)).await?.is_none() {
                tokio::time::sleep(self.timing.look).await;
            }
        }
        if aimed.piece == Some(index) {
            *aimed = Aimed::default();
        }
        Ok(true)
    }

    fn last_was(&self, read: u64) -> bool {
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.next == read + 1
    }

    /// Whether no read is waiting.
    fn quiet(&self) -> bool {
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.reads.is_empty()
    }

    /// The bytes from `offset`: `length` of them, less at the end of the file
    /// or of one of its documents, or past [`MAX_READ`]; never fewer than that
    /// for any other reason.
    pub async fn read(&self, offset: u64, length: u64) -> Result<Vec<u8>, StreamError> {
        if offset >= self.size || length == 0 {
            return Err(StreamError::Range);
        }
        let index = self.pieces.partition_point(|piece| piece.from <= offset) - 1;
        let piece = &self.pieces[index];
        let offset = offset - piece.from;
        let length = length.min(MAX_READ).min(piece.size - offset);
        let mut ended = self.ended.subscribe();
        let bytes = tokio::select! {
            biased;
            _ = ended.wait_for(Option::is_some) => Err(StreamError::Revoked),
            bytes = tokio::time::timeout(self.timing.limit, self.content(index, offset, length)) =>
                bytes.unwrap_or(Err(StreamError::Timeout)),
        };
        // Also when it ended while the last answer was being decoded.
        match *self.ended.borrow() {
            Some(reason) => Err(reason),
            None => bytes,
        }
    }

    /// Bytes of the content of document `index`, opened if it is sealed.
    async fn content(
        &self,
        index: usize,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, StreamError> {
        let piece = &self.pieces[index];
        piece.begin();
        self.reading.store(index, Ordering::Relaxed);
        let turn = self.take_turn();
        let Some(seal) = &piece.seal else {
            self.arrive(&turn, index, offset, length).await?;
            let number = turn.number;
            drop(turn);
            self.go_on(number, index, offset + length).await;
            return self.part(piece, offset, length).await;
        };
        let known = || {
            let header = seal.header.lock().unwrap_or_else(PoisonError::into_inner);
            header.clone()
        };
        let header = match known() {
            Some(header) => header,
            None => {
                let size = seal.layout.header();
                self.arrive(&turn, index, 0, size).await?;
                let header: Arc<[u8]> = self.part(piece, 0, size).await?.into();
                *seal.header.lock().unwrap_or_else(PoisonError::into_inner) = Some(header.clone());
                header
            }
        };
        let (start, size) = seal.layout.chunks(offset, length);
        self.arrive(&turn, index, start, size).await?;
        let number = turn.number;
        drop(turn);
        self.go_on(number, index, start + size).await;
        let mut chunks = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        while (chunks.len() as u64) < size {
            let at = chunks.len() as u64;
            let some = MAX_READ.min(size - at);
            chunks.extend(self.part(piece, start + at, some).await?);
        }
        seal.key
            .open_range(&seal.layout, &header, &chunks, offset, length)
            .map_err(|_| StreamError::Mismatch)
    }

    /// Waits until a range of document `index` is there, aiming the download
    /// at it when it is this read's turn.
    async fn arrive(
        &self,
        turn: &Turn<'_>,
        index: usize,
        offset: u64,
        length: u64,
    ) -> Result<(), StreamError> {
        let mut held = 0;
        let mut since = Instant::now();
        let mut given_up = 0;
        loop {
            if let Some(there) = self.prefix(&self.pieces[index], offset).await? {
                if there >= length {
                    return Ok(());
                }
                if there > held {
                    held = there;
                    since = Instant::now();
                    given_up = 0;
                }
                if turn.decides() {
                    self.aim(|| turn.decides(), index, offset + there, false)
                        .await?;
                    if since.elapsed() >= self.timing.idle {
                        if self.given_up(index).await? {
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
    }

    /// Begins the document after `index` when the one being read, at `point`,
    /// is about to end and has all arrived.
    /// A failure is for the read that will need it.
    async fn go_on(&self, read: u64, index: usize, point: u64) {
        if let Err(error) = self.begin_next(read, index, point).await {
            tracing::debug!(event = "stream_next_not_begun", error = %error);
        }
    }

    async fn begin_next(&self, read: u64, index: usize, point: u64) -> Result<(), StreamError> {
        let piece = &self.pieces[index];
        let left = piece.stored - point;
        if left > AHEAD || index + 1 == self.pieces.len() {
            return Ok(());
        }
        let next = &self.pieces[index + 1];
        if (left > 0 && self.prefix(piece, point).await? != Some(left))
            || self
                .prefix(next, 0)
                .await?
                .is_none_or(|there| there >= NEAR.min(next.stored))
        {
            return Ok(());
        }
        // Unless a newer read has come meanwhile, which may be elsewhere.
        self.aim(|| self.last_was(read), index + 1, 0, false).await
    }

    /// Bytes already there.
    async fn part(&self, piece: &Piece, offset: u64, length: u64) -> Result<Vec<u8>, StreamError> {
        loop {
            if let Some(answer) = self
                .ask(documents::read_part(piece.file, offset, length))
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

    /// Makes TDLib download the byte at `point` of document `index` soon, and
    /// no other document. With `again`, also when it should be coming already.
    async fn aim(
        &self,
        decides: impl Fn() -> bool,
        index: usize,
        point: u64,
        again: bool,
    ) -> Result<(), StreamError> {
        let mut aimed = self.aimed.lock().await;
        // A newer read may have come while waiting for the other to finish.
        if !decides() {
            return Ok(());
        }
        let piece = &self.pieces[index];
        if !again
            && aimed.piece == Some(index)
            && let Some(start) = aimed.start
            && start <= point
        {
            let Some(there) = self.prefix(piece, start).await? else {
                return Ok(());
            };
            if point <= (start + there).saturating_add(NEAR) {
                return Ok(());
            }
        }
        // Unknown until TDLib has answered, also if this read is dropped.
        aimed.start = None;
        if let Some(other) = aimed.piece.filter(|other| *other != index) {
            let stop = documents::cancel_download(self.pieces[other].file);
            if self.ask(stop).await?.is_none() {
                return Ok(());
            }
        }
        aimed.piece = Some(index);
        piece.begin();
        if self
            .ask(documents::download_from(piece.file, point))
            .await?
            .is_some()
        {
            aimed.start = Some(point);
        }
        Ok(())
    }

    /// With nothing arriving, whether TDLib gave the download up (a failed
    /// connection, a message deleted): it is then aimed again at the next
    /// look.
    async fn given_up(&self, index: usize) -> Result<bool, StreamError> {
        let mut aimed = self.aimed.lock().await;
        if let Some(state) = self
            .ask(documents::get_file(self.pieces[index].file))
            .await?
            && state["local"]["is_downloading_active"] != true
            && state["local"]["is_downloading_completed"] != true
        {
            aimed.start = None;
            return Ok(true);
        }
        Ok(false)
    }

    /// Bytes there without a gap from `offset` of the document.
    async fn prefix(&self, piece: &Piece, offset: u64) -> Result<Option<u64>, StreamError> {
        let answer = self
            .ask(documents::downloaded_prefix(piece.file, offset))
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

/// A file of the archive open for a player. To be closed with
/// [`OpenStream::close`], since only the session can delete TDLib's copies;
/// dropping it still ends every read, for a session that is closing.
pub struct OpenStream {
    reader: Arc<StreamFile<Requests>>,
    /// One for each document, in their order.
    leases: Vec<FileLease>,
    /// The note that survives a crash, and for each document whether an
    /// earlier crash had left it there.
    watched: Watched,
    noted: Vec<(WatchedDocument, bool)>,
    company: JoinHandle<()>,
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        // Before the leases go: nobody reads a file that is not leased.
        self.reader.revoke();
        self.company.abort();
    }
}

/// A document ready to be read: its bytes, the SHA-256 of what is stored,
/// the lease on TDLib's file, and what to note of it.
pub(crate) type Document = (Piece, Hash256, FileLease, WatchedDocument);

impl OpenStream {
    /// `noted` holds, for each document, whether an earlier crash had left it
    /// in the note.
    pub(crate) fn new(
        requests: Requests,
        documents: Vec<Document>,
        watched: Watched,
        noted: &[(WatchedDocument, bool)],
    ) -> Self {
        let (mut pieces, mut hashes, mut leases) = (Vec::new(), Vec::new(), Vec::new());
        let mut names = Vec::new();
        for (piece, hash, lease, document) in documents {
            pieces.push(piece);
            hashes.push(hash);
            leases.push(lease);
            names.push(document);
        }
        let left = |document: &WatchedDocument| noted.contains(&(*document, true));
        let noted = names.iter().map(|one| (*one, left(one))).collect();
        let reader = Arc::new(StreamFile::new(requests, pieces));
        let names: Vec<_> = leases.iter().map(FileLease::name).collect();
        let accompanied = reader.clone();
        let company = tokio::spawn(async move {
            let wanted = |index: usize| crate::transfers::reader_copy_wanted(&names[index]);
            accompanied.accompany(&hashes, wanted).await;
        });
        Self {
            reader,
            leases,
            watched,
            noted,
            company,
        }
    }

    /// For the reads of the player: they fail once this is closed.
    pub(crate) fn reader(&self) -> Arc<StreamFile<Requests>> {
        self.reader.clone()
    }

    /// Somebody else has given up the document of this name, which they knew
    /// as `file`: its download stops, unless the player needs it.
    pub(crate) async fn give_up(&self, name: &str, file: i32) {
        let Some(index) = self.leases.iter().position(|lease| lease.name() == name) else {
            return;
        };
        let stopped = tokio::time::timeout(ANSWER_LIMIT, self.reader.give_up(index, file)).await;
        if !matches!(stopped, Ok(Ok(_))) {
            tracing::warn!(event = "download_not_stopped");
        }
    }

    /// Ends the reads, stops the downloads and deletes what was downloaded,
    /// unless another part of the app is waiting for the same documents.
    pub async fn close(mut self, live: &mut LiveSession) {
        self.reader.revoke();
        self.company.abort();
        // It could still be asking for something.
        let _ = (&mut self.company).await;
        let mut gone = Vec::new();
        let documents = self.reader.pieces.iter().zip(&self.noted);
        for ((piece, (document, already)), lease) in documents.zip(self.leases.drain(..)) {
            // Most parts of a large file were never looked at.
            let done = if piece.touched.load(Ordering::Relaxed) {
                close_reader_copy(live, piece.file, lease.release()).await
            } else {
                !already
            };
            if done {
                gone.push(*document);
            }
        }
        self.watched.forget(&gone);
    }
}

/// Lets go of documents opened for a player that will not start.
/// Returns those of which nothing is left.
pub(crate) async fn close_documents(
    documents: Vec<Document>,
    live: &mut LiveSession,
) -> Vec<WatchedDocument> {
    let mut gone = Vec::new();
    for (piece, _, lease, document) in documents {
        if close_reader_copy(live, piece.file, lease.release()).await {
            gone.push(document);
        }
    }
    gone
}

pub mod loopback;
mod serve;
pub use serve::{Answer, Player};

#[cfg(test)]
mod tests;
#[cfg(any(test, feature = "webdav"))]
pub mod webdav;
