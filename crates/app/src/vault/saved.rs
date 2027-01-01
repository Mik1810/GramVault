//! Files of the user's Saved Messages, or of a chat they chose (#144),
//! brought into the archive: downloaded
//! one at a time into a folder of ours, then uploaded through the queue as
//! any other file. The originals are never touched.
//!
//! What was chosen is on the disk before anything is downloaded, with every
//! identifier, in `config/saved-messages.json`: closing the app neither loses
//! nor repeats a file. Those of the chats are in `config/chat-imports.json`: a
//! GramVault that does not know of them would look for their numbers in the
//! Saved Messages, as each chat counts its messages on its own. The data folder is the account's and the archive's
//! own, so the notes of another are never read.
mod auto;

pub use auto::AutoSaved;

use super::{LiveVault, VaultError, notes::Notes};
use crate::{
    folders::{derived, numbered},
    live_session::{LiveError, LiveSession},
    remote::RemoteError,
    session::Connection,
    transfers::{MirrorStep, StagingError, UploadError, forget_stall, mirror_step, stop_mirror},
};
use gramvault_catalog::{
    CatalogError,
    outbox::{DataPlan, Intention, OperationState},
};
use gramvault_domain::{
    BlobId, DomainError, JobId, LogicalName, NodeId, NodeKind, OperationId, VersionId,
    commands::{Action, Command},
};
use gramvault_telegram::{
    requests::{Error, ErrorClass, Request},
    saved::{self, Listing, SavedFile, SavedKind, Wanted},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Files waiting to be uploaded, downloaded ahead of the one being sent: many
/// small ones, or a single large one. Their copies are on this PC until then.
const AHEAD_FILES: usize = 8;
const AHEAD_BYTES: u64 = 64 * 1024 * 1024;
/// How often a file that does not come is asked for, and the first wait.
const TRIES: u32 = 5;
const TRY_AGAIN: Duration = Duration::from_secs(5);
/// How often what is still being sent in a pause is asked to stop.
const STOP_AGAIN: Duration = Duration::from_secs(2);

/// A message with a file: `chat` is None for the Saved Messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Origin {
    pub chat: Option<i64>,
    pub message: i64,
}

/// What the user lets be read, each with a switch of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    SavedMessages,
    Chats,
}

impl Source {
    pub(crate) fn of(chat: Option<i64>) -> Self {
        match chat {
            None => Self::SavedMessages,
            Some(_) => Self::Chats,
        }
    }
}

/// The switches, None until the window tells them.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Allowed {
    pub(crate) saved: Option<bool>,
    pub(crate) chats: Option<bool>,
}

impl Allowed {
    pub(crate) fn of(self, source: Source) -> Option<bool> {
        match source {
            Source::SavedMessages => self.saved,
            Source::Chats => self.chats,
        }
    }
}

/// A file chosen in the window, with the name it gets.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedChoice {
    pub message: i64,
    pub name: LogicalName,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Waiting,
    /// In the queue of the uploads.
    Queued,
    Imported,
    Failed(String),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Item {
    /// Every identifier of the new file derives from it.
    id: JobId,
    message: i64,
    /// The chat it is in; None for the Saved Messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chat: Option<i64>,
    parent: NodeId,
    name: LogicalName,
    size: u64,
    state: State,
    /// Telegram copies it to the channel by itself, once its content is
    /// known here: there is nothing to upload.
    #[serde(default)]
    copied: bool,
    /// Found by itself, not chosen by the user.
    #[serde(default)]
    auto: bool,
}

impl Item {
    fn derive(&self, role: &[u8]) -> [u8; 16] {
        derived(self.id, role, "")
    }

    fn operation(&self) -> Result<OperationId, CatalogError> {
        Ok(OperationId::from_bytes(self.derive(b"op"))?)
    }

    fn node(&self) -> Result<NodeId, CatalogError> {
        Ok(NodeId::from_bytes(self.derive(b"node"))?)
    }

    fn active(&self) -> bool {
        matches!(self.state, State::Waiting | State::Queued)
    }

    fn origin(&self) -> Origin {
        Origin {
            chat: self.chat,
            message: self.message,
        }
    }

    fn source(&self) -> Source {
        Source::of(self.chat)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Noted {
    paused: bool,
    /// In the order they are imported.
    items: Vec<Item>,
    /// The messages imported so far, and the file each became.
    imported: BTreeMap<i64, NodeId>,
    /// Set while the new files are imported by themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto: Option<auto::Auto>,
    /// The same as `imported`, for each chat. In their own notes.
    #[serde(skip)]
    chats: BTreeMap<i64, BTreeMap<i64, NodeId>>,
}

impl Noted {
    fn imported(&self, origin: Origin) -> Option<NodeId> {
        let messages = match origin.chat {
            None => &self.imported,
            Some(chat) => self.chats.get(&chat)?,
        };
        messages.get(&origin.message).copied()
    }

    fn import(&mut self, origin: Origin, node: NodeId) {
        let messages = match origin.chat {
            None => &mut self.imported,
            Some(chat) => self.chats.entry(chat).or_default(),
        };
        messages.insert(origin.message, node);
    }
}

/// What is noted of the chats.
#[derive(Default, Serialize, Deserialize)]
struct ChatsNoted {
    paused: bool,
    items: Vec<Item>,
    imported: BTreeMap<i64, BTreeMap<i64, NodeId>>,
}

/// The file being downloaded.
struct Current {
    item: JobId,
    file: i32,
    size: u64,
    received: u64,
}

/// How the import is doing, for the state of the driver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedProgress {
    pub paused: bool,
    pub done: u64,
    pub total: u64,
    /// Bytes gone through, and those of all files. A file to upload counts
    /// half when it is on this PC and half when it is on the channel, so that
    /// they never go back.
    pub moved: u64,
    pub bytes: u64,
    /// Its uploads among the pending operations.
    pub queued: u64,
    /// The name of the file, when it is only one.
    pub name: Option<LogicalName>,
}

pub(crate) struct SavedImport {
    notes: Notes<Noted>,
    chat_notes: Notes<ChatsNoted>,
    noted: Noted,
    folder: PathBuf,
    current: Option<Current>,
    /// The chats TDLib knows in this session.
    known: HashSet<i64>,
    /// The list that the window is reading, and of which chat.
    listing: Option<(Option<i64>, Listing)>,
    tries: u32,
    not_before: Option<Instant>,
    /// The wait Telegram asked for: the user cannot shorten it.
    flood: Option<Instant>,
    /// The notes could not be read: they are not written over.
    unread: bool,
    losses: u64,
    /// Bytes downloaded or uploaded so far of each file, the most seen.
    moved: HashMap<JobId, (u64, u64)>,
    /// Its uploads that do not wait for the user.
    queued: usize,
    stop_at: Option<Instant>,
    /// Cancelled since the user turned off the reading of the Saved Messages,
    /// and of the chats.
    refused: [bool; 2],
    watch: auto::Watch,
}

/// What a step did.
#[derive(Default)]
pub(crate) struct SavedStep {
    /// The queue or the archive changed.
    pub(crate) changed: bool,
    /// All of it is over: what to tell the user.
    pub(crate) ended: Option<Value>,
}

/// Why a file did not come.
enum Refusal {
    Gone,
    /// To be asked again after a while, that Telegram may have said.
    Later(Option<Duration>),
}

impl SavedImport {
    fn save(&self) -> Result<(), VaultError> {
        if self.unread {
            return Err(VaultError::Io);
        }
        let mut noted = self.noted.clone();
        let (own, items) = (noted.items.into_iter()).partition(|item| item.chat.is_none());
        noted.items = own;
        let chats = ChatsNoted {
            paused: noted.paused,
            items,
            imported: std::mem::take(&mut noted.chats),
        };
        let empty = chats.items.is_empty() && chats.imported.is_empty();
        let change = |all: &mut Vec<_>| *all = if empty { Vec::new() } else { vec![chats] };
        let kept = self.chat_notes.change(change);
        kept.map_err(|_| VaultError::Io)?;
        let empty = noted.items.is_empty() && noted.imported.is_empty() && noted.auto.is_none();
        let change = |all: &mut Vec<Noted>| *all = if empty { Vec::new() } else { vec![noted] };
        self.notes.change(change).map_err(|_| VaultError::Io)
    }

    /// Where a failed write only costs doing a step again.
    fn keep(&self) {
        if self.save().is_err() {
            tracing::warn!(event = "saved_import_not_noted");
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.noted.items.iter().any(Item::active)
    }

    /// Something to do at the next look, and not only to wait for the user.
    pub(crate) fn working(&self) -> bool {
        match self.noted.paused {
            true => self.queued > 0,
            false => self.active(),
        }
    }

    pub(crate) fn progress(&self) -> Option<SavedProgress> {
        let items = &self.noted.items;
        self.active().then(|| SavedProgress {
            paused: self.noted.paused,
            done: items.iter().filter(|item| !item.active()).count() as u64,
            total: items.len() as u64,
            moved: items.iter().map(|item| self.moved_of(item)).sum::<u64>() / 2,
            bytes: items.iter().map(|item| item.size).sum(),
            queued: self.queued as u64,
            name: match items.as_slice() {
                [only] => Some(only.name.clone()),
                _ => None,
            },
        })
    }

    /// Bytes downloaded and uploaded of a file: twice its size at the end.
    fn moved_of(&self, item: &Item) -> u64 {
        let (down, up) = self.moved.get(&item.id).copied().unwrap_or_default();
        match item.state {
            State::Waiting if item.copied => down.min(item.size) * 2,
            State::Queued if item.copied => item.size * 2,
            State::Waiting => down.min(item.size),
            State::Queued => item.size + up.min(item.size),
            State::Imported | State::Failed(_) => item.size * 2,
        }
    }

    fn measure(&mut self, live: &LiveSession) {
        if let Some(current) = &self.current {
            let (down, _) = self.moved.entry(current.item).or_default();
            *down = current.received.max(*down);
        }
        for item in &self.noted.items {
            if item.state == State::Queued
                && let Ok(operation) = item.operation()
                && let Some((sent, total)) = live.uploading(operation)
            {
                // An encrypted copy is a little larger than its file.
                let sent = u128::from(sent) * u128::from(item.size) / u128::from(total.max(1));
                let (_, up) = self.moved.entry(item.id).or_default();
                *up = u64::try_from(sent).unwrap_or(0).max(*up);
            }
        }
    }

    /// Every file of it, for the window that shows them.
    pub(crate) fn view(&self) -> Value {
        let item = |item: &Item| {
            let current = self.current.as_ref().filter(|now| now.item == item.id);
            let (state, reason) = match &item.state {
                State::Waiting if current.is_some() => ("downloading", None),
                State::Waiting => ("waiting", None),
                State::Queued => ("uploading", None),
                State::Imported => ("imported", None),
                State::Failed(reason) => ("failed", Some(reason)),
            };
            json!({
                "chat": item.chat, "message": item.message, "name": item.name, "size": item.size, "state": state,
                "reason": reason, "received": current.map(|now| now.received),
            })
        };
        let items: Vec<Value> = self.noted.items.iter().map(item).collect();
        json!({ "active": self.active(), "paused": self.noted.paused, "items": items })
    }

    fn source(&self, item: &Item) -> PathBuf {
        // Never the name the sender gave it.
        self.folder.join(item.id.to_string())
    }

    fn settle(&mut self, at: usize, state: State) {
        let _ = std::fs::remove_file(self.source(&self.noted.items[at]));
        let item = &self.noted.items[at];
        if state == State::Imported
            && let Ok(node) = item.node()
        {
            self.noted.import(item.origin(), node);
        }
        self.noted.items[at].state = state;
    }

    /// Room on this PC for one more, before those in the queue are sent.
    fn room(&self, size: u64) -> bool {
        let queued = (self.noted.items.iter()).filter(|item| item.state == State::Queued);
        let (files, bytes) = queued.fold((0, 0_u64), |(files, bytes), item| {
            (files + 1, bytes.saturating_add(item.size))
        });
        files == 0 || files < AHEAD_FILES && bytes.saturating_add(size) <= AHEAD_BYTES
    }

    /// Its queue is gone, as after a realignment, which lists what it left
    /// out: importing it again too would make doubles. It may still need the
    /// copies.
    pub(crate) fn forget_queue(&mut self) {
        for at in 0..self.noted.items.len() {
            if self.noted.items[at].state == State::Queued {
                self.noted.items[at].state = State::Failed("cancelled".into());
            }
        }
        self.keep();
    }

    /// What to tell the user at the end. Of the files that came by themselves
    /// only a failure, and not of one deleted before it was imported.
    fn report(&self) -> Option<Value> {
        let items = &self.noted.items;
        let done = |item: &&Item| item.state == State::Imported && !item.auto;
        let imported = items.iter().filter(done).count();
        let failed = items.iter().filter_map(|item| match &item.state {
            State::Failed(reason) if item.auto && reason == "gone" => None,
            State::Failed(reason) => Some(json!({ "name": item.name, "reason": reason })),
            _ => None,
        });
        let failed: Vec<Value> = failed.collect();
        let quiet = imported == 0 && failed.is_empty() && items.iter().any(|item| item.auto);
        (!quiet).then(|| json!({ "imported": imported, "failed": failed }))
    }

    /// Something on this PC went wrong: not again at once.
    pub(crate) fn rest(&mut self) {
        self.not_before = Some(Instant::now() + TRY_AGAIN * 6);
    }

    /// Whether what comes from there has to be cancelled, now that the user
    /// does not let it be read, or does.
    pub(crate) fn refused(&mut self, source: Source, off: bool) -> bool {
        let refused = &mut self.refused[source as usize];
        *refused &= off;
        let items = self.noted.items.iter();
        let mut items = items.filter(|item| item.source() == source && item.active());
        off && match *refused {
            true => items.any(|item| item.state == State::Waiting),
            false => items.next().is_some(),
        }
    }

    /// Whether the window has said if each thing it reads may be read.
    pub(crate) fn told(&self, allowed: Allowed) -> bool {
        let mut active = self.noted.items.iter().filter(|item| item.active());
        active.all(|item| allowed.of(item.source()).is_some())
    }

    /// Lets go of the file being downloaded: TDLib keeps what it has of it.
    pub(crate) async fn stop(&mut self, live: &mut LiveSession) {
        if let Some(current) = self.current.take() {
            stop_mirror(live, current.file).await;
        }
    }
}

async fn ask(live: &mut LiveSession, request: Value) -> Result<Value, LiveError> {
    let answer = live.perform(Request::new(request)?).await?;
    Ok(answer.payload().clone())
}

fn refusal(error: &LiveError) -> Refusal {
    match error {
        LiveError::Telegram(Error::TdLib {
            class: ErrorClass::Parameters,
            ..
        }) => Refusal::Gone,
        LiveError::Telegram(Error::TdLib { wait, .. }) => {
            Refusal::Later(wait.map(|seconds| Duration::from_secs(seconds.into())))
        }
        _ => Refusal::Later(None),
    }
}

impl LiveVault {
    pub(crate) async fn saved_import(&self, live: &LiveSession) -> SavedImport {
        let notes = Notes::<Noted>::new(self.paths.config.join("saved-messages.json"));
        let chat_notes = Notes::<ChatsNoted>::new(self.paths.config.join("chat-imports.json"));
        let mut unread = false;
        let mut missed = |error: std::io::Error| {
            unread = true;
            tracing::warn!(event = "saved_import_not_read", error = %error);
        };
        let own = notes.all().map_err(&mut missed).unwrap_or_default().pop();
        let chats = chat_notes.all().map_err(&mut missed);
        let mut noted = own.unwrap_or_default();
        if let Some(chats) = chats.unwrap_or_default().pop() {
            noted.paused |= chats.paused;
            noted.items.extend(chats.items);
            noted.chats = chats.imported;
        }
        // How the last one ended has been told.
        if !noted.items.iter().any(Item::active) {
            noted.items.clear();
            noted.paused = false;
        }
        let mut import = SavedImport {
            notes,
            chat_notes,
            noted,
            folder: self.paths.vault_root.join("saved-messages"),
            current: None,
            known: HashSet::new(),
            listing: None,
            tries: 0,
            not_before: None,
            flood: None,
            unread,
            losses: live.session().losses(),
            moved: HashMap::new(),
            queued: 0,
            stop_at: None,
            refused: [false; 2],
            watch: auto::Watch::default(),
        };
        // Queued just before the app was closed, and not noted.
        for item in &mut import.noted.items {
            if item.state == State::Waiting
                && let Ok(operation) = item.operation()
                && self
                    .handle()
                    .operation(self.vault(), operation)
                    .await
                    .is_ok()
            {
                item.state = State::Queued;
            }
        }
        self.tidy_saved(&import).await;
        self.share_saved(&mut import).await;
        import
    }

    /// For a caller that is not the app (#128): the uploads of the import wait
    /// for it, as only the app knows whether they may go on.
    pub(super) async fn leave_saved(&self, live: &LiveSession) -> Result<(), VaultError> {
        let import = self.saved_import(live).await;
        if import.unread {
            return Err(VaultError::Io);
        }
        self.saved.borrow_mut().paused = true;
        Ok(())
    }

    /// Tells the queue which uploads are of the import, and whether they are
    /// paused.
    async fn share_saved(&self, import: &mut SavedImport) {
        let items = import.noted.items.iter();
        let queued = items.filter(|item| item.state == State::Queued);
        let operations: HashMap<_, _> = queued
            .filter_map(|item| Some((item.operation().ok()?, item.origin())))
            .collect();
        import.queued = 0;
        for id in operations.keys() {
            let op = self.handle().operation(self.vault(), *id).await;
            let waits = import.noted.paused && op.is_ok_and(|op| op.can_be_held());
            import.queued += usize::from(!waits);
        }
        *self.saved.borrow_mut() = super::SavedQueue {
            operations,
            paused: import.noted.paused,
        };
    }

    /// Stops the uploads going on in a pause. One that cannot be asked about
    /// now, as without a connection, is asked again.
    async fn hold_saved(&self, live: &mut LiveSession, import: &mut SavedImport) {
        import.stop_at = Some(Instant::now() + STOP_AGAIN);
        if live.session().connection() != Connection::Ready
            || live.drain_updates().is_err()
            || live.session().destination().is_err()
        {
            return;
        }
        let Ok(uploads) = self.uploads() else {
            return;
        };
        for item in import.noted.items.clone() {
            if item.state != State::Queued {
                continue;
            }
            let Ok(operation) = item.operation() else {
                continue;
            };
            let Ok(docs) = self.documents(live).await else {
                return;
            };
            let stopped = uploads.hold(operation, &docs).await;
            drop(docs);
            match stopped {
                Some(true) => live.end_upload_frame(operation),
                Some(false) => {}
                None => return,
            }
        }
    }

    /// Removes the copies nothing needs any more: left by a crash, cancelled,
    /// or that could not be removed at the time.
    async fn tidy_saved(&self, import: &SavedImport) {
        let entries = std::fs::read_dir(&import.folder).into_iter().flatten();
        let mut copies: HashSet<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        for item in import.noted.items.iter().filter(|item| item.active()) {
            copies.remove(&import.source(item));
        }
        if copies.is_empty() {
            return;
        }
        // An upload to send, or that a realignment left out, reads its copy.
        let (Ok(claims), Ok(changes)) = (
            self.handle().pending_claims(self.vault()).await,
            self.changes().await,
        ) else {
            return;
        };
        let sources = claims.into_iter().map(|claim| claim.source);
        let sources = sources.chain(changes.into_iter().map(|change| change.source));
        for source in sources.flatten() {
            copies.remove(&source);
        }
        for copy in copies {
            if std::fs::remove_file(copy).is_err() {
                tracing::warn!(event = "saved_import_copy_kept");
            }
        }
    }

    /// Whether the archive still has the file this message became.
    async fn has_saved(&self, import: &SavedImport, origin: Origin) -> Result<bool, VaultError> {
        let Some(node) = import.noted.imported(origin) else {
            return Ok(false);
        };
        let node = self.handle().node(self.vault(), node).await?;
        Ok(node.is_some_and(|node| !node.trashed))
    }

    async fn know_chat(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        chat: Option<i64>,
    ) -> Result<i64, LiveError> {
        let account =
            (live.session().account_id()).ok_or(crate::session::SessionError::NotAuthorized)?;
        let id = chat.unwrap_or(account);
        if !import.known.contains(&id) {
            if chat.is_none() {
                ask(live, saved::open_chat(account)).await?;
            } else if ask(live, saved::known_chat(id)).await.is_err() {
                // After a restart it may come only with the lists.
                live.load_chats().await?;
                ask(live, saved::known_chat(id)).await?;
            }
            import.known.insert(id);
        }
        Ok(id)
    }

    /// Some files before the message `before`, newest first, and where the next
    /// ones start: there may be none yet. One request to Telegram, so that the
    /// other commands do not wait: with a last day, the first one only finds
    /// where to start.
    pub(crate) async fn saved_files(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        chat: Option<i64>,
        wanted: Wanted,
        before: Option<i64>,
    ) -> Result<Value, VaultError> {
        let id = self.know_chat(live, import, chat).await?;
        if let (None, Some(until)) = (before, wanted.until) {
            let start = match ask(live, saved::last_until(id, until)).await {
                Ok(last) => saved::start_after(&last),
                // Nothing was sent by then.
                Err(LiveError::Telegram(Error::TdLib { code: 404, .. })) => None,
                Err(error) => return Err(error.into()),
            };
            return Ok(json!({ "vault_id": self.vault(), "files": [], "next": start }));
        }
        let going = |(of, listing): &(Option<i64>, Listing)| {
            *of == chat
                && listing.wanted() == wanted
                && before.is_some()
                && listing.next() == before
        };
        let listing = import.listing.take().filter(going);
        let mut listing = listing.map_or_else(|| Listing::new(wanted, before), |(_, known)| known);
        let found = match listing.request(id) {
            Some(request) => match ask(live, request).await {
                Ok(answer) => listing.answered(&answer),
                Err(error) => {
                    import.listing = Some((chat, listing));
                    return Err(error.into());
                }
            },
            None => Vec::new(),
        };
        let next = listing.next();
        import.listing = next.map(|_| (chat, listing));
        let mut files: Vec<Value> = Vec::new();
        for file in found {
            let message = file.message;
            let imported = self.has_saved(import, Origin { chat, message }).await?;
            let mut file = serde_json::to_value(&file).map_err(|_| VaultError::Io)?;
            file["imported"] = json!(imported);
            files.push(file);
        }
        Ok(json!({ "vault_id": self.vault(), "files": files, "next": next }))
    }

    async fn is_folder(&self, node: NodeId) -> Result<bool, VaultError> {
        let node = self.handle().node(self.vault(), node).await?;
        Ok(node.is_some_and(|node| !node.trashed && node.kind == NodeKind::Directory))
    }

    /// Whether a folder is still in the queue: the archive has it only once
    /// it is on the channel.
    async fn being_made(&self, node: NodeId) -> Result<bool, VaultError> {
        let claims = self.handle().pending_claims(self.vault()).await?;
        Ok((claims.iter()).any(|claim| claim.created == Some((node, true))))
    }

    /// The folder at the top of the archive with one of these names, one for
    /// each language of the window: made with the first if there is none. Its
    /// name is all that tells it, so that it is the same on every PC and one
    /// made by the user is used.
    async fn own_folder(&self, names: &[LogicalName]) -> Result<NodeId, VaultError> {
        let root = self.seed.root_id;
        let claims = self.handle().pending_claims(self.vault()).await?;
        for name in names {
            let queued = claims.iter().find_map(|claim| {
                let (node, folder) = claim.created?;
                let (parent, other) = claim.place.as_ref()?;
                (folder && *parent == root && other.key() == name.key()).then_some(node)
            });
            if let Some(node) = queued {
                return Ok(node);
            }
            let action = Action::CreateDirectory {
                node_id: NodeId::new_random(),
                parent_id: root,
                name: name.clone(),
            };
            let command = Command {
                operation_id: OperationId::new_random(),
                vault_id: self.vault(),
                action,
            };
            match self.handle().validate(command).await {
                Err(CatalogError::Domain(DomainError::NameConflict { existing, .. })) => {
                    if self.is_folder(existing).await? {
                        return Ok(existing);
                    }
                }
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
        }
        self.new_folder(root, names[0].clone()).await
    }

    /// Adds the files chosen, from the newest, or with `auto` those found that
    /// have a name now. They are on the disk when this returns.
    pub(crate) async fn start_saved(
        &self,
        import: &mut SavedImport,
        chat: Option<i64>,
        choices: Vec<SavedChoice>,
        parent: Option<NodeId>,
        own: &[LogicalName],
        auto: bool,
    ) -> Result<Value, VaultError> {
        if let Some(parent) = parent
            && !self.being_made(parent).await?
            && !self.is_folder(parent).await?
        {
            return Err(CatalogError::Domain(DomainError::MissingParent { parent }).into());
        }
        let mut choices = choices;
        if auto {
            // Turned off meanwhile, or imported by hand.
            let found = import.noted.auto.as_ref();
            choices.retain(|choice| found.is_some_and(|auto| auto.has(choice.message)));
        }
        let mut known = HashSet::new();
        for choice in &choices {
            let message = choice.message;
            if self.has_saved(import, Origin { chat, message }).await? {
                known.insert(message);
            }
        }
        let before = import.noted.clone();
        if chat.is_none()
            && let Some(auto) = &mut import.noted.auto
        {
            choices
                .iter()
                .for_each(|choice| auto.forget(choice.message));
        }
        choices.retain(|choice| !known.contains(&choice.message));
        if choices.is_empty() {
            if import.noted.auto != before.auto {
                import.keep();
            }
            return Ok(json!({ "added": 0 }));
        }
        let parent = match (parent, own) {
            (Some(parent), _) => parent,
            (None, []) => self.seed.root_id,
            (None, own) => match self.own_folder(own).await {
                Ok(folder) => folder,
                Err(error) => {
                    import.noted = before;
                    return Err(error);
                }
            },
        };
        if !import.active() {
            import.noted.items.clear();
            import.noted.paused = false;
        }
        choices.sort_by_key(|choice| std::cmp::Reverse(choice.message));
        choices.dedup_by_key(|choice| choice.message);
        let items = &mut import.noted.items;
        let mut added = 0;
        for choice in choices {
            let message = choice.message;
            let origin = Origin { chat, message };
            if (items.iter()).any(|item| item.origin() == origin && item.active()) {
                continue;
            }
            items.retain(|item| item.origin() != origin);
            items.push(Item {
                id: JobId::new_random(),
                message,
                chat,
                parent,
                name: choice.name,
                size: choice.size,
                state: State::Waiting,
                copied: false,
                auto,
            });
            added += 1;
        }
        if let Err(error) = import.save() {
            import.noted = before;
            return Err(error);
        }
        Ok(json!({ "added": added }))
    }

    /// Stops what is being downloaded and uploaded: both go on later from
    /// where they were. A file that has just arrived is still confirmed.
    pub(crate) async fn pause_saved(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        paused: bool,
    ) -> Result<(), VaultError> {
        let before = std::mem::replace(&mut import.noted.paused, paused);
        if let Err(error) = import.save() {
            import.noted.paused = before;
            return Err(error);
        }
        if paused {
            import.measure(live);
            import.stop(live).await;
            // Held first, so that nothing starts again.
            self.share_saved(import).await;
            self.hold_saved(live, import).await;
        } else {
            (import.tries, import.not_before) = (0, None);
        }
        self.share_saved(import).await;
        Ok(())
    }

    /// The files already in the archive stay. With `only`, what comes from
    /// elsewhere goes on.
    pub(crate) async fn cancel_saved(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        only: Option<Source>,
    ) -> Result<(), VaultError> {
        let taken = |item: &Item| only.is_none_or(|only| item.source() == only);
        let before = import.noted.clone();
        import
            .noted
            .items
            .retain(|item| item.state != State::Waiting || !taken(item));
        import.noted.paused &= import
            .noted
            .items
            .iter()
            .any(|item| !taken(item) && item.active());
        if let Err(error) = import.save() {
            import.noted = before;
            return Err(error);
        }
        let items = &import.noted.items;
        let gone = |now: &mut Current| !items.iter().any(|item| item.id == now.item);
        if let Some(current) = import.current.take_if(gone) {
            stop_mirror(live, current.file).await;
            crate::transfers::release_tdlib_copy(live, current.file).await;
        }
        for item in import.noted.items.clone() {
            // One Telegram may have by now is looked at until that is known.
            if item.state == State::Queued
                && taken(&item)
                && let Ok(operation) = item.operation()
            {
                self.cancel_operation(live, operation).await?;
            }
        }
        self.settle_saved(import).await?;
        self.tidy_saved(import).await;
        self.share_saved(import).await;
        // With nothing left to send there may be no step to do it.
        self.clean_staging().await;
        Ok(())
    }

    /// Cancels what comes from there: it is not to be read any more.
    pub(crate) async fn refuse_saved(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        source: Source,
    ) -> Result<(), VaultError> {
        self.cancel_saved(live, import, Some(source)).await?;
        import.refused[source as usize] = true;
        Ok(())
    }

    /// Looks at the uploads of it. Whether anything changed.
    async fn settle_saved(&self, import: &mut SavedImport) -> Result<bool, VaultError> {
        let mut changed = false;
        let mut dropped = Vec::new();
        for at in 0..import.noted.items.len() {
            let item = &import.noted.items[at];
            if item.state != State::Queued {
                continue;
            }
            let id = item.id;
            let state = match self
                .handle()
                .operation(self.vault(), item.operation()?)
                .await
            {
                Ok(op) => match op.state {
                    OperationState::Complete => State::Imported,
                    OperationState::Failed => State::Failed(self.failure_reason(&op).await.into()),
                    OperationState::Cancelled => {
                        dropped.push(id);
                        State::Failed("cancelled".into())
                    }
                    _ => continue,
                },
                // Not in the queue any more: in the archive, or to do again.
                Err(CatalogError::NotFound) => {
                    match self.handle().node(self.vault(), item.node()?).await? {
                        Some(_) => State::Imported,
                        None => State::Waiting,
                    }
                }
                Err(error) => return Err(error.into()),
            };
            import.settle(at, state);
            changed = true;
        }
        if changed {
            // The user cancelled it: there is nothing to tell.
            (import.noted.items).retain(|item| !dropped.contains(&item.id));
            import.keep();
        }
        Ok(changed)
    }

    /// One look at it: never waits for a download.
    pub(crate) async fn step_saved(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
    ) -> Result<SavedStep, VaultError> {
        if !import.active() {
            return Ok(SavedStep::default());
        }
        let mut step = SavedStep {
            changed: self.settle_saved(import).await?,
            ended: None,
        };
        import.measure(live);
        if import.noted.paused
            && import.queued > 0
            && import.stop_at.is_none_or(|at| Instant::now() >= at)
        {
            self.hold_saved(live, import).await;
        }
        let losses = live.session().losses();
        if std::mem::replace(&mut import.losses, losses) != losses
            && let Some(current) = &import.current
        {
            forget_stall(current.file);
        }
        if !import.noted.paused
            && live.session().connection() == Connection::Ready
            && import.not_before.is_none_or(|at| Instant::now() >= at)
            && import.flood.is_none_or(|at| Instant::now() >= at)
        {
            let before = live.leave_when_offline(true);
            let fetched = self.fetch_saved(live, import).await;
            live.leave_when_offline(before);
            import.measure(live);
            step.changed |= fetched?;
        }
        self.share_saved(import).await;
        if !import.active() {
            self.tidy_saved(import).await;
            step.ended = import.report().map(|mut report| {
                report["vault_id"] = json!(self.vault());
                report
            });
        }
        Ok(step)
    }

    /// Goes on with the first file waiting. Whether the queue changed.
    async fn fetch_saved(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
    ) -> Result<bool, VaultError> {
        let waiting = |item: &Item| item.state == State::Waiting;
        let Some(at) = import.noted.items.iter().position(waiting) else {
            return Ok(false);
        };
        let item = import.noted.items[at].clone();
        let source = import.source(&item);
        if (import.current.as_ref()).is_none_or(|current| current.item != item.id) {
            // Queued just before the app was closed.
            match self
                .handle()
                .operation(self.vault(), item.operation()?)
                .await
            {
                Ok(_) => {
                    import.noted.items[at].state = State::Queued;
                    import.keep();
                    return Ok(true);
                }
                Err(CatalogError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
            if !import.room(item.size) {
                return Ok(false);
            }
            // Its folder is still on its way to the channel.
            if self.being_made(item.parent).await? {
                return Ok(false);
            }
            // As it is now: it may have been deleted or replaced since.
            let (file, pictured) = match self.saved_file(live, import, item.origin()).await {
                Ok(found) => found,
                Err(refusal) => return Ok(self.put_off(live, import, at, refusal)),
            };
            let name = Path::new(item.name.as_str());
            import.noted.items[at].size = file.size;
            import.noted.items[at].copied = file.kind == SavedKind::Document
                && file.size <= super::PART_BYTES
                && !self.encrypted()
                && (pictured || !live.picture_maker().worth_an_upload(name, file.size));
            import.current = Some(Current {
                item: item.id,
                file: file.file,
                size: file.size,
                received: 0,
            });
            std::fs::create_dir_all(&import.folder).map_err(|_| VaultError::Io)?;
            let _ = std::fs::remove_file(&source);
        }
        let Some(current) = &mut import.current else {
            return Ok(false);
        };
        let file = current.file;
        match mirror_step(live, file, current.size, &source).await {
            Ok(MirrorStep::Running { downloaded }) => {
                if downloaded > current.received {
                    current.received = downloaded;
                    import.tries = 0;
                }
                return Ok(false);
            }
            Ok(MirrorStep::Done) => {}
            Err(RemoteError::InProgress) => return Ok(false),
            Err(error) => {
                import.current = None;
                let refusal = match error {
                    RemoteError::Missing | RemoteError::Denied => Refusal::Gone,
                    _ => Refusal::Later(None),
                };
                return Ok(self.put_off(live, import, at, refusal));
            }
        }
        import.current = None;
        import.tries = 0;
        match self.queue_saved(import, at).await {
            Ok(()) => import.noted.items[at].state = State::Queued,
            Err(reason) => import.settle(at, State::Failed(reason)),
        }
        import.keep();
        Ok(true)
    }

    /// The file, and whether Telegram has a small picture of it.
    async fn saved_file(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        Origin { chat, message }: Origin,
    ) -> Result<(SavedFile, bool), Refusal> {
        let known = self.know_chat(live, import, chat).await;
        let chat = known.map_err(|error| match refusal(&error) {
            Refusal::Gone => Refusal::Later(None),
            later => later,
        })?;
        let answer = ask(live, saved::message(chat, message)).await;
        let answer = answer.map_err(|error| refusal(&error))?;
        let file = saved::file_of(&answer).ok_or(Refusal::Gone)?;
        Ok((file, saved::picture_of(&answer).is_some()))
    }

    /// Asked again later, or given up. Whether it was given up.
    fn put_off(
        &self,
        live: &LiveSession,
        import: &mut SavedImport,
        at: usize,
        refusal: Refusal,
    ) -> bool {
        let reason = match refusal {
            // Nothing is known of it without a connection.
            _ if live.session().connection() != Connection::Ready => return false,
            Refusal::Gone => "gone",
            Refusal::Later(Some(wait)) => {
                import.flood = Some(Instant::now() + wait);
                return false;
            }
            Refusal::Later(None) if import.tries + 1 < TRIES => {
                import.not_before = Some(Instant::now() + TRY_AGAIN * 2_u32.pow(import.tries));
                import.tries += 1;
                return false;
            }
            Refusal::Later(None) => "unavailable",
        };
        (import.tries, import.not_before) = (0, None);
        import.settle(at, State::Failed(reason.into()));
        import.keep();
        true
    }

    /// Queues the downloaded file, under the first free name.
    async fn queue_saved(&self, import: &mut SavedImport, at: usize) -> Result<(), String> {
        let item = import.noted.items[at].clone();
        let source = import.source(&item);
        // Those in the queue are not in the archive yet.
        let claims = self.handle().pending_claims(self.vault()).await;
        let claims = claims.map_err(|error| error.to_string())?;
        let queued = |name: &LogicalName| {
            let mut places = claims.iter().filter_map(|claim| claim.place.as_ref());
            places.any(|(parent, other)| *parent == item.parent && other.key() == name.key())
        };
        let internal = |error: DomainError| error.to_string();
        for n in 1..=1000 {
            let name = if n == 1 {
                item.name.clone()
            } else {
                LogicalName::new(numbered(item.name.as_str(), n)).map_err(internal)?
            };
            if queued(&name) {
                continue;
            }
            let command = Command {
                operation_id: item.operation().map_err(|error| error.to_string())?,
                vault_id: self.vault(),
                action: Action::CreateFile {
                    node_id: item.node().map_err(|error| error.to_string())?,
                    parent_id: item.parent,
                    name: name.clone(),
                    version_id: VersionId::from_bytes(item.derive(b"version")).map_err(internal)?,
                    blob_id: BlobId::from_bytes(item.derive(b"blob")).map_err(internal)?,
                },
            };
            match self.handle().validate(command.clone()).await {
                Ok(_) => {}
                Err(CatalogError::Domain(DomainError::NameConflict { .. })) => continue,
                Err(CatalogError::Domain(error)) => {
                    return Err(super::precondition_cause(&error).into());
                }
                Err(error) => return Err(error.to_string()),
            }
            let uploads = self.uploads().map_err(|error| error.to_string())?;
            let submitted = uploads.submit(Intention::new(command, DataPlan::Upload { source }));
            return match submitted.await {
                Ok(_) => {
                    import.noted.items[at].name = name;
                    Ok(())
                }
                Err(UploadError::Staging(StagingError::Budget | StagingError::Full)) => {
                    Err("no_space".into())
                }
                Err(error) => Err(error.to_string()),
            };
        }
        Err("name_taken".into())
    }
}
