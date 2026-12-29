use gramvault_app::{
    committer::SendOutcome,
    remote::{
        Document, DocumentPositions, DocumentSource, RemoteBackend, RemoteError, RemoteMessage,
        RemoteUpdate,
    },
    transfers::{ExpectedDocument, UploadTransport},
};
use gramvault_catalog::outbox::FailureCode;
use gramvault_protocol::{
    caption::{ArchiveCaption, Caption, Marker},
    scalars::{ChatId, MessageId, RemoteLocator},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
};

const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Default)]
pub struct Clock(Arc<AtomicI64>);

impl Clock {
    pub fn now(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }

    pub fn advance_to(&self, now: i64) {
        assert!(now >= self.0.fetch_max(now, Ordering::Relaxed));
    }
}

impl Fake {
    pub fn inclusive_history(&self) {
        self.state.lock().unwrap().inclusive = true;
    }

    pub fn history_requests(&self) -> u64 {
        self.state.lock().unwrap().history_requests
    }

    /// The next `answers` questions about positions are answered, then the
    /// network is gone for `failures` of them.
    pub fn lose_network_after(&self, answers: u64, failures: u64) {
        let mut state = self.state.lock().unwrap();
        (state.answers_left, state.failures_left) = (answers, failures);
    }

    pub fn downloads(&self) -> u64 {
        self.state.lock().unwrap().downloads
    }

    pub fn position_requests(&self) -> u64 {
        self.state.lock().unwrap().position_requests
    }

    /// Other bytes of the same size in the place of a document.
    pub fn alter(&self, locator: RemoteLocator) {
        self.write(|state| {
            let stored = state
                .stored
                .iter_mut()
                .find(|entry| entry.message.locator == locator)
                .unwrap();
            stored.bytes[0] ^= 1;
        });
    }

    /// A sent document is found, but its bytes are still being read back.
    pub fn verification_running(&self, running: bool) {
        self.state.lock().unwrap().verifying = running;
    }
}

impl UploadTransport for Fake {
    async fn send_data(&self, document: Document) -> SendOutcome {
        self.send_document(document).await
    }

    async fn find_confirmed(
        &self,
        expected: ExpectedDocument,
    ) -> Result<Option<RemoteLocator>, RemoteError> {
        let state = self.state.lock().unwrap();
        state.check_access()?;
        if state.verifying {
            return Err(RemoteError::InProgress);
        }
        Ok(state
            .stored
            .iter()
            .rev()
            .find(|entry| {
                entry.message.locator.chat_id == expected.chat
                    && entry.message.caption == expected.caption
                    && entry.message.size == expected.bytes
                    && &Sha256::digest(&entry.bytes)[..] == expected.sha256.as_bytes()
            })
            .map(|entry| entry.message.locator))
    }

    async fn event_absent(
        &self,
        expected: &ExpectedDocument,
        seq: u64,
    ) -> Result<bool, RemoteError> {
        let state = self.state.lock().unwrap();
        state.check_access()?;
        for entry in state.stored.iter().rev() {
            let caption = &entry.message.caption;
            if *caption == expected.caption {
                return Ok(false);
            }
            if let ArchiveCaption::Caption(Caption::Marker(Marker::Event { seq: number, .. })) =
                Caption::for_archive(caption, caption.starts_with("GV2 "))
            {
                return Ok(number.get() < seq);
            }
        }
        Ok(true)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Mode {
    Confirm,
    Pending,
    Lost,
    Early,
    Timeout,
    Duplicate,
    WaitUntil(i64),
    /// Refused for good: the upload fails and is not tried again.
    Reject,
}

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    message: RemoteMessage,
    bytes: Vec<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    id: i64,
    chat: ChatId,
    caption: String,
    bytes: Vec<u8>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    script: VecDeque<Mode>,
    denied: bool,
    #[serde(default)]
    verifying: bool,
    /// The history cursor gives its own message again, as TDLib may.
    #[serde(default)]
    inclusive: bool,
    #[serde(default)]
    history_requests: u64,
    #[serde(default)]
    position_requests: u64,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    answers_left: u64,
    #[serde(default)]
    failures_left: u64,
    requests: i64,
    last_message: i64,
    pending: Vec<Pending>,
    stored: Vec<Stored>,
    updates: Vec<RemoteUpdate>,
}

impl State {
    fn publish(&mut self, pending: Pending) -> RemoteLocator {
        self.last_message += 1;
        let locator = RemoteLocator {
            chat_id: pending.chat,
            message_id: MessageId::new(self.last_message).unwrap(),
        };
        let message = RemoteMessage {
            locator,
            caption: pending.caption,
            size: pending.bytes.len() as u64,
        };
        self.stored.push(Stored {
            message: message.clone(),
            bytes: pending.bytes,
        });
        self.updates.push(RemoteUpdate::Confirmed {
            temporary_message_id: pending.id,
            message,
        });
        locator
    }

    fn message(&self, locator: RemoteLocator) -> Result<&Stored, RemoteError> {
        self.check_access()?;
        self.stored
            .iter()
            .find(|entry| entry.message.locator == locator)
            .ok_or(RemoteError::Missing)
    }

    fn check_access(&self) -> Result<(), RemoteError> {
        if self.denied {
            Err(RemoteError::Denied)
        } else {
            Ok(())
        }
    }
}

/// One open writer per fixture. A successful mutation survives closing and reopening.
pub struct Fake {
    path: PathBuf,
    clock: Clock,
    state: Mutex<State>,
    /// Changes left before the process ends; zero or less never ends it.
    changes_left: AtomicI64,
}

/// Exit code of a process ended by [`Fake::die_after`].
pub const CRASHED: i32 = 91;

impl Fake {
    pub fn open(path: PathBuf, clock: Clock) -> Self {
        let state = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(error) => panic!("opening fake: {error}"),
        };
        Self {
            path,
            clock,
            state: Mutex::new(state),
            changes_left: AtomicI64::new(0),
        }
    }

    /// Ends the process at once when the channel has kept its `changes`-th
    /// next change, before anybody hears of it (#125). Nothing is dropped or
    /// closed, as in a crash.
    pub fn die_after(&self, changes: i64) {
        self.changes_left.store(changes, Ordering::SeqCst);
    }

    fn write<T>(&self, mutation: impl FnOnce(&mut State) -> T) -> T {
        let mut current = self.state.lock().unwrap();
        let mut next = current.clone();
        let result = mutation(&mut next);
        let file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap()).unwrap();
        serde_json::to_writer(file.as_file(), &next).unwrap();
        file.as_file().sync_all().unwrap();
        file.persist(&self.path).unwrap();
        if self.changes_left.fetch_sub(1, Ordering::SeqCst) == 1 {
            std::process::exit(CRASHED);
        }
        *current = next;
        result
    }

    pub fn clear_script(&self) {
        self.write(|state| state.script.clear());
    }

    pub fn script(&self, modes: impl IntoIterator<Item = Mode>) {
        self.write(|state| state.script.extend(modes));
    }

    pub fn requests(&self) -> i64 {
        self.state.lock().unwrap().requests
    }

    pub fn deny(&self, denied: bool) {
        self.write(|state| state.denied = denied);
    }

    /// Confirms every send still pending.
    pub fn finish_all(&self) {
        let waiting: Vec<i64> = self
            .state
            .lock()
            .unwrap()
            .pending
            .iter()
            .map(|p| p.id)
            .collect();
        for id in waiting {
            self.finish(id);
        }
    }

    pub fn finish(&self, temporary_id: i64) -> Option<RemoteLocator> {
        self.write(|state| {
            let index = state
                .pending
                .iter()
                .position(|request| request.id == temporary_id)?;
            let request = state.pending.remove(index);
            Some(state.publish(request))
        })
    }

    pub fn delete(&self, locator: RemoteLocator) {
        self.write(|state| {
            let index = state
                .stored
                .iter()
                .position(|entry| entry.message.locator == locator)
                .unwrap();
            state.stored.remove(index);
            state.updates.push(RemoteUpdate::Deleted(locator));
        });
    }
}

impl RemoteBackend for Fake {
    async fn send_document(&self, document: Document) -> SendOutcome {
        let bytes = match document.source {
            DocumentSource::Control(bytes) => bytes,
            DocumentSource::StagedFile(path) => {
                let mut bytes = Vec::new();
                fs::File::open(path)
                    .unwrap()
                    .take(MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .unwrap();
                bytes
            }
        };
        assert!(
            bytes.len() as u64 <= MAX_BYTES,
            "fixture document exceeds fake budget"
        );
        self.write(|state| {
            state.requests += 1;
            if state.denied {
                return SendOutcome::KnownFailure {
                    retry_at_ms: self.clock.now() + 1,
                    code: FailureCode::Permissions,
                };
            }
            if let Some(Mode::WaitUntil(deadline)) = state.script.front().copied() {
                if self.clock.now() < deadline {
                    return SendOutcome::KnownFailure {
                        retry_at_ms: deadline,
                        code: FailureCode::RateLimited,
                    };
                }
                state.script.pop_front();
            }
            let request = Pending {
                id: -state.requests,
                chat: document.chat,
                caption: document.caption,
                bytes,
            };
            let temporary_message_id = request.id;
            match state.script.pop_front().unwrap_or(Mode::Confirm) {
                Mode::Confirm => SendOutcome::Confirmed(state.publish(request)),
                Mode::Pending => {
                    state.pending.push(request);
                    SendOutcome::Pending {
                        temporary_message_id,
                    }
                }
                Mode::Early => {
                    state.publish(request);
                    SendOutcome::Pending {
                        temporary_message_id,
                    }
                }
                Mode::Lost => {
                    state.publish(request);
                    SendOutcome::Ambiguous
                }
                Mode::Timeout => {
                    state.pending.push(request);
                    SendOutcome::Ambiguous
                }
                Mode::Reject => SendOutcome::KnownFailure {
                    retry_at_ms: 0,
                    code: FailureCode::Permissions,
                },
                Mode::Duplicate => {
                    let first = state.publish(request.clone());
                    state.publish(request);
                    SendOutcome::Confirmed(first)
                }
                Mode::WaitUntil(_) => panic!("schedule one wait per dispatch"),
            }
        })
    }

    async fn fetch_message(&self, locator: RemoteLocator) -> Result<RemoteMessage, RemoteError> {
        Ok(self.state.lock().unwrap().message(locator)?.message.clone())
    }

    async fn history_page(
        &self,
        chat: ChatId,
        before: Option<MessageId>,
        limit: u16,
    ) -> Result<Vec<RemoteMessage>, RemoteError> {
        let mut state = self.state.lock().unwrap();
        state.history_requests += 1;
        state.check_access()?;
        let inclusive = u64::from(state.inclusive);
        Ok(state
            .stored
            .iter()
            .rev()
            .map(|entry| &entry.message)
            .filter(|message| {
                message.locator.chat_id == chat
                    && before.is_none_or(|id| {
                        message.locator.message_id.get() < id.get() + inclusive as i64
                    })
            })
            .take(usize::from(limit))
            .cloned()
            .collect())
    }

    async fn document_positions(
        &self,
        chat: ChatId,
        newest: Option<MessageId>,
        limit: u16,
    ) -> Result<DocumentPositions, RemoteError> {
        let mut state = self.state.lock().unwrap();
        state.position_requests += 1;
        state.check_access()?;
        if state.answers_left > 0 {
            state.answers_left -= 1;
        } else if state.failures_left > 0 {
            state.failures_left -= 1;
            return Err(RemoteError::Unavailable);
        }
        let mut all: Vec<MessageId> = state
            .stored
            .iter()
            .map(|entry| entry.message.locator)
            .filter(|locator| locator.chat_id == chat)
            .map(|locator| locator.message_id)
            .collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        let total = all.len() as u64;
        all.retain(|id| newest.is_none_or(|newest| *id <= newest));
        // Spread over what is left, as the server does.
        let (count, limit) = (all.len(), usize::from(limit));
        let messages = if count <= limit {
            all
        } else {
            (0..limit).map(|i| all[i * count / limit]).collect()
        };
        Ok(DocumentPositions { total, messages })
    }

    async fn download_document(
        &self,
        locator: RemoteLocator,
        staging: PathBuf,
        max_bytes: u64,
    ) -> Result<(), RemoteError> {
        let mut state = self.state.lock().unwrap();
        state.downloads += 1;
        let stored = state.message(locator)?;
        if stored.message.size > max_bytes {
            return Err(RemoteError::Budget);
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
            .map_err(|_| RemoteError::Unavailable)?;
        if file.write_all(&stored.bytes).is_err() {
            drop(file);
            fs::remove_file(staging).ok();
            return Err(RemoteError::Unavailable);
        }
        Ok(())
    }

    async fn observe_updates(
        &self,
        offset: usize,
        limit: u16,
    ) -> Result<Vec<RemoteUpdate>, RemoteError> {
        let state = self.state.lock().unwrap();
        state.check_access()?;
        Ok(state
            .updates
            .iter()
            .skip(offset)
            .take(usize::from(limit))
            .cloned()
            .collect())
    }

    async fn delete_checkpoint_document(
        &self,
        locator: RemoteLocator,
        checkpoint: gramvault_protocol::scalars::WireId,
        part: Option<u64>,
    ) -> Result<bool, RemoteError> {
        use gramvault_protocol::caption::{ArchiveCaption, Caption, Marker};
        self.write(|state| {
            let index = match state.message(locator) {
                Ok(_) => state
                    .stored
                    .iter()
                    .position(|entry| entry.message.locator == locator)
                    .unwrap(),
                Err(RemoteError::Missing) => return Ok(false),
                Err(error) => return Err(error),
            };
            let caption = &state.stored[index].message.caption;
            let marker = match Caption::for_archive(caption, caption.starts_with("GV2 ")) {
                ArchiveCaption::Caption(Caption::Marker(marker)) => Some(marker),
                _ => None,
            };
            let expected = match (marker, part) {
                (Some(Marker::Checkpoint { checkpoint_id, .. }), None) => {
                    checkpoint_id == checkpoint
                }
                (
                    Some(Marker::CheckpointPart {
                        checkpoint_id,
                        part: index,
                        ..
                    }),
                    Some(part),
                ) => checkpoint_id == checkpoint && index.get() == part,
                _ => false,
            };
            if !expected {
                return Ok(false);
            }
            state.stored.remove(index);
            state.updates.push(RemoteUpdate::Deleted(locator));
            Ok(true)
        })
    }

    async fn cancel(
        &self,
        chat: ChatId,
        temporary_message_id: i64,
        caption: &str,
    ) -> Result<bool, RemoteError> {
        self.write(|state| {
            state.check_access()?;
            let Some(index) = state.pending.iter().position(|request| {
                request.chat == chat
                    && request.id == temporary_message_id
                    && request.caption == caption
            }) else {
                return Ok(false);
            };
            state.pending.remove(index);
            Ok(true)
        })
    }
}
