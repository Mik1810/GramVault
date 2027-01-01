use super::leases;
use super::{
    ExpectedDocument, UploadTransport,
    staging::{is_link, same_content, verify_download},
};
use crate::{
    committer::SendOutcome,
    live_session::{Checked, LiveError, LiveSession},
    remote::{
        Document, DocumentPositions, DocumentSource, RemoteBackend, RemoteError, RemoteMessage,
        RemoteUpdate, VerifyRequest,
    },
    session::{Destination, SessionError},
    vault::Origin,
};
use gramvault_catalog::{VaultRecord, VaultSeed, outbox::FailureCode};
use gramvault_domain::{OperationId, VaultId};
use gramvault_protocol::{
    caption::{ArchiveCaption, Caption, Marker},
    checkpoint::ValidatedCheckpointRoot,
    crypto::{ArchiveKey, SEAL_OVERHEAD},
    limits::MAX_CHECKPOINT_PART_BYTES,
    scalars::{ChatId, MessageId, RemoteLocator},
    wire::ValidatedEvent,
};
use gramvault_telegram::{
    documents,
    requests::{Error, ErrorClass, Request, Response},
    saved::{self, SavedKind},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Mutex, time::Instant};

/// Upload adapter tied to one account, channel and validated vault token.
/// Selecting a channel or obtaining a diagnostic permit never creates it.
pub struct TdDocuments<'a> {
    destination: Destination,
    staging: PathBuf,
    state: Mutex<State<'a>>,
    /// False in the desktop: downloads are started and checked again later
    /// (`RemoteError::InProgress`) instead of waiting inside the call.
    wait: bool,
    /// False in the channel checks the driver starts: only the read back of a
    /// sent document is not waited for.
    wait_to_verify: bool,
    /// TDLib's copy of a downloaded document stays until `release_document`,
    /// so that a work on it that is interrupted downloads nothing again.
    keep_copies: bool,
    /// An encrypted archive (#90): `GV2` captions only, and control
    /// documents sent only once opened with `key`, so without it none is.
    encrypted: bool,
    key: Option<Arc<ArchiveKey>>,
    /// The uploads whose file is already in a message of the Saved Messages,
    /// or of another chat.
    originals: HashMap<OperationId, Origin>,
}

/// How a request to send ended.
enum Delivered {
    Outcome(SendOutcome),
    /// Telegram did not take it as it was: nothing was sent.
    Refused,
    /// Taken, and then not sent: the message left, by its temporary id.
    Failed(i64),
}

/// A file of the Saved Messages.
struct Original {
    file: i32,
    unique_id: String,
    /// Telegram has a small picture of it, which a copy keeps.
    pictured: bool,
}

/// What Telegram calls the file: the same in every message that has it.
fn unique_id(file: &Value) -> Option<&str> {
    let id = file["remote"]["unique_id"].as_str();
    id.filter(|id| !id.is_empty())
}

struct State<'a> {
    live: &'a mut LiveSession,
    pending_files: BTreeMap<i64, i32>,
}

impl<'a> TdDocuments<'a> {
    pub fn new(
        live: &'a mut LiveSession,
        vault: &VaultRecord,
        staging: &Path,
    ) -> Result<Self, SessionError> {
        Self::for_identity(
            live,
            vault.account_id,
            vault.chat_id,
            vault.vault_id,
            staging,
            vault.is_encrypted(),
        )
    }

    /// For a restore, before the vault exists in the target catalog.
    pub fn for_seed(
        live: &'a mut LiveSession,
        seed: &VaultSeed,
        staging: &Path,
    ) -> Result<Self, SessionError> {
        Self::for_identity(
            live,
            seed.account_id,
            seed.chat_id,
            seed.vault_id,
            staging,
            seed.recipient_sha256.is_some(),
        )
    }

    /// The key of an encrypted archive (#90), to check its sealed events and
    /// checkpoints before they are sent.
    pub fn with_archive_key(mut self, key: Arc<ArchiveKey>) -> Self {
        self.key = Some(key);
        self
    }

    /// Files that Telegram copies from another chat by itself, instead of
    /// having them uploaded, but for the small ones that only so get a
    /// picture. What is encrypted is another file.
    pub fn with_originals(mut self, originals: HashMap<OperationId, Origin>) -> Self {
        if !self.encrypted {
            self.originals = originals;
        }
        self
    }

    fn for_identity(
        live: &'a mut LiveSession,
        account_id: i64,
        chat_id: i64,
        vault_id: VaultId,
        staging: &Path,
        encrypted: bool,
    ) -> Result<Self, SessionError> {
        let destination = live.session().destination()?;
        let selection = destination.selection();
        if selection.account_id != account_id
            || selection.chat_id != chat_id
            || selection.vault_id != vault_id.as_uuid()
        {
            return Err(SessionError::StaleDestination);
        }
        let staging = staging
            .canonicalize()
            .map_err(|_| SessionError::InvalidResponse)?;
        if !staging.is_dir() {
            return Err(SessionError::InvalidResponse);
        }
        Ok(Self {
            destination,
            staging,
            state: Mutex::new(State {
                live,
                pending_files: BTreeMap::new(),
            }),
            wait: true,
            wait_to_verify: true,
            keep_copies: false,
            encrypted,
            key: None,
            originals: HashMap::new(),
        })
    }

    /// The read back of a large sent document does not wait: it returns
    /// `RemoteError::InProgress` while TDLib fetches the bytes. For the
    /// channel checks, which must not hold the session for a whole file.
    /// Events and other small documents are still waited for.
    pub fn without_waiting_to_verify(mut self) -> Self {
        self.wait_to_verify = false;
        self
    }

    /// Whoever downloads says when TDLib's copy can go, with
    /// `release_document`.
    pub fn keeping_copies(mut self) -> Self {
        self.keep_copies = true;
        self
    }

    /// Starts downloads and returns `RemoteError::InProgress` until TDLib
    /// has the whole file, so the caller can do other work meanwhile.
    pub fn without_waiting(mut self) -> Self {
        self.wait = false;
        self
    }

    fn marker(&self, chat: ChatId, caption: &str) -> Option<Marker> {
        let selection = self.destination.selection();
        let ArchiveCaption::Caption(Caption::Marker(
            marker @ (Marker::Data { .. }
            | Marker::DataPart { .. }
            | Marker::Event { .. }
            | Marker::CheckpointPart { .. }
            | Marker::Checkpoint { .. }),
        )) = Caption::for_archive(caption, self.encrypted)
        else {
            return None;
        };
        (chat.get() == selection.chat_id && *marker.vault_id().as_uuid() == selection.vault_id)
            .then_some(marker)
    }

    /// An event to send: in clear, or sealed and opened with the archive key
    /// (#90). An encrypted archive without its key sends none.
    fn event(&self, bytes: &[u8]) -> Option<ValidatedEvent> {
        match (self.encrypted, &self.key) {
            (false, _) => ValidatedEvent::parse(bytes).ok(),
            (true, Some(key)) => ValidatedEvent::open(bytes, key).ok(),
            (true, None) => None,
        }
    }

    /// A checkpoint root to send, like [`Self::event`].
    fn root(&self, bytes: &[u8]) -> Option<ValidatedCheckpointRoot> {
        match (self.encrypted, &self.key) {
            (false, _) => ValidatedCheckpointRoot::parse(bytes).ok(),
            (true, Some(key)) => ValidatedCheckpointRoot::open(bytes, key).ok(),
            (true, None) => None,
        }
    }

    /// A sealed checkpoint part (#90) is a little larger than its plaintext.
    fn checkpoint_part_limit(&self) -> u64 {
        if self.encrypted {
            MAX_CHECKPOINT_PART_BYTES + SEAL_OVERHEAD
        } else {
            MAX_CHECKPOINT_PART_BYTES
        }
    }

    fn valid_checkpoint_part(&self, path: &Path) -> bool {
        if !self.encrypted {
            return true;
        }
        let Some(key) = &self.key else {
            return false;
        };
        let Ok(file) = fs::File::open(path) else {
            return false;
        };
        let Ok(reader) = key.open_stream(std::io::BufReader::new(file)) else {
            return false;
        };
        std::io::copy(
            &mut reader.take(MAX_CHECKPOINT_PART_BYTES + 1),
            &mut std::io::sink(),
        )
        .is_ok_and(|bytes| (1..=MAX_CHECKPOINT_PART_BYTES).contains(&bytes))
    }

    fn authority(&self, live: &mut LiveSession) -> Result<(), RemoteError> {
        live.drain_updates().map_err(|_| RemoteError::Unavailable)?;
        live.session()
            .validate_destination(self.destination)
            .map_err(|_| RemoteError::Denied)?;
        Ok(())
    }

    async fn send(&self, document: Document) -> SendOutcome {
        crate::debug_marks::mark("send_begin", &document.caption);
        let Some(marker) = self.marker(document.chat, &document.caption) else {
            return rejected(FailureCode::Permissions);
        };
        let sent = match marker {
            Marker::Data { operation_id, .. } => Some((operation_id, false)),
            Marker::DataPart { operation_id, .. } => Some((operation_id, true)),
            _ => None,
        };
        let (path, size) = match (marker, document.source) {
            (
                marker @ (Marker::Data {
                    operation_id,
                    blob_id,
                    ..
                }
                | Marker::DataPart {
                    operation_id,
                    blob_id,
                    ..
                }),
                DocumentSource::StagedFile(path),
            ) => {
                // A whole file, or one part of a file in parts (#87).
                let part = match marker {
                    Marker::DataPart { part, .. } => Some(part.get() as u16),
                    _ => None,
                };
                let staged = if self.encrypted {
                    super::staging::sealed_path(
                        &self.staging,
                        operation_id.into(),
                        blob_id.into(),
                        part,
                    )
                } else {
                    self.staging.join(match part {
                        Some(part) => format!("{operation_id}.p{part:03}.ready"),
                        None => format!("{operation_id}.ready"),
                    })
                };
                if path != staged {
                    return rejected(FailureCode::InvalidData);
                }
                let size = match fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_file() && !is_link(&meta) => meta.len(),
                    _ => return rejected(FailureCode::InvalidData),
                };
                if self.encrypted {
                    let Some(key) = &self.key else {
                        return rejected(FailureCode::InvalidData);
                    };
                    let Ok((file, _)) = super::open_regular(&path) else {
                        return rejected(FailureCode::InvalidData);
                    };
                    if key.open_stream(std::io::BufReader::new(file)).is_err()
                        || size > gramvault_protocol::limits::MAX_BLOB_PART_BYTES
                    {
                        return rejected(FailureCode::InvalidData);
                    }
                    (path, size)
                } else {
                    // Telegram shows the local file name. V1 uses the user's name.
                    match document.name.as_deref() {
                        Some(name) => match named_copy(&self.staging, operation_id, &path, name) {
                            Ok(named) => (named, size),
                            Err(_) => return rejected(FailureCode::InvalidData),
                        },
                        None => (path, size),
                    }
                }
            }
            (
                Marker::Event {
                    vault_id,
                    operation_id,
                    seq,
                },
                DocumentSource::Control(bytes),
            ) => {
                if !self.event(&bytes).is_some_and(|event| {
                    event.event.vault_id == vault_id
                        && event.event.operation_id == operation_id
                        && event.event.seq == seq
                }) {
                    return rejected(FailureCode::InvalidData);
                }
                let path = self.staging.join(control_name(
                    "event",
                    &operation_id.to_string(),
                    self.encrypted,
                ));
                if publish_control(&path, &bytes).is_err() {
                    return rejected(FailureCode::InvalidData);
                }
                (path, bytes.len() as u64)
            }
            // Checkpoint parts are written by the checkpoint writer below the
            // vault staging directory; nothing outside it is ever sent.
            (Marker::CheckpointPart { .. }, DocumentSource::StagedFile(path)) => {
                match (path.canonicalize(), fs::symlink_metadata(&path)) {
                    (Ok(real), Ok(meta))
                        if real.starts_with(&self.staging)
                            && meta.is_file()
                            && !is_link(&meta)
                            && meta.len() > 0
                            && meta.len() <= self.checkpoint_part_limit()
                            && self.valid_checkpoint_part(&real) =>
                    {
                        (real, meta.len())
                    }
                    _ => return rejected(FailureCode::InvalidData),
                }
            }
            (
                Marker::Checkpoint {
                    vault_id,
                    checkpoint_id,
                },
                DocumentSource::Control(bytes),
            ) => {
                if !self.root(&bytes).is_some_and(|root| {
                    root.root.vault_id == vault_id && root.root.checkpoint_id == checkpoint_id
                }) {
                    return rejected(FailureCode::InvalidData);
                }
                let path = self.staging.join(control_name(
                    "checkpoint",
                    &checkpoint_id.to_string(),
                    self.encrypted,
                ));
                if publish_control(&path, &bytes).is_err() {
                    return rejected(FailureCode::InvalidData);
                }
                (path, bytes.len() as u64)
            }
            _ => return rejected(FailureCode::InvalidData),
        };
        let Some(path) = path.to_str() else {
            return rejected(FailureCode::InvalidData);
        };
        let plain = documents::send_document(document.chat.get(), path, &document.caption);
        let mut state = self.state.lock().await;
        let to = (document.chat, document.caption.as_str());
        let mut original = match sent {
            Some((operation, false)) => self.original(state.live, operation.into(), size).await,
            _ => None,
        };
        let maker = state.live.picture_maker();
        let to_copy = original
            .take_if(|original| original.pictured || !maker.worth_an_upload(Path::new(path), size));
        if let Some(original) = to_copy
            && let Some(outcome) = self.copy_original(&mut state, original, to, size).await
        {
            return outcome;
        }
        let pictured = sent.and_then(|(_, part)| {
            let named = document.name.is_some().then(|| PathBuf::from(path));
            to_picture(self.encrypted, part, named, document.whole)
        });
        let mut content = plain.clone();
        let mut with_picture = false;
        if let (Some(file), Some((operation, _))) = (pictured, sent)
            && let Some(picture) = state.live.picture_of(file).await
            && let Ok(staged) = stage_picture(&self.staging, operation, &picture.jpeg)
            && let Some(staged) = staged.to_str()
        {
            content = documents::with_thumbnail(content, staged, picture.width, picture.height);
            with_picture = true;
        }
        // Without a picture there is no reason to upload it.
        if !with_picture
            && let Some(original) = original
            && let Some(outcome) = self.copy_original(&mut state, original, to, size).await
        {
            return outcome;
        }
        crate::debug_marks::mark("send_locked", &document.caption);
        loop {
            // A connection change revokes it, also while a picture is made.
            // Nothing was sent: a file is tried again once it is verified.
            if self.authority(state.live).is_err() {
                return rejected(match sent {
                    Some(_) => FailureCode::Network,
                    None => FailureCode::Permissions,
                });
            }
            // A small document (an event) is usually confirmed within a
            // second: wait for it here instead of looking again at the next
            // queue step.
            let wait = size <= CONFIRM_WAIT_BYTES;
            match deliver(&mut state, content, to, size, wait).await {
                Delivered::Outcome(outcome) => return outcome,
                Delivered::Failed(temporary_message_id) => {
                    return SendOutcome::Pending {
                        temporary_message_id,
                    };
                }
                // The picture must not be the reason.
                Delivered::Refused if with_picture => {
                    with_picture = false;
                    content = plain.clone();
                }
                Delivered::Refused => return rejected(FailureCode::InvalidData),
            }
        }
    }

    /// The file of the Saved Messages that this upload is of, when Telegram
    /// can still give it as a document.
    async fn original(
        &self,
        live: &mut LiveSession,
        operation: OperationId,
        size: u64,
    ) -> Option<Original> {
        let Origin { chat, message } = *self.originals.get(&operation)?;
        let account = self.destination.selection().account_id;
        // Unknown to TDLib until it is asked for, after a restart.
        let known = chat.map_or_else(|| saved::open_chat(account), saved::known_chat);
        query(live, known).await.ok()?;
        let chat = chat.unwrap_or(account);
        let answer = query(live, saved::message(chat, message)).await.ok()?;
        let file = saved::file_of(answer.payload())?;
        let document = &answer.payload()["content"]["document"]["document"];
        (file.kind == SavedKind::Document && file.size == size).then_some(())?;
        Some(Original {
            file: file.file,
            unique_id: unique_id(document)?.to_owned(),
            pictured: saved::picture_of(answer.payload()).is_some(),
        })
    }

    /// Sends the file from where Telegram has it. None when that is not
    /// possible, and nothing was sent: it is uploaded.
    async fn copy_original(
        &self,
        state: &mut State<'_>,
        original: Original,
        (chat, caption): (ChatId, &str),
        size: u64,
    ) -> Option<SendOutcome> {
        self.authority(state.live).ok()?;
        let request = documents::copy_document(chat.get(), original.file, caption);
        // No byte is on its way: it is confirmed at once, whatever its size.
        match deliver(state, request, (chat, caption), size, true).await {
            Delivered::Outcome(outcome) => {
                crate::debug_marks::mark("original_copied", caption);
                Some(outcome)
            }
            Delivered::Refused => {
                tracing::warn!(event = "original_not_copied");
                None
            }
            Delivered::Failed(message) => {
                tracing::warn!(event = "original_not_copied");
                state.live.expect_deletion(&[message]);
                let request = json!({"@type":"deleteMessages","chat_id":chat.get(),
                    "message_ids":[message],"revoke":false});
                // Only known to this PC: left there, it is just not removed.
                let _ = query(state.live, request).await;
                None
            }
        }
    }

    /// Whether the document sent is the one of the Saved Messages itself: the
    /// upload was checked against its bytes, so they are not read again.
    async fn is_original(
        &self,
        live: &mut LiveSession,
        expected: &ExpectedDocument,
        sent: &Value,
    ) -> bool {
        let Some(Marker::Data { operation_id, .. }) = self.marker(expected.chat, &expected.caption)
        else {
            return false;
        };
        let original = self.original(live, operation_id.into(), expected.bytes);
        let original = original.await;
        original.is_some_and(|original| Some(original.unique_id.as_str()) == unique_id(sent))
    }

    /// A file-upload counter is deliberately separate from message confirmation.
    pub async fn uploaded_bytes(
        &self,
        temporary_message_id: i64,
    ) -> Result<Option<u64>, RemoteError> {
        let mut state = self.state.lock().await;
        let Some(id) = state.pending_files.get(&temporary_message_id).copied() else {
            return Ok(None);
        };
        self.authority(state.live)?;
        let response = query(state.live, json!({"@type":"getFile","file_id":id})).await?;
        let file = response.payload();
        if file["@type"] != "file" || file["id"].as_i64() != Some(i64::from(id)) {
            return Err(RemoteError::Unavailable);
        }
        Ok(file["remote"]["uploaded_size"].as_u64())
    }
}

impl UploadTransport for TdDocuments<'_> {
    async fn send_data(&self, document: Document) -> SendOutcome {
        self.send(document).await
    }

    /// The bar counts the whole file in parts, not only TDLib's part.
    async fn upload_frame(
        &self,
        id: gramvault_domain::OperationId,
        frame: crate::transfer_progress::UploadFrame,
    ) {
        self.state.lock().await.live.set_upload_frame(id, frame);
    }

    async fn find_confirmed(
        &self,
        expected: ExpectedDocument,
    ) -> Result<Option<RemoteLocator>, RemoteError> {
        if self.marker(expected.chat, &expected.caption).is_none() {
            return Err(RemoteError::Denied);
        }
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        crate::debug_marks::mark("find_confirmed", &expected.caption);
        let mut before = 0;
        // TDLib search indexing can lag. Inspect bounded, cursor-driven history
        // and leave the operation unresolved if no confirmed match is found.
        for _ in 0..10 {
            let page = query(state.live, json!({"@type":"getChatHistory","chat_id":expected.chat.get(),"from_message_id":before,"offset":0,"limit":100,"only_local":false})).await?;
            let items = page.payload()["messages"]
                .as_array()
                .filter(|items| items.len() <= 100)
                .ok_or(RemoteError::Unavailable)?;
            if page.payload()["@type"] != "messages" {
                return Err(RemoteError::Unavailable);
            }
            let mut next = None;
            for item in items {
                let Some(id) = item["id"]
                    .as_i64()
                    .filter(|id| *id > 0 && (before == 0 || *id < before))
                else {
                    continue;
                };
                next = Some(next.map_or(id, |last: i64| last.min(id)));
                if let Some(Message::Final { id, file }) =
                    parse_message(item, expected.chat, &expected.caption, expected.bytes)
                {
                    let sent = &item["content"]["document"]["document"];
                    if !self.is_original(state.live, &expected, sent).await {
                        let wait = waits_to_verify(self.wait, self.wait_to_verify, expected.bytes);
                        let left_to_queue = !wait && !self.wait_to_verify;
                        let back = ReadBack {
                            wait,
                            left_to_queue,
                        };
                        verify_remote(state.live, file, &expected, &self.staging, back).await?;
                    }
                    self.authority(state.live)?;
                    return Ok(Some(RemoteLocator {
                        chat_id: expected.chat,
                        message_id: id,
                    }));
                }
            }
            let Some(next) = next else {
                break;
            };
            before = next;
            self.authority(state.live)?;
        }
        Ok(None)
    }

    async fn event_absent(
        &self,
        expected: &ExpectedDocument,
        seq: u64,
    ) -> Result<bool, RemoteError> {
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        let mut before = 0;
        for _ in 0..10 {
            let page = query(state.live, json!({"@type":"getChatHistory","chat_id":expected.chat.get(),"from_message_id":before,"offset":0,"limit":100,"only_local":false})).await?;
            let items = page.payload()["messages"]
                .as_array()
                .filter(|items| items.len() <= 100)
                .ok_or(RemoteError::Unavailable)?;
            if page.payload()["@type"] != "messages" {
                return Err(RemoteError::Unavailable);
            }
            let mut next = None;
            for item in items {
                let Some(id) = item["id"]
                    .as_i64()
                    .filter(|id| *id > 0 && (before == 0 || *id < before))
                else {
                    continue;
                };
                next = Some(next.map_or(id, |last: i64| last.min(id)));
                let caption = item["content"]["caption"]["text"].as_str().unwrap_or("");
                let number = match self.marker(expected.chat, caption) {
                    Some(Marker::Event { seq, .. }) => Some(seq.get()),
                    _ => None,
                };
                if let Some(absent) = about_event(item, &expected.caption, seq, number) {
                    self.authority(state.live)?;
                    return Ok(absent);
                }
            }
            let Some(next) = next else {
                // The start of the channel, unless nothing was read at all.
                self.authority(state.live)?;
                return Ok(before != 0);
            };
            before = next;
            self.authority(state.live)?;
        }
        Ok(false)
    }
}

/// What a message, read newest first, says about event `seq` sent under
/// `caption`; `number` is that of the event it is, if it is one. Some(false):
/// it is there, may still arrive, or its number is taken. Some(true): an
/// earlier event, so all that is newer was looked at. None: look further.
fn about_event(item: &Value, caption: &str, seq: u64, number: Option<u64>) -> Option<bool> {
    let state = &item["sending_state"];
    // A failed send is not tried again by TDLib on its own.
    if state["@type"] == "messageSendingStateFailed" {
        return None;
    }
    if item["content"]["caption"]["text"].as_str() == Some(caption) {
        return Some(false);
    }
    // One still being sent is not on the channel: it says nothing of it.
    if !state.is_null() {
        return None;
    }
    number.map(|number| number < seq)
}

/// Outcome of bounding TDLib's own file cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TdCacheLimit {
    /// TDLib reports this many bytes after optimization.
    Applied { size_bytes: Option<u64> },
    /// Transfers are running: nothing was deleted; retry when idle.
    Deferred,
}

/// Files younger than this survive optimization (a download still being
/// copied into the verified cache).
pub const TD_CACHE_IMMUNITY_SECONDS: i32 = 3600;

fn storage_size(value: &Value) -> Option<u64> {
    // Read defensively: only an explicit storageStatistics size is reported.
    (value["@type"] == "storageStatistics")
        .then(|| value["size"].as_u64())
        .flatten()
}

impl TdDocuments<'_> {
    /// Bounds TDLib's cache to `max_bytes`. TDLib's files are temporary
    /// sources: verified bytes live in GramVault's own cache. Called only when
    /// no transfer is active, and recent files are immune, so nothing in use
    /// is deleted.
    pub async fn limit_tdlib_cache(
        &self,
        max_bytes: u64,
        transfers_active: bool,
    ) -> Result<TdCacheLimit, RemoteError> {
        // A leased file may be older than the immunity: nothing is optimized
        // while somebody reads one.
        if transfers_active || leases::any() {
            return Ok(TdCacheLimit::Deferred);
        }
        let size = i64::try_from(max_bytes).map_err(|_| RemoteError::Budget)?;
        let mut state = self.state.lock().await;
        if !state.pending_files.is_empty() {
            return Ok(TdCacheLimit::Deferred);
        }
        self.authority(state.live)?;
        let response = query(
            state.live,
            documents::optimize_storage(size, TD_CACHE_IMMUNITY_SECONDS),
        )
        .await?;
        Ok(TdCacheLimit::Applied {
            size_bytes: storage_size(response.payload()),
        })
    }

    /// Aggregate size of TDLib's own files, for the disk usage view.
    pub async fn tdlib_cache_bytes(&self) -> Result<Option<u64>, RemoteError> {
        let mut state = self.state.lock().await;
        let response = query(state.live, documents::storage_statistics()).await?;
        Ok(storage_size(response.payload()))
    }
}

/// A confirmed message of the vault channel as a remote observation:
/// document caption and size, or an empty caption for other content.
/// Pending (unsent) messages are never reported.
fn remote_message(value: &Value, chat: ChatId) -> Option<RemoteMessage> {
    if value["@type"] != "message"
        || value["chat_id"].as_i64() != Some(chat.get())
        || !value["sending_state"].is_null()
    {
        return None;
    }
    let id = MessageId::new(value["id"].as_i64()?)?;
    let (caption, size) = if value["content"]["@type"] == "messageDocument" {
        (
            value["content"]["caption"]["text"].as_str()?.to_owned(),
            value["content"]["document"]["document"]["size"].as_u64()?,
        )
    } else {
        (String::new(), 0)
    };
    Some(RemoteMessage {
        locator: RemoteLocator {
            chat_id: chat,
            message_id: id,
        },
        caption,
        size,
    })
}

impl TdDocuments<'_> {
    /// One attempt of `download_document`.
    async fn copy_document(
        &self,
        state: &mut State<'_>,
        locator: RemoteLocator,
        staging: PathBuf,
        max_bytes: u64,
    ) -> Result<(), RemoteError> {
        self.ours(locator.chat_id)?;
        self.authority(state.live)?;
        let data = self.message(state.live, locator).await?;
        // Lost and back during the request: nothing more is asked before the
        // channel is verified again.
        self.authority(state.live)?;
        let file = &data["content"]["document"]["document"];
        if data["@type"] != "message"
            || data["id"].as_i64() != Some(locator.message_id.get())
            || data["chat_id"].as_i64() != Some(locator.chat_id.get())
            || data["content"]["@type"] != "messageDocument"
            || file["@type"] != "file"
        {
            return Err(RemoteError::Missing);
        }
        let size = file["size"].as_u64().ok_or(RemoteError::Missing)?;
        if size > max_bytes {
            return Err(RemoteError::Budget);
        }
        let file_id = file["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)
            .ok_or(RemoteError::Unavailable)?;
        let held = hold_upload_copy(state.live, file_id, &self.staging).await?;
        let result = async {
            let source = download_cached(state.live, file_id, size, 0, self.wait).await?;
            self.authority(state.live)?;
            let copy = tokio::task::spawn_blocking(move || link_or_copy(&source, &staging));
            state
                .live
                .wait_for_input(copy)
                .await
                .map_err(|_| RemoteError::Unavailable)?
                .map_err(|_| RemoteError::Unavailable)?
                .map_err(|_| RemoteError::Unavailable)
        }
        .await;
        settle_hold(held, &self.staging, &result);
        // After an error too, TDLib may be going on with it.
        let going = result.is_err().then_some(file_id);
        state.live.set_fetching(locator, going);
        if result.is_ok() && self.keep_copies {
            state.live.set_kept(locator, file_id);
        } else if result.is_ok() {
            // The bytes now live in GramVault's cache: drop TDLib's copy.
            release_tdlib_copy(state.live, file_id).await;
        }
        result
    }

    fn ours(&self, chat: ChatId) -> Result<(), RemoteError> {
        if chat.get() == self.destination.selection().chat_id {
            Ok(())
        } else {
            Err(RemoteError::Denied)
        }
    }

    /// getMessage with "not found" reported as Missing, not as transient.
    async fn message(
        &self,
        live: &mut LiveSession,
        locator: RemoteLocator,
    ) -> Result<Value, RemoteError> {
        let request = Request::new(json!({"@type":"getMessage","chat_id":locator.chat_id.get(),"message_id":locator.message_id.get()}))
            .map_err(|_| RemoteError::Unavailable)?;
        match live.perform(request).await {
            Ok(response) => Ok(response.payload().clone()),
            Err(LiveError::Telegram(Error::TdLib {
                class: ErrorClass::Permission | ErrorClass::Authentication,
                ..
            })) => Err(RemoteError::Denied),
            Err(LiveError::Telegram(Error::TdLib {
                class: ErrorClass::Parameters,
                ..
            })) => Err(RemoteError::Missing),
            Err(_) => Err(RemoteError::Unavailable),
        }
    }

    /// Deletes a data document of purged content from the channel, for
    /// everyone. The message is read first and deleted only when it is a
    /// confirmed data document of this vault with the expected size; true
    /// when it was deleted, false when it is gone or not ours (left alone).
    pub async fn delete_data(
        &self,
        locator: RemoteLocator,
        size: u64,
    ) -> Result<bool, RemoteError> {
        self.ours(locator.chat_id)?;
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        let value = match self.message(state.live, locator).await {
            Ok(value) => value,
            Err(RemoteError::Missing) => return Ok(false),
            Err(error) => return Err(error),
        };
        let ours = remote_message(&value, locator.chat_id).is_some_and(|message| {
            message.locator == locator
                && message.size == size
                && matches!(
                    self.marker(locator.chat_id, &message.caption),
                    Some(Marker::Data { .. } | Marker::DataPart { .. })
                )
        });
        if !ours {
            return Ok(false);
        }
        let id = locator.message_id.get();
        state.live.expect_deletion(&[id]);
        query(
            state.live,
            json!({"@type":"deleteMessages","chat_id":locator.chat_id.get(),"message_ids":[id],"revoke":true}),
        )
        .await?;
        crate::debug_marks::mark("data_deleted", id);
        Ok(true)
    }
}

/// A download of `TdDocuments::download_batch` that TDLib is running.
struct Running {
    index: usize,
    file: i32,
    size: u64,
    staging: PathBuf,
    held: Option<HeldCopy>,
    downloaded: u64,
    deadline: Instant,
}

impl TdDocuments<'_> {
    /// Checks a document of this vault and asks TDLib to download it,
    /// without waiting: its file id, its size and our own copy moved aside.
    async fn start_download(
        &self,
        live: &mut LiveSession,
        locator: RemoteLocator,
        max_bytes: u64,
    ) -> Result<(i32, u64, Option<HeldCopy>), RemoteError> {
        self.ours(locator.chat_id)?;
        let data = self.message(live, locator).await?;
        let file = &data["content"]["document"]["document"];
        if data["@type"] != "message"
            || data["id"].as_i64() != Some(locator.message_id.get())
            || data["chat_id"].as_i64() != Some(locator.chat_id.get())
            || data["content"]["@type"] != "messageDocument"
            || file["@type"] != "file"
        {
            return Err(RemoteError::Missing);
        }
        let size = file["size"].as_u64().ok_or(RemoteError::Missing)?;
        if size > max_bytes {
            return Err(RemoteError::Budget);
        }
        let file_id = file["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)
            .ok_or(RemoteError::Unavailable)?;
        if leases::taken(file) {
            return Err(RemoteError::InProgress);
        }
        let held = hold_upload_copy(live, file_id, &self.staging).await?;
        let started = query(live, json!({"@type":"downloadFile","file_id":file_id,"priority":1,"offset":0,"limit":0,"synchronous":false})).await;
        if let Err(error) = started {
            settle_hold(held, &self.staging, &Err::<(), _>(error));
            return Err(error);
        }
        Ok((file_id, size, held))
    }

    /// Copies a finished TDLib file to the caller's exclusive staging path.
    async fn copy_out(
        &self,
        live: &mut LiveSession,
        source: PathBuf,
        staging: PathBuf,
    ) -> Result<(), RemoteError> {
        self.authority(live)?;
        let copy = tokio::task::spawn_blocking(move || copy_new(&source, &staging));
        live.wait_for_input(copy)
            .await
            .map_err(|_| RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)
    }

    /// Several documents under one hold of the session (#65): every
    /// download starts first, then all of them are checked on each round,
    /// so TDLib fetches them together. One result per item, in order; each
    /// is the same as `download_document` would give.
    async fn download_batch(
        &self,
        items: Vec<(RemoteLocator, PathBuf)>,
        max_bytes: u64,
    ) -> Vec<Result<(), RemoteError>> {
        let mut results = vec![Err(RemoteError::Unavailable); items.len()];
        let mut state = self.state.lock().await;
        if let Err(error) = self.authority(state.live) {
            return vec![Err(error); items.len()];
        }
        let mut running = Vec::new();
        for (index, (locator, staging)) in items.into_iter().enumerate() {
            match self.start_download(state.live, locator, max_bytes).await {
                Ok((file, size, held)) => running.push(Running {
                    index,
                    file,
                    size,
                    staging,
                    held,
                    downloaded: 0,
                    deadline: Instant::now() + DOWNLOAD_STALL,
                }),
                Err(error) => results[index] = Err(error),
            }
        }
        while !running.is_empty() {
            let mut waiting = Vec::new();
            for mut item in running {
                let outcome = match fetch_state(state.live, item.file, item.size).await {
                    Ok(Fetch::Done(source)) => Some(
                        self.copy_out(state.live, source, item.staging.clone())
                            .await,
                    ),
                    Ok(Fetch::Running(downloaded)) => {
                        // Give up only when nothing arrives for a while.
                        if downloaded > item.downloaded {
                            item.downloaded = downloaded;
                            item.deadline = Instant::now() + DOWNLOAD_STALL;
                        }
                        (Instant::now() >= item.deadline).then_some(Err(RemoteError::Unavailable))
                    }
                    Err(error) => Some(Err(error)),
                };
                match outcome {
                    Some(result) => {
                        settle_hold(item.held, &self.staging, &result);
                        // The verified bytes now live with the caller: drop TDLib's copy.
                        if result.is_ok() {
                            release_tdlib_copy(state.live, item.file).await;
                        }
                        results[item.index] = result;
                    }
                    None => waiting.push(item),
                }
            }
            running = waiting;
            if running.is_empty() {
                break;
            }
            // Control documents are a few hundred bytes: check often, the
            // checks are local to TDLib and do not touch the network.
            let paused = state
                .live
                .wait_for_input(tokio::time::sleep(BATCH_CHECK))
                .await;
            if paused.is_err() {
                for item in running.drain(..) {
                    let result = Err(RemoteError::Unavailable);
                    settle_hold(item.held, &self.staging, &result);
                    results[item.index] = result;
                }
            }
        }
        results
    }
}

impl RemoteBackend for TdDocuments<'_> {
    async fn send_document(&self, document: Document) -> SendOutcome {
        self.send(document).await
    }

    async fn fetch_message(&self, locator: RemoteLocator) -> Result<RemoteMessage, RemoteError> {
        self.ours(locator.chat_id)?;
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        let value = self.message(state.live, locator).await?;
        remote_message(&value, locator.chat_id)
            .filter(|m| m.locator == locator)
            .ok_or(RemoteError::Missing)
    }

    /// getChatHistory includes `before` itself (offset 0): the page may
    /// repeat the cursor message, which the scanner drops as overlap and
    /// reports as no progress if nothing older came back.
    async fn history_page(
        &self,
        chat: ChatId,
        before: Option<MessageId>,
        limit: u16,
    ) -> Result<Vec<RemoteMessage>, RemoteError> {
        self.ours(chat)?;
        let limit = limit.clamp(1, 100);
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        let page = query(
            state.live,
            json!({"@type":"getChatHistory","chat_id":chat.get(),"from_message_id":before.map_or(0, MessageId::get),"offset":0,"limit":limit,"only_local":false}),
        )
        .await?;
        let payload = page.payload();
        let items = payload["messages"]
            .as_array()
            .filter(|items| payload["@type"] == "messages" && items.len() <= 100)
            .ok_or(RemoteError::Unavailable)?;
        Ok(items
            .iter()
            .filter_map(|item| remote_message(item, chat))
            .take(usize::from(limit))
            .collect())
    }

    /// Re-reads the message for a fresh file reference, lets TDLib download
    /// into its own directory and copies those bytes to an exclusive staging
    /// file. The caller verifies size and SHA-256 before any use.
    async fn download_document(
        &self,
        locator: RemoteLocator,
        staging: PathBuf,
        max_bytes: u64,
    ) -> Result<(), RemoteError> {
        let mut state = self.state.lock().await;
        let result = self
            .copy_document(&mut state, locator, staging, max_bytes)
            .await;
        // A connection lost or changed meanwhile says nothing of this copy.
        // Whoever does not wait asks again, once the channel is verified anew.
        if !self.wait
            && matches!(result, Err(RemoteError::Unavailable | RemoteError::Denied))
            && (state.live.session())
                .validate_destination(self.destination)
                .is_err()
        {
            return Err(RemoteError::InProgress);
        }
        result
    }

    async fn release_document(&self, locator: RemoteLocator) {
        let mut state = self.state.lock().await;
        if let Some(file) = state.live.take_kept(locator) {
            release_tdlib_copy(state.live, file).await;
        }
    }

    /// By media type, which TDLib always asks the server; a message it has in
    /// its own database, or a text search, would not tell of a deletion or of
    /// a new document (tried on a real channel, #124).
    async fn document_positions(
        &self,
        chat: ChatId,
        newest: Option<MessageId>,
        limit: u16,
    ) -> Result<DocumentPositions, RemoteError> {
        self.ours(chat)?;
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        // The message named is left out: ask from the one after it.
        let from = newest
            .and_then(|id| id.get().checked_add(1 << 20))
            .map_or(NEWEST_MESSAGE, |id| id.min(NEWEST_MESSAGE));
        let found = query(
            state.live,
            json!({"@type":"getChatSparseMessagePositions","chat_id":chat.get(),"filter":{"@type":"searchMessagesFilterDocument"},"from_message_id":from,"limit":limit.clamp(50, 2000),"saved_messages_topic_id":0}),
        )
        .await?;
        positions(found.payload()).ok_or(RemoteError::Unavailable)
    }

    /// Compares TDLib's own file, so a large document is on the disk once.
    async fn verify_document(
        &self,
        request: VerifyRequest,
        _work: &Path,
    ) -> Result<bool, RemoteError> {
        let locator = request.locator;
        self.ours(locator.chat_id)?;
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        let data = self.message(state.live, locator).await?;
        let file = &data["content"]["document"]["document"];
        if data["id"].as_i64() != Some(locator.message_id.get())
            || data["chat_id"].as_i64() != Some(locator.chat_id.get())
        {
            return Err(RemoteError::Missing);
        }
        // Something else in its place, or cut short.
        if data["content"]["@type"] != "messageDocument"
            || file["size"].as_u64() != Some(request.size)
        {
            abandon_check(state.live, &self.staging, false).await;
            return Ok(false);
        }
        let file_id = file["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)
            .ok_or(RemoteError::Unavailable)?;
        let begun = (state.live.checked.as_mut())
            .filter(|checked| checked.document == locator && checked.file == file_id);
        let comparing = match begun {
            Some(checked) => {
                if (checked.comparing.as_ref()).is_some_and(|going| !going.is_finished()) {
                    return Err(RemoteError::InProgress);
                }
                checked.comparing.take()
            }
            None => {
                // The one before, if it was not given up.
                abandon_check(state.live, &self.staging, false).await;
                if leases::taken(file) {
                    return Err(RemoteError::InProgress);
                }
                // What is here already says nothing of the channel, unless the
                // user is downloading it: then it is theirs.
                if state.live.is_fetching(locator) || !release_tdlib_copy(state.live, file_id).await
                {
                    return Err(RemoteError::Unavailable);
                }
                state.live.checked = Some(Checked {
                    document: locator,
                    file: file_id,
                    comparing: None,
                });
                None
            }
        };
        let name = file["remote"]["unique_id"].as_str().map(str::to_owned);
        state.live.set_download_aside(name);
        let small = request.size <= SMALL_CHECKED;
        let comparing = match comparing {
            Some(done) => done,
            None => {
                let held = hold_upload_copy(state.live, file_id, &self.staging).await?;
                let mut looks = if small { 10 } else { 1 };
                let path = loop {
                    looks -= 1;
                    match download_cached(state.live, file_id, request.size, 0, false).await {
                        Err(RemoteError::InProgress) if looks > 0 => {
                            let pause = tokio::time::sleep(BATCH_CHECK);
                            if state.live.wait_for_input(pause).await.is_err() {
                                break Err(RemoteError::Unavailable);
                            }
                        }
                        other => break other,
                    }
                };
                settle_hold(held, &self.staging, &path);
                let path = path?;
                let (size, hash) = (request.size, request.sha256);
                tokio::task::spawn_blocking(move || same_content(&path, size, hash))
            }
        };
        // Gigabytes take a while: the commands do not wait for them.
        if !small && !comparing.is_finished() {
            if let Some(checked) = state.live.checked.as_mut() {
                checked.comparing = Some(comparing);
            }
            return Err(RemoteError::InProgress);
        }
        let result = state
            .live
            .wait_for_input(comparing)
            .await
            .map_err(|_| RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)?;
        abandon_check(state.live, &self.staging, false).await;
        Ok(result)
    }

    async fn abandon_verify(&self) {
        let mut state = self.state.lock().await;
        abandon_check(state.live, &self.staging, false).await;
    }

    async fn download_documents(
        &self,
        items: Vec<(RemoteLocator, PathBuf)>,
        max_bytes: u64,
    ) -> Vec<Result<(), RemoteError>> {
        if self.wait {
            return self.download_batch(items, max_bytes).await;
        }
        // Without waiting each call only starts or checks one download.
        let mut results = Vec::with_capacity(items.len());
        for (locator, staging) in items {
            results.push(self.download_document(locator, staging, max_bytes).await);
        }
        results
    }

    /// TDLib pushes updates to the LiveSession; there is no replayable log
    /// to read by offset here. Recovery relies on history scans instead.
    async fn observe_updates(
        &self,
        _offset: usize,
        _limit: u16,
    ) -> Result<Vec<RemoteUpdate>, RemoteError> {
        Ok(Vec::new())
    }

    /// Stops a send TDLib has not completed: the local message is removed
    /// only while TDLib still reports it as pending, which also stops the
    /// file upload. A message already on the channel (or no longer known)
    /// is never touched and stays to be reconciled from the history.
    /// The bar counts the whole file in parts (#87), not only TDLib's part.
    async fn download_frame(&self, frame: Option<crate::transfer_progress::Frame>) {
        let mut state = self.state.lock().await;
        state.live.set_download_frame(frame);
    }

    async fn delete_checkpoint_document(
        &self,
        locator: RemoteLocator,
        checkpoint: gramvault_protocol::scalars::WireId,
        part: Option<u64>,
    ) -> Result<bool, RemoteError> {
        self.ours(locator.chat_id)?;
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        let value = match self.message(state.live, locator).await {
            Ok(value) => value,
            Err(RemoteError::Missing) => return Ok(false),
            Err(error) => return Err(error),
        };
        let expected = remote_message(&value, locator.chat_id).is_some_and(|message| {
            message.locator == locator
                && match (self.marker(locator.chat_id, &message.caption), part) {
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
                }
        });
        if !expected {
            return Ok(false);
        }
        let id = locator.message_id.get();
        state.live.expect_deletion(&[id]);
        query(
            state.live,
            json!({"@type":"deleteMessages","chat_id":locator.chat_id.get(),"message_ids":[id],"revoke":true}),
        )
        .await?;
        crate::debug_marks::mark("checkpoint_document_deleted", id);
        Ok(true)
    }

    async fn cancel(
        &self,
        chat: ChatId,
        temporary_message_id: i64,
        caption: &str,
    ) -> Result<bool, RemoteError> {
        self.ours(chat)?;
        let mut state = self.state.lock().await;
        self.authority(state.live)?;
        let found = if temporary_message_id == 0 {
            None
        } else {
            let request = Request::new(json!({"@type":"getMessage","chat_id":chat.get(),"message_id":temporary_message_id}))
                .map_err(|_| RemoteError::Unavailable)?;
            match state.live.perform(request).await {
                Ok(message) => Some(message),
                Err(LiveError::Telegram(Error::TdLib { code: 404, .. })) => None,
                Err(_) => return Err(RemoteError::Unavailable),
            }
        };
        let temporary_message_id = match found
            .as_ref()
            .and_then(|message| still_sending(message.payload(), chat, caption))
        {
            Some((id, true)) => id,
            Some((_, false)) => return Ok(false),
            // Sent and known by another id, or sent again by TDLib after a
            // restart, which gives new temporary ids.
            None => {
                let recent = query(
                    state.live,
                    json!({"@type":"getChatHistory","chat_id":chat.get(),"from_message_id":0,"offset":0,"limit":100,"only_local":true}),
                )
                .await?;
                // Never empty for an archive: TDLib does not know it yet.
                let sending = recent.payload()["messages"]
                    .as_array()
                    .filter(|messages| !messages.is_empty())
                    .ok_or(RemoteError::Unavailable)?
                    .iter()
                    .filter_map(|message| still_sending(message, chat, caption))
                    .find(|(_, sending)| *sending);
                match sending {
                    Some((id, _)) => id,
                    None => return Ok(false),
                }
            }
        };
        // An update that came with the answer may have revoked it.
        self.authority(state.live)?;
        state.live.expect_deletion(&[temporary_message_id]);
        query(
            state.live,
            json!({"@type":"deleteMessages","chat_id":chat.get(),"message_ids":[temporary_message_id],"revoke":false}),
        )
        .await?;
        state.pending_files.remove(&temporary_message_id);
        crate::debug_marks::mark("send_cancelled", temporary_message_id);
        Ok(true)
    }
}

/// TDLib's file is only a temporary source: copy it without following links
/// into a file that must not exist yet.
/// Folder holding the data document under its original name; removed with
/// the staged copy when the operation completes.
pub(crate) fn named_dir(staging: &Path, operation: impl std::fmt::Display) -> PathBuf {
    staging.join(format!("{operation}.named"))
}

/// Exposes the staged bytes under the original name, inside the staging
/// directory: a hard link when the file system allows it, a copy otherwise.
/// A retry replaces what a previous attempt left.
fn named_copy(
    staging: &Path,
    operation: impl std::fmt::Display,
    staged: &Path,
    name: &str,
) -> std::io::Result<PathBuf> {
    let dir = named_dir(staging, operation);
    match named_copy_in(&dir, staged, name) {
        // The one before is still open, as by a slow maker of its picture
        // (#121): this attempt takes a folder of its own.
        Err(error) if dir.is_dir() && error.kind() != std::io::ErrorKind::InvalidInput => (1..5)
            .find_map(|attempt| {
                named_copy_in(&dir.join(format!("again-{attempt}")), staged, name).ok()
            })
            .ok_or(error),
        result => result,
    }
}

fn named_copy_in(dir: &Path, staged: &Path, name: &str) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let target = dir.join(crate::folders::paths::windows_safe(name));
    if target.parent() != Some(dir) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.is_file() && !is_link(&meta) => fs::remove_file(&target)?,
        Ok(_) => return Err(std::io::ErrorKind::InvalidInput.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if fs::hard_link(staged, &target).is_err() {
        fs::copy(staged, &target)?;
    }
    Ok(target)
}

/// The file whose small picture (#121) goes with a document: the one sent,
/// under its own name, or the whole one it is the first part of. Telegram
/// could see the picture: none for an encrypted archive.
fn to_picture(
    encrypted: bool,
    part: bool,
    named: Option<PathBuf>,
    whole: Option<PathBuf>,
) -> Option<PathBuf> {
    match (encrypted, part) {
        (true, _) => None,
        // The user's own file, not a copy: a PDF is only drawn from a copy.
        (false, true) => whole.filter(|file| !crate::previews::is_pdf(file)),
        (false, false) => named,
    }
}

/// The id of a message and whether TDLib is still sending it; None unless it
/// is the document of this caption, which names its operation.
fn still_sending(message: &Value, chat: ChatId, caption: &str) -> Option<(i64, bool)> {
    let ours = message["@type"] == "message"
        && message["chat_id"].as_i64() == Some(chat.get())
        && message["content"]["@type"] == "messageDocument"
        && message["content"]["caption"]["text"] == caption;
    let sending = message["sending_state"]["@type"] == "messageSendingStatePending";
    message["id"]
        .as_i64()
        .filter(|_| ours)
        .map(|id| (id, sending))
}

/// Writes the small picture of a file (#121) beside its named copy, whose
/// folder is removed once the file is sent.
fn stage_picture(
    staging: &Path,
    operation: impl std::fmt::Display,
    jpeg: &[u8],
) -> std::io::Result<PathBuf> {
    // In a folder of its own: the named copy may have any name, but a photo
    // or a film always has an extension.
    let dir = named_dir(staging, operation).join("picture");
    fs::create_dir_all(&dir)?;
    if is_link(&fs::symlink_metadata(&dir)?) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let target = dir.join("picture.jpg");
    match fs::remove_file(&target) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)?;
    std::io::Write::write_all(&mut file, jpeg)?;
    Ok(target)
}

/// A second name for a file of TDLib, which never changes one it has whole:
/// no byte is copied, and either name can be deleted. A copy where the disk
/// knows no such names.
fn link_or_copy(source: &Path, target: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.is_file() && !is_link(&metadata) && fs::hard_link(source, target).is_ok() {
        return Ok(());
    }
    copy_new(source, target)
}

fn copy_new(source: &Path, target: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut input = fs::File::open(source)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    if let Err(error) = std::io::copy(&mut input, &mut output).and_then(|_| output.sync_all()) {
        drop(output);
        let _ = fs::remove_file(target);
        return Err(error);
    }
    Ok(())
}

enum Message {
    Final { id: MessageId, file: i32 },
    Pending { id: i64, file: i32 },
}

fn parse_message(
    value: &Value,
    chat: ChatId,
    caption: &str,
    expected_bytes: u64,
) -> Option<Message> {
    if value["@type"] != "message"
        || value["chat_id"].as_i64() != Some(chat.get())
        || value["is_outgoing"] != true
        || value["content"]["@type"] != "messageDocument"
        || value["content"]["caption"]["text"].as_str() != Some(caption)
    {
        return None;
    }
    let id = value["id"].as_i64().filter(|id| *id != 0)?;
    let file = &value["content"]["document"]["document"];
    let file_id = i32::try_from(file["id"].as_i64()?)
        .ok()
        .filter(|id| *id > 0)?;
    if file["@type"] != "file" {
        return None;
    }
    let sending = &value["sending_state"];
    if sending["@type"] == "messageSendingStatePending" {
        return Some(Message::Pending { id, file: file_id });
    }
    if !sending.is_null() || file["size"].as_u64() != Some(expected_bytes) {
        return None;
    }
    Some(Message::Final {
        id: MessageId::new(id)?,
        file: file_id,
    })
}

fn rejected(code: FailureCode) -> SendOutcome {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_millis().min((i64::MAX - 1000) as u128) as i64
        });
    SendOutcome::KnownFailure {
        retry_at_ms: ms + 1000,
        code,
    }
}

/// The staged file of a control document, whose name Telegram shows:
/// `event-<op>.json`, or `event-<op>.age` sealed in an encrypted archive
/// (#90), only random IDs either way.
pub(crate) fn control_name(kind: &str, id: &str, encrypted: bool) -> String {
    format!("{kind}-{id}.{}", if encrypted { "age" } else { "json" })
}

fn publish_control(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if path.exists() {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.is_file()
            && !is_link(&metadata)
            && metadata.len() == bytes.len() as u64
            && fs::read(path)? == bytes
        {
            return Ok(());
        }
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut temporary =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path)?;
    Ok(())
}

async fn query(live: &mut LiveSession, value: Value) -> Result<Response, RemoteError> {
    let request = Request::new(value).map_err(|_| RemoteError::Unavailable)?;
    live.perform(request).await.map_err(|error| match error {
        LiveError::Telegram(Error::TdLib {
            class: ErrorClass::Permission | ErrorClass::Authentication,
            ..
        }) => RemoteError::Denied,
        _ => RemoteError::Unavailable,
    })
}

/// A document up to this size is read back in about a second.
const SMALL_READ_BACK: u64 = 4 * 1024 * 1024;

fn waits_to_verify(wait: bool, wait_to_verify: bool, bytes: u64) -> bool {
    wait && (wait_to_verify || bytes <= SMALL_READ_BACK)
}

/// How a sent document is read back.
#[derive(Clone, Copy)]
struct ReadBack {
    wait: bool,
    /// By a channel check: a download that did not move while nobody looked
    /// (offline) is not a failure, the queue goes on with it.
    left_to_queue: bool,
}

async fn verify_remote(
    live: &mut LiveSession,
    file: i32,
    expected: &ExpectedDocument,
    staging: &Path,
    back: ReadBack,
) -> Result<(), RemoteError> {
    crate::debug_marks::mark("verify_remote", file);
    let held = hold_upload_copy(live, file, staging).await?;
    let result = async {
        let path = match download_cached(live, file, expected.bytes, 0, back.wait).await {
            Err(RemoteError::Unavailable) if back.left_to_queue => Err(RemoteError::InProgress),
            path => path,
        }?;
        let (bytes, hash) = (expected.bytes, expected.sha256);
        let verify = tokio::task::spawn_blocking(move || verify_download(&path, bytes, hash));
        live.wait_for_input(verify)
            .await
            .map_err(|_| RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)
    }
    .await;
    settle_hold(held, staging, &result);
    // The hash matched: the copy read back for the check is not needed.
    if result.is_ok() {
        release_tdlib_copy(live, file).await;
    }
    result
}

/// While TDLib is still fetching the remote document the staged copy stays
/// aside, or TDLib could fall back to it; once the attempt is over (success
/// or failure) every copy put aside is restored.
fn settle_hold<T>(held: Option<HeldCopy>, staging: &Path, result: &Result<T, RemoteError>) {
    if matches!(result, Err(RemoteError::InProgress)) {
        return;
    }
    if let Some(held) = held {
        held.restore();
    }
    restore_holds(staging);
}

/// Puts back every staged copy left aside by an earlier attempt.
pub(crate) fn restore_holds(staging: &Path) {
    let mut dirs = vec![staging.to_path_buf()];
    if let Ok(entries) = fs::read_dir(staging) {
        dirs.extend(
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir()),
        );
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if let Some(original) = name.strip_suffix(".verify-hold") {
                let original = dir.join(original);
                if !original.exists() {
                    let _ = fs::rename(&path, original);
                }
            }
        }
    }
}

/// Deletes TDLib's local copy of a file after its bytes were verified or
/// copied. Only a copy inside TDLib's own files directory is deleted, never
/// a staged copy or a user file; a failure only leaves the copy to the cache
/// limit. False when the copy may still be there.
pub(crate) async fn release_tdlib_copy(live: &mut LiveSession, file: i32) -> bool {
    // TDLib does it by itself: no connection is needed.
    let before = live.leave_when_offline(false);
    let released = release_local_copy(live, file).await;
    live.leave_when_offline(before);
    released
}

async fn release_local_copy(live: &mut LiveSession, file: i32) -> bool {
    let Ok(response) = query(live, json!({"@type":"getFile","file_id":file})).await else {
        return false;
    };
    // Somebody is reading it: they delete it when done.
    if leases::held(response.payload()) {
        return false;
    }
    let path = response.payload()["local"]["path"].as_str();
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        return true;
    };
    let path = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
    };
    let Ok(root) = live.files_directory().canonicalize() else {
        return false;
    };
    if !path.starts_with(root) {
        return true;
    }
    if query(live, documents::delete_file(file)).await.is_err() {
        return false;
    }
    // TDLib forgets the file even when the system refuses to delete it, for
    // instance while an antivirus reads it.
    match fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(event = "tdlib_copy_not_deleted", error = %error);
        }
        _ => {}
    }
    true
}

/// Has TDLib fetch many messages at once: asking then for each is quick.
pub(crate) async fn fetch_messages(live: &mut LiveSession, locators: &[RemoteLocator]) {
    let Some(first) = locators.first() else {
        return;
    };
    let ids: Vec<i64> = locators.iter().map(|one| one.message_id.get()).collect();
    let request = json!({"@type":"getMessages","chat_id":first.chat_id.get(),"message_ids":ids});
    let _ = query(live, request).await;
}

/// Leases the TDLib file of a data document for a reader.
///
/// TDLib may record as its complete copy a file of ours just uploaded, or one
/// deleted behind its back: it would call every byte present and then refuse
/// to read them. Asking for the download makes it look, and forget it. Tells
/// also whether it had to, as some bytes may have come.
pub(crate) async fn reader_file(
    live: &mut LiveSession,
    locator: RemoteLocator,
    size: u64,
    staging: &Path,
) -> Result<(i32, crate::transfers::FileLease, bool), RemoteError> {
    let mut begun = false;
    let file = mirror_file(live, locator, size).await?;
    let response = query(live, documents::get_file(file)).await?;
    let state = response.payload();
    let local = &state["local"];
    let queued = local["is_downloading_active"] == true;
    let id = state["remote"]["unique_id"].as_str().unwrap_or_default();
    if leases::held_by_reader(id) {
        return Err(RemoteError::InProgress);
    }
    if local["is_downloading_completed"] == true {
        let root = live
            .files_directory()
            .canonicalize()
            .map_err(|_| RemoteError::Unavailable)?;
        let usable = local["path"]
            .as_str()
            .and_then(|path| fs::canonicalize(path).ok())
            .is_some_and(|path| path.starts_with(root));
        if !usable {
            let staging = staging
                .canonicalize()
                .map_err(|_| RemoteError::Unavailable)?;
            let held = hold_upload_copy(live, file, &staging).await?;
            begun = true;
            let looked = query(live, documents::download_from(file, 0)).await;
            if let Some(held) = held {
                held.restore();
            }
            if looked?.payload()["local"]["is_downloading_completed"] == true {
                return Err(RemoteError::Unavailable);
            }
            // The reader says where to begin, and in which document.
            let _ = query(live, documents::cancel_download(file)).await;
        }
    }
    let lease = live.lease_file(id).ok_or(RemoteError::Unavailable)?;
    // The queue or Explorer had begun: what we add serves them too.
    if queued {
        lease.keep_copy();
    }
    Ok((file, lease, begun))
}

/// The end of a reader's use of `file` (#117): its download stops, and its
/// copy goes when nobody else is waiting for it. False when it may still be
/// there: whoever was waiting can also give up.
pub(crate) async fn close_reader_copy(live: &mut LiveSession, file: i32, unwanted: bool) -> bool {
    let _ = query(live, documents::cancel_download(file)).await;
    unwanted && release_tdlib_copy(live, file).await
}

/// Deletes the copies of `documents` kept for a work that is over, whatever
/// became of it.
pub(crate) async fn release_kept(
    live: &mut LiveSession,
    documents: impl IntoIterator<Item = RemoteLocator>,
) {
    for document in documents {
        if let Some(file) = live.take_kept(document) {
            release_tdlib_copy(live, file).await;
        }
    }
}

/// Ends the download of a document the queue gave up (#87), if TDLib was left
/// going on with it. The part it had fetched is deleted too, unless `shared`:
/// another path fetching the same document asks again, and goes on from there.
/// A `player` with the file open keeps what it needs, and deletes the copy when
/// it closes. Nothing here waits for the network.
pub(crate) async fn abandon_download(
    live: &mut LiveSession,
    locator: RemoteLocator,
    shared: bool,
    player: Option<&crate::stream::OpenStream>,
) {
    let kept = live.take_kept(locator);
    let Some(file) = live.take_fetching(locator).or(kept) else {
        return;
    };
    forget_stall(file);
    let Ok(state) = query(live, documents::get_file(file)).await else {
        tracing::warn!(event = "download_not_stopped");
        // Harmless to a player, which asks for it again.
        let _ = query(live, documents::cancel_download(file)).await;
        return;
    };
    if leases::held(state.payload()) {
        let name = state.payload()["remote"]["unique_id"].as_str();
        if let (Some(player), Some(name)) = (player, name) {
            player.give_up(name, file).await;
        }
        return;
    }
    let _ = query(live, documents::cancel_download(file)).await;
    if !shared {
        release_tdlib_copy(live, file).await;
    }
}

/// Stops the download of an archive check (#124). With `pause` what is here
/// stays, for when the check goes on. A document the user is downloading too,
/// or has open, is left to them.
pub(crate) async fn abandon_check(live: &mut LiveSession, staging: &Path, pause: bool) {
    live.set_download_aside(None);
    let Some((document, file)) = (live.checked.as_ref()).map(|now| (now.document, now.file)) else {
        return;
    };
    if !pause {
        live.checked = None;
        forget_stall(file);
    }
    if live.is_fetching(document) {
        return;
    }
    if let Ok(state) = query(live, documents::get_file(file)).await
        && leases::held(state.payload())
    {
        return;
    }
    let _ = query(live, documents::cancel_download(file)).await;
    if !pause {
        release_tdlib_copy(live, file).await;
        restore_holds(staging);
    }
}

/// Deletes what a reader left of a document when the app was stopped. A file
/// being downloaded now is somebody else's: asked again later, it is gone or
/// they have given it up.
pub(crate) async fn clear_reader_copy(
    live: &mut LiveSession,
    locator: RemoteLocator,
    size: u64,
) -> Result<(), RemoteError> {
    let file = mirror_file(live, locator, size).await?;
    let state = query(live, documents::get_file(file)).await?;
    if state.payload()["local"]["is_downloading_active"] == true {
        return Err(RemoteError::InProgress);
    }
    if release_tdlib_copy(live, file).await {
        Ok(())
    } else {
        Err(RemoteError::Unavailable)
    }
}

/// Our staging copy, moved aside while TDLib fetches the remote document.
struct HeldCopy {
    original: PathBuf,
    hold: PathBuf,
}

impl HeldCopy {
    fn restore(self) {
        // Best effort: the staged bytes are only needed for a resend.
        let _ = fs::rename(&self.hold, &self.original);
    }
}

/// After a send from this installation TDLib reports the uploaded staging
/// file as the document's completed local copy. Reading it would only check
/// our own bytes, and `download_cached` refuses paths outside TDLib's
/// directory. Move that copy aside so TDLib downloads the remote document.
async fn hold_upload_copy(
    live: &mut LiveSession,
    file: i32,
    staging: &Path,
) -> Result<Option<HeldCopy>, RemoteError> {
    let response = query(live, json!({"@type":"getFile","file_id":file})).await?;
    let local = &response.payload()["local"];
    if local["is_downloading_completed"] != true {
        return Ok(None);
    }
    let Some(path) = local["path"]
        .as_str()
        .and_then(|p| fs::canonicalize(p).ok())
    else {
        return Ok(None);
    };
    let root = live
        .files_directory()
        .canonicalize()
        .map_err(|_| RemoteError::Unavailable)?;
    if path.starts_with(&root) || !path.starts_with(staging) {
        return Ok(None);
    }
    let metadata = fs::symlink_metadata(&path).map_err(|_| RemoteError::Unavailable)?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(RemoteError::Unavailable);
    }
    // Its reader may have this very file open: it is not moved.
    if leases::taken(response.payload()) {
        return Err(RemoteError::InProgress);
    }
    let mut hold = path.clone().into_os_string();
    hold.push(".verify-hold");
    let hold = PathBuf::from(hold);
    fs::rename(&path, &hold).map_err(|_| RemoteError::Unavailable)?;
    Ok(Some(HeldCopy {
        original: path,
        hold,
    }))
}

/// Documents up to this size are waited for until Telegram confirms them.
const CONFIRM_WAIT_BYTES: u64 = 1024 * 1024;
/// How long a send waits for that confirmation before leaving it pending. A
/// command of the user ends the wait (see `LiveSession::hurry`): behind large
/// files a confirmation can take all of it.
const CONFIRM_WAIT: Duration = Duration::from_secs(10);

/// What became of a message being sent.
enum Sent {
    Confirmed(MessageId),
    Failed,
    Unknown,
}

/// Waits for `updateMessageSendSucceeded` of the temporary message
/// `temporary`; gives the final message id when it matches the document.
async fn await_send(
    live: &mut LiveSession,
    chat: ChatId,
    caption: &str,
    size: u64,
    temporary: i64,
) -> Sent {
    let mut sent = Sent::Unknown;
    let mut hurry = live.hurry().subscribe();
    let wait = live.observe_until(CONFIRM_WAIT, |update| match update["@type"].as_str() {
        Some("updateMessageSendSucceeded")
            if update["old_message_id"].as_i64() == Some(temporary) =>
        {
            if let Some(Message::Final { id, .. }) =
                parse_message(&update["message"], chat, caption, size)
            {
                sent = Sent::Confirmed(id);
            }
            true
        }
        Some("updateMessageSendFailed") if update["old_message_id"].as_i64() == Some(temporary) => {
            sent = Sent::Failed;
            true
        }
        _ => false,
    });
    tokio::select! {
        biased;
        _ = wait => {}
        _ = hurry.wait_for(|hurried| *hurried) => {}
    }
    sent
}

/// Sends a document, and with `wait` waits a little for its confirmation.
async fn deliver(
    state: &mut State<'_>,
    content: Value,
    (chat_id, caption): (ChatId, &str),
    size: u64,
    wait: bool,
) -> Delivered {
    let Ok(request) = Request::new(content) else {
        return Delivered::Refused;
    };
    let mut early = None;
    let mut conflict = false;
    // It can come with the answer, before anyone waits for it.
    let mut failed = None;
    let result = state
        .live
        .perform_observing(request, |update| {
            let Some(old) = update["old_message_id"].as_i64().filter(|id| *id != 0) else {
                return;
            };
            match update["@type"].as_str() {
                Some("updateMessageSendSucceeded") => {}
                Some("updateMessageSendFailed") => {
                    failed = Some(old);
                    return;
                }
                _ => return,
            }
            if let Some(Message::Final { id, .. }) =
                parse_message(&update["message"], chat_id, caption, size)
            {
                if early.is_some_and(|receipt| receipt != (old, id)) {
                    conflict = true;
                }
                early = Some((old, id));
            }
        })
        .await;
    crate::debug_marks::mark("send_answered", result.is_ok());
    if conflict {
        return Delivered::Outcome(SendOutcome::Ambiguous);
    }
    let confirmed = |message_id| {
        SendOutcome::Confirmed(RemoteLocator {
            chat_id,
            message_id,
        })
    };
    Delivered::Outcome(match result {
        Ok(response) => match parse_message(response.payload(), chat_id, caption, size) {
            Some(Message::Final { id, .. }) if early.is_none_or(|(_, final_id)| id == final_id) => {
                confirmed(id)
            }
            Some(Message::Pending { id, file }) => match early {
                Some((old, final_id)) if old == id => confirmed(final_id),
                Some(_) => SendOutcome::Ambiguous,
                None if failed == Some(id) => return Delivered::Failed(id),
                None => {
                    if wait {
                        match await_send(state.live, chat_id, caption, size, id).await {
                            Sent::Confirmed(final_id) => {
                                return Delivered::Outcome(confirmed(final_id));
                            }
                            Sent::Failed => return Delivered::Failed(id),
                            Sent::Unknown => {}
                        }
                    }
                    if state.pending_files.len() >= 128 {
                        state.pending_files.pop_first();
                    }
                    state.pending_files.insert(id, file);
                    SendOutcome::Pending {
                        temporary_message_id: id,
                    }
                }
            },
            _ => SendOutcome::Ambiguous,
        },
        Err(_) if early.is_some() => confirmed(early.unwrap().1),
        Err(LiveError::Telegram(Error::TdLib {
            class: ErrorClass::Permission | ErrorClass::Authentication,
            ..
        })) => rejected(FailureCode::Permissions),
        Err(LiveError::Telegram(Error::TdLib {
            class: ErrorClass::Parameters,
            ..
        })) => return Delivered::Refused,
        Err(LiveError::Telegram(Error::Backpressure)) => rejected(FailureCode::Network),
        Err(_) => SendOutcome::Ambiguous,
    })
}

/// A download is abandoned after this long without new bytes.
const DOWNLOAD_STALL: Duration = Duration::from_secs(120);

/// Newer than any message of a channel, and still a valid message id.
const NEWEST_MESSAGE: i64 = 9_007_198_180_999_168;

/// A document this small is waited for a moment when a check compares it.
const SMALL_CHECKED: u64 = 1024 * 1024;

/// The documents of a `messagePositions`, newest first as TDLib gives them.
fn positions(value: &Value) -> Option<DocumentPositions> {
    if value["@type"] != "messagePositions" {
        return None;
    }
    let messages: Vec<MessageId> = value["positions"]
        .as_array()?
        .iter()
        .map(|item| item["message_id"].as_i64().and_then(MessageId::new))
        .collect::<Option<_>>()?;
    let total = value["total_count"].as_u64()?;
    if messages.windows(2).any(|pair| pair[0] <= pair[1]) || messages.len() as u64 > total {
        return None;
    }
    Some(DocumentPositions { total, messages })
}

/// How often `download_batch` asks TDLib about its downloads.
const BATCH_CHECK: Duration = Duration::from_millis(50);

/// Last progress seen per file for downloads checked without waiting.
static PROGRESS: std::sync::Mutex<BTreeMap<i32, (u64, Instant)>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Records `downloaded` for `file`; true (and forgotten) once no byte
/// has arrived for `DOWNLOAD_STALL`.
fn stalled(file: i32, downloaded: u64, now: Instant) -> bool {
    let Ok(mut progress) = PROGRESS.lock() else {
        return false;
    };
    let seen = progress.entry(file).or_insert((downloaded, now));
    if downloaded > seen.0 {
        *seen = (downloaded, now);
    }
    let stalled = now.duration_since(seen.1) >= DOWNLOAD_STALL;
    if stalled {
        progress.remove(&file);
    }
    stalled
}

pub(crate) fn forget_stall(file: i32) {
    if let Ok(mut progress) = PROGRESS.lock() {
        progress.remove(&file);
    }
}

/// What TDLib reports about a download it is running.
enum Fetch {
    /// The whole file, inside TDLib's own files directory.
    Done(PathBuf),
    /// Still downloading: the bytes it has so far.
    Running(u64),
}

/// Reads the state of TDLib's download of `file`, which must have `bytes`.
async fn fetch_state(live: &mut LiveSession, file: i32, bytes: u64) -> Result<Fetch, RemoteError> {
    let response = query(live, json!({"@type":"getFile","file_id":file})).await?;
    let data = response.payload();
    if data["@type"] != "file"
        || data["id"].as_i64() != Some(i64::from(file))
        || data["size"].as_u64() != Some(bytes)
    {
        return Err(RemoteError::Unavailable);
    }
    if data["local"]["is_downloading_completed"] == true {
        let path = data["local"]["path"]
            .as_str()
            .ok_or(RemoteError::Unavailable)?;
        let path = fs::canonicalize(path).map_err(|_| RemoteError::Unavailable)?;
        let root = live
            .files_directory()
            .canonicalize()
            .map_err(|_| RemoteError::Unavailable)?;
        forget_stall(file);
        if !path.starts_with(root) {
            return Err(RemoteError::Unavailable);
        }
        return Ok(Fetch::Done(path));
    }
    Ok(Fetch::Running(
        data["local"]["downloaded_size"].as_u64().unwrap_or(0),
    ))
}

pub(crate) async fn download_cached(
    live: &mut LiveSession,
    file: i32,
    bytes: u64,
    limit: u64,
    wait: bool,
) -> Result<PathBuf, RemoteError> {
    // A request of ours would replace the range a leased file's holder reads:
    // what is already whole can be used, the rest is asked again later,
    // without holding the session meanwhile.
    if leases::any() {
        let data = query(live, json!({"@type":"getFile","file_id":file})).await?;
        if leases::taken(data.payload()) {
            forget_stall(file);
            return match fetch_state(live, file, bytes).await? {
                Fetch::Done(path) => Ok(path),
                Fetch::Running(_) => Err(RemoteError::InProgress),
            };
        }
    }
    query(live, json!({"@type":"downloadFile","file_id":file,"priority":1,"offset":0,"limit":limit,"synchronous":false})).await?;
    // Large files take minutes: give up only when nothing arrives for a while.
    let mut deadline = Instant::now() + DOWNLOAD_STALL;
    let mut downloaded = 0_u64;
    loop {
        let now_downloaded = match fetch_state(live, file, bytes).await? {
            Fetch::Done(path) => return Ok(path),
            Fetch::Running(now_downloaded) => now_downloaded,
        };
        // Non-waiting mode: TDLib keeps downloading, the caller asks again.
        if !wait {
            return if stalled(file, now_downloaded, Instant::now()) {
                Err(RemoteError::Unavailable)
            } else {
                Err(RemoteError::InProgress)
            };
        }
        if now_downloaded > downloaded {
            downloaded = now_downloaded;
            deadline = Instant::now() + DOWNLOAD_STALL;
        }
        if Instant::now() >= deadline {
            return Err(RemoteError::Unavailable);
        }
        live.wait_for_input(tokio::time::sleep(Duration::from_millis(250)))
            .await
            .map_err(|_| RemoteError::Unavailable)?;
    }
}

/// A step of a read-only download for the File Explorer mirror (#52).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MirrorStep {
    /// TDLib is still fetching: how many bytes it has so far.
    Running { downloaded: u64 },
    /// The whole file was copied to the staging path.
    Done,
}

/// The TDLib file of a data document in any channel of the signed-in
/// account, for the mirror (#52). Unlike [`TdDocuments`] it is not bound to
/// the open archive: nothing is trusted beyond the size and SHA-256 the
/// catalog recorded, which the caller checks on the copy.
pub(crate) async fn mirror_file(
    live: &mut LiveSession,
    locator: RemoteLocator,
    size: u64,
) -> Result<i32, RemoteError> {
    let request = Request::new(json!({"@type":"getMessage","chat_id":locator.chat_id.get(),"message_id":locator.message_id.get()}))
        .map_err(|_| RemoteError::Unavailable)?;
    let data = match live.perform(request).await {
        Ok(response) => response.payload().clone(),
        Err(LiveError::Telegram(Error::TdLib {
            class: ErrorClass::Permission | ErrorClass::Authentication,
            ..
        })) => return Err(RemoteError::Denied),
        Err(LiveError::Telegram(Error::TdLib {
            class: ErrorClass::Parameters,
            ..
        })) => return Err(RemoteError::Missing),
        Err(_) => return Err(RemoteError::Unavailable),
    };
    let file = &data["content"]["document"]["document"];
    if data["@type"] != "message"
        || data["content"]["@type"] != "messageDocument"
        || file["@type"] != "file"
        || file["size"].as_u64() != Some(size)
    {
        return Err(RemoteError::Missing);
    }
    file["id"]
        .as_i64()
        .and_then(|id| i32::try_from(id).ok())
        .filter(|id| *id > 0)
        .ok_or(RemoteError::Unavailable)
}

/// Starts or checks the download of `file`; once TDLib has it all, copies it
/// to the new file `staging` and drops TDLib's copy, as `download_document`
/// does: with a file in parts (#87) the copies would otherwise pile up.
/// Never waits for the download itself.
pub(crate) async fn mirror_step(
    live: &mut LiveSession,
    file: i32,
    size: u64,
    staging: &Path,
) -> Result<MirrorStep, RemoteError> {
    match download_cached(live, file, size, 0, false).await {
        Ok(source) => {
            let target = staging.to_path_buf();
            let copy = tokio::task::spawn_blocking(move || link_or_copy(&source, &target));
            live.wait_for_input(copy)
                .await
                .map_err(|_| RemoteError::Unavailable)?
                .map_err(|_| RemoteError::Unavailable)?
                .map_err(|_| RemoteError::Unavailable)?;
            release_tdlib_copy(live, file).await;
            Ok(MirrorStep::Done)
        }
        Err(RemoteError::InProgress) => {
            let response = query(live, json!({"@type":"getFile","file_id":file})).await?;
            let downloaded = response.payload()["local"]["downloaded_size"]
                .as_u64()
                .unwrap_or(0);
            Ok(MirrorStep::Running { downloaded })
        }
        Err(error) => Err(error),
    }
}

/// Nobody waits for the mirror's download any more: TDLib stops it. Another
/// path fetching the same document asks again, and goes on from there.
pub(crate) async fn stop_mirror(live: &mut LiveSession, file: i32) {
    forget_stall(file);
    if let Ok(state) = query(live, documents::get_file(file)).await
        && !leases::held(state.payload())
    {
        let _ = query(live, documents::cancel_download(file)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows a name is not deleted while the file is open, unless it was
    /// opened to allow it.
    #[test]
    fn the_copy_of_tdlib_can_go_while_its_bytes_are_read() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (theirs, ours) = (root.join("theirs"), root.join("ours"));
        fs::write(&theirs, b"hello").unwrap();
        link_or_copy(&theirs, &ours).unwrap();
        let (mut file, _) = crate::transfers::open_staged(&ours).unwrap();
        fs::remove_file(&theirs).unwrap();
        assert!(!theirs.exists());
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"hello");
        assert!(link_or_copy(&ours, &ours).is_err(), "never over a file");
    }

    #[test]
    fn a_download_checked_without_waiting_stalls_only_without_new_bytes() {
        let start = Instant::now();
        let file = -7;
        assert!(!stalled(file, 0, start));
        assert!(!stalled(file, 10, start + DOWNLOAD_STALL));
        assert!(!stalled(
            file,
            10,
            start + DOWNLOAD_STALL + Duration::from_secs(1)
        ));
        assert!(stalled(file, 10, start + DOWNLOAD_STALL * 2));
        // Forgotten after the stall: a new attempt starts fresh.
        assert!(!stalled(file, 10, start + DOWNLOAD_STALL * 3));
        forget_stall(file);
    }

    #[test]
    fn positions_are_read_newest_first_or_not_at_all() {
        let answer = |total: u64, ids: &[i64]| {
            json!({"@type":"messagePositions","total_count":total,"positions":
                ids.iter().enumerate().map(|(i, id)| json!({"position":i,"message_id":id,"date":1})).collect::<Vec<_>>()})
        };
        let read = positions(&answer(5, &[30, 20, 10])).unwrap();
        assert_eq!((read.total, read.messages.len()), (5, 3));
        assert_eq!(read.messages[0].get(), 30);
        assert!(positions(&answer(5, &[10, 20])).is_none());
        assert!(positions(&answer(1, &[20, 10])).is_none());
        assert!(positions(&json!({"@type":"ok"})).is_none());
    }

    #[test]
    fn copies_put_aside_go_back_unless_the_original_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path();
        let named = staging.join("op.named");
        std::fs::create_dir_all(&named).unwrap();
        std::fs::write(staging.join("a.ready.verify-hold"), b"a").unwrap();
        std::fs::write(named.join("film.mkv.verify-hold"), b"b").unwrap();
        std::fs::write(staging.join("c.ready"), b"new").unwrap();
        std::fs::write(staging.join("c.ready.verify-hold"), b"old").unwrap();
        restore_holds(staging);
        assert_eq!(std::fs::read(staging.join("a.ready")).unwrap(), b"a");
        assert_eq!(std::fs::read(named.join("film.mkv")).unwrap(), b"b");
        assert_eq!(std::fs::read(staging.join("c.ready")).unwrap(), b"new");
        assert!(staging.join("c.ready.verify-hold").exists());
    }

    #[test]
    fn data_is_sent_under_its_original_name_and_cleaned_with_the_staged_copy() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let source = dir.path().join("relazione.pdf");
        std::fs::write(&source, b"%PDF bytes").unwrap();
        let stager = super::super::Stager::new(staging.clone(), 1 << 20, 0, 1 << 20).unwrap();
        let operation = gramvault_domain::OperationId::new_random();
        let staged = stager.prepare(operation, &source).unwrap();
        let root = staging.canonicalize().unwrap();

        // A Windows-invalid character is mapped, the bytes are the staged ones.
        let named = named_copy(&root, operation, &staged.path, "relazione: v2.pdf").unwrap();
        assert_eq!(named, named_dir(&root, operation).join("relazione_ v2.pdf"));
        assert_eq!(std::fs::read(&named).unwrap(), b"%PDF bytes");
        // A retry replaces the previous name instead of failing.
        assert_eq!(
            named_copy(&root, operation, &staged.path, "relazione: v2.pdf").unwrap(),
            named
        );
        // A name can never leave the operation's folder.
        let escaped = named_copy(&root, operation, &staged.path, "..").unwrap();
        assert_eq!(
            escaped.parent(),
            Some(named_dir(&root, operation).as_path())
        );

        // Its small picture (#121) goes with it, also when made twice.
        for jpeg in [b"first".as_slice(), b"second"] {
            let picture = stage_picture(&root, operation, jpeg).unwrap();
            assert!(picture.starts_with(named_dir(&root, operation)));
            assert_eq!(std::fs::read(&picture).unwrap(), jpeg);
        }
        assert_eq!(std::fs::read(&named).unwrap(), b"%PDF bytes");

        stager.remove_completed(operation, &staged.path).unwrap();
        assert!(!named_dir(&root, operation).exists());
        assert!(!staged.path.exists());
        assert_eq!(std::fs::read(&source).unwrap(), b"%PDF bytes");
    }

    /// A maker of the small picture that is late still holds the first copy.
    #[cfg(windows)]
    #[test]
    fn a_named_copy_still_open_does_not_stop_the_next_attempt() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("a.ready");
        std::fs::write(&staged, b"photo").unwrap();
        // A copy, as on a disk without hard links.
        let first = named_dir(dir.path(), "op").join("a.jpg");
        std::fs::create_dir_all(first.parent().unwrap()).unwrap();
        std::fs::write(&first, b"photo").unwrap();
        let open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&first)
            .unwrap();
        let named = named_copy(dir.path(), "op", &staged, "a.jpg").unwrap();
        assert_ne!(named, first);
        assert_eq!(named.file_name(), first.file_name());
        assert!(named.starts_with(named_dir(dir.path(), "op")));
        assert_eq!(std::fs::read(&named).unwrap(), b"photo");
        drop(open);
        assert_eq!(
            named_copy(dir.path(), "op", &staged, "a.jpg").unwrap(),
            first
        );
    }

    #[test]
    fn an_event_is_called_absent_only_past_the_one_before_it() {
        let message = |caption: &str, state: Value| {
            json!({"@type":"message","id":91,"sending_state":state,
                "content":{"@type":"messageDocument","caption":{"text":caption}}})
        };
        let sent = |caption| message(caption, Value::Null);
        let waiting = json!({"@type":"messageSendingStatePending"});
        let failed = json!({"@type":"messageSendingStateFailed"});
        let about = |item: Value, number| about_event(&item, "mine", 5, number);
        assert_eq!(about(sent("mine"), Some(5)), Some(false));
        assert_eq!(
            about(message("mine", waiting.clone()), Some(5)),
            Some(false)
        );
        assert_eq!(about(message("mine", failed), Some(5)), None);
        assert_eq!(about(sent("other"), Some(5)), Some(false), "number taken");
        assert_eq!(about(sent("other"), Some(6)), Some(false));
        assert_eq!(about(sent("earlier"), Some(4)), Some(true));
        assert_eq!(about(message("earlier", waiting), Some(4)), None);
        assert_eq!(about(sent("a file"), None), None);
    }

    #[test]
    fn only_the_send_of_the_same_document_is_stopped() {
        let chat = ChatId::new(-10042).unwrap();
        let message = |state: Value| {
            json!({"@type":"message","id":91,"chat_id":chat.get(),"sending_state":state,
                "content":{"@type":"messageDocument","caption":{"text":"GV1 DATA op=a"}}})
        };
        let pending = message(json!({"@type":"messageSendingStatePending"}));
        let asked = |message: &Value, caption| still_sending(message, chat, caption);
        assert_eq!(asked(&pending, "GV1 DATA op=a"), Some((91, true)));
        // After a restart the same id may belong to another upload.
        assert_eq!(asked(&pending, "GV1 DATA op=b"), None);
        for over in [Value::Null, json!({"@type":"messageSendingStateFailed"})] {
            assert_eq!(asked(&message(over), "GV1 DATA op=a"), Some((91, false)));
        }
        let mut elsewhere = pending;
        elsewhere["chat_id"] = json!(-10043);
        assert_eq!(asked(&elsewhere, "GV1 DATA op=a"), None);
    }

    #[test]
    fn nothing_of_an_encrypted_archive_becomes_a_picture() {
        let named = || Some(PathBuf::from("a.jpg"));
        let whole = || Some(PathBuf::from("film.mp4"));
        for part in [false, true] {
            assert_eq!(to_picture(true, part, named(), whole()), None);
        }
        assert_eq!(to_picture(false, false, named(), None), named());
        // A PDF is drawn from a copy, never from the file of the user.
        let paper = Some(PathBuf::from("atlas.pdf"));
        assert_eq!(to_picture(false, true, None, paper.clone()), None);
        assert_eq!(to_picture(false, false, paper.clone(), None), paper);
        assert_eq!(to_picture(false, true, named(), whole()), whole());
        // The other parts of a film.
        assert_eq!(to_picture(false, true, named(), None), None);
    }

    #[test]
    fn history_messages_become_observations_only_when_confirmed_in_our_chat() {
        let chat = ChatId::new(-10042).unwrap();
        let document = json!({"@type":"message","id":91,"chat_id":chat.get(),"sending_state":null,
            "content":{"@type":"messageDocument","caption":{"text":"GV1 BOOTSTRAP vault=x"},
                "document":{"document":{"@type":"file","id":7,"size":300}}}});
        let seen = remote_message(&document, chat).unwrap();
        assert_eq!(seen.locator.message_id.get(), 91);
        assert_eq!(
            (seen.caption.as_str(), seen.size),
            ("GV1 BOOTSTRAP vault=x", 300)
        );
        // Non-document content (e.g. the channel creation) is still observed.
        let service = json!({"@type":"message","id":1,"chat_id":chat.get(),"sending_state":null,
            "content":{"@type":"messageChatCreate"}});
        let created = remote_message(&service, chat).unwrap();
        assert_eq!((created.caption.as_str(), created.size), ("", 0));
        let mut pending = document.clone();
        pending["sending_state"] = json!({"@type":"messageSendingStatePending"});
        assert!(remote_message(&pending, chat).is_none());
        assert!(remote_message(&document, ChatId::new(-1).unwrap()).is_none());
    }

    #[test]
    fn only_explicit_storage_statistics_report_a_size() {
        assert_eq!(
            storage_size(&json!({"@type":"storageStatistics","size":4096,"count":2})),
            Some(4096)
        );
        assert_eq!(storage_size(&json!({"@type":"ok"})), None);
        assert_eq!(
            storage_size(&json!({"@type":"storageStatistics","size":-1})),
            None
        );
    }

    #[test]
    fn receipt_requires_exact_chat_caption_and_final_size() {
        let chat = ChatId::new(-10042).unwrap();
        let mut message = json!({"@type":"message","id":-17,"chat_id":chat.get(),"is_outgoing":true,
            "sending_state":{"@type":"messageSendingStatePending"},
            "content":{"@type":"messageDocument","caption":{"text":"test"},
                "document":{"document":{"@type":"file","id":7,"size":0}}}});
        assert!(matches!(
            parse_message(&message, chat, "test", 9),
            Some(Message::Pending { id: -17, file: 7 })
        ));
        message["id"] = json!(91);
        message["sending_state"] = Value::Null;
        assert!(parse_message(&message, chat, "test", 9).is_none());
        message["content"]["document"]["document"]["size"] = json!(9);
        assert!(matches!(
            parse_message(&message, chat, "test", 9),
            Some(Message::Final { file: 7, .. })
        ));
        assert!(parse_message(&message, chat, "different", 9).is_none());
        assert!(parse_message(&message, ChatId::new(-10043).unwrap(), "test", 9).is_none());
        message["is_outgoing"] = json!(false);
        assert!(parse_message(&message, chat, "test", 9).is_none());
    }
}

#[cfg(test)]
mod read_back_tests {
    use super::{SMALL_READ_BACK, waits_to_verify};

    #[test]
    fn a_channel_check_waits_only_for_small_documents() {
        // An event of a few hundred bytes resolves in the check itself.
        assert!(waits_to_verify(true, false, 600));
        assert!(!waits_to_verify(true, false, SMALL_READ_BACK + 1));
        // A command waits; the queue never does.
        assert!(waits_to_verify(true, true, u64::MAX));
        assert!(!waits_to_verify(false, true, 600));
    }
}
