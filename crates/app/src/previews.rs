//! Small pictures of photos, films and PDFs (#121). Each travels as the Telegram
//! thumbnail of the file's own document: made while the file is uploaded,
//! read back for the grid, never kept on this PC. Telegram could see one, so
//! an encrypted archive neither sends nor asks for any.

use crate::live_session::LiveSession;
use crate::stream::Source;
use gramvault_domain::{OperationId, VersionId};
use gramvault_protocol::scalars::RemoteLocator;
use gramvault_telegram::{documents, saved};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;

/// The longest side of a picture, the most a Telegram thumbnail may have.
pub const SIDE: u32 = 320;
/// Telegram refuses a larger thumbnail.
const MAX_SENT: usize = 200 * 1000;
/// What is read back at most: Telegram makes them smaller than sent.
const MAX_READ: u64 = 512 * 1024;
/// The blurred copy inside the message is less than a KB.
const MAX_SMALL: usize = 8 * 1024;
/// The largest file that is uploaded, instead of copied by Telegram, only to
/// have its picture there.
const MAX_UPLOADED_FOR_PICTURE: u64 = 20 * 1000 * 1000;
/// A file whose picture takes longer is uploaded without.
const MAKE_LIMIT: Duration = Duration::from_secs(5);
/// How long the window waits for the list, and for one picture.
const PICTURE_LIMIT: Duration = Duration::from_secs(30);
/// Pictures downloaded together.
const AT_ONCE: usize = 4;
/// Pictures of files of this PC made together.
const LOCAL_AT_ONCE: usize = 2;
/// Files asked for at once: more than a window can show.
pub const MAX_ASKED: usize = 100;

const PHOTOS: [&str; 12] = [
    "jpg", "jpeg", "jfif", "png", "webp", "gif", "bmp", "tif", "tiff", "heic", "heif", "avif",
];
const FILMS: [&str; 14] = [
    "mp4", "m4v", "mov", "webm", "mkv", "ogv", "avi", "wmv", "mpg", "mpeg", "flv", "vob", "m2ts",
    "3gp",
];
const PAGES: [&str; 1] = ["pdf"];

/// A photo, a film or a PDF, by its extension. The window has the same list
/// (`previews.ts`).
pub fn has_picture(path: &Path) -> bool {
    is_one_of(path, &PHOTOS) || is_one_of(path, &FILMS) || is_pdf(path)
}

pub fn is_pdf(path: &Path) -> bool {
    is_one_of(path, &PAGES)
}

fn is_one_of(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|one| one.eq_ignore_ascii_case(extension))
        })
}

/// A JPEG at most [`SIDE`] wide and tall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// How this system makes the picture of a file; it may take its time.
pub type Make = Arc<dyn Fn(&Path) -> Option<Picture> + Send + Sync>;

/// Makes the pictures of the files being uploaded. `on` follows the setting
/// of the window, at once also for a file on its way; off until told.
#[derive(Clone, Default)]
pub struct PictureMaker {
    make: Option<Make>,
    on: Arc<AtomicBool>,
    /// One at a time: a decoder that never ends holds only its own thread.
    busy: Arc<AtomicBool>,
}

struct Turn(Arc<AtomicBool>);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl PictureMaker {
    pub fn new(make: Make, on: Arc<AtomicBool>) -> Self {
        Self {
            make: Some(make),
            on,
            ..Self::default()
        }
    }

    /// Whether to upload a file that Telegram has without a picture and could
    /// copy by itself: a copy cannot be given one.
    pub(crate) fn worth_an_upload(&self, file: &Path, size: u64) -> bool {
        size <= MAX_UPLOADED_FOR_PICTURE
            && self.make.is_some()
            && self.on.load(Ordering::Acquire)
            && has_picture(file)
    }

    /// The picture of `file`, or None: of another type, damaged, too
    /// slow. Never an error, as the file is uploaded all the same.
    pub(crate) async fn picture(self, file: PathBuf) -> Option<Picture> {
        self.within(MAKE_LIMIT, file).await
    }

    async fn within(self, limit: Duration, file: PathBuf) -> Option<Picture> {
        let on = self.on;
        let wanted = || on.load(Ordering::Acquire);
        let make = self.make.filter(|_| wanted() && has_picture(&file))?;
        if self.busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        let turn = Turn(self.busy);
        let (send, receive) = oneshot::channel();
        // A thread of its own, not one of the runtime, whose end would wait
        // for a decoder that is stuck.
        std::thread::Builder::new()
            .name("gramvault-picture".into())
            .spawn(move || {
                let _turn = turn;
                let _ = send.send(make(&file));
            })
            .ok()?;
        let picture = tokio::time::timeout(limit, receive).await.ok()?.ok()??;
        let fits = |side: u32| (1..=SIDE).contains(&side);
        (wanted()
            && is_jpeg(&picture.jpeg)
            && picture.jpeg.len() <= MAX_SENT
            && fits(picture.width)
            && fits(picture.height))
        .then_some(picture)
    }
}

/// Makes the pictures of files of this PC that the window shows before they
/// are uploaded. A few at a time, and none is kept.
#[derive(Clone)]
pub struct LocalPictures {
    make: Make,
    turns: Arc<tokio::sync::Semaphore>,
}

/// The files on this PC of the changes left out last listed, whose pictures
/// the window may ask for by change: it never names a path.
#[derive(Clone, Default)]
pub struct LeftOutFiles(Arc<Mutex<HashMap<OperationId, PathBuf>>>);

impl LeftOutFiles {
    pub(crate) fn set(&self, files: HashMap<OperationId, PathBuf>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = files;
    }

    pub fn get(&self, operation: OperationId) -> Option<PathBuf> {
        let files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        files.get(&operation).cloned()
    }
}

impl LocalPictures {
    pub fn new(make: Make) -> Self {
        Self {
            make,
            turns: Arc::new(tokio::sync::Semaphore::new(LOCAL_AT_ONCE)),
        }
    }

    /// The picture of `file`, a JPEG; None when it has none, it takes too
    /// long, or its content is not on this PC: a cloud file is not downloaded
    /// for that.
    pub async fn picture(&self, file: PathBuf) -> Option<Vec<u8>> {
        self.within(MAKE_LIMIT, file).await
    }

    async fn within(&self, limit: Duration, file: PathBuf) -> Option<Vec<u8>> {
        if !has_picture(&file) {
            return None;
        }
        let turn = self.turns.clone().acquire_owned();
        let turn = tokio::time::timeout(PICTURE_LIMIT, turn).await.ok()?.ok()?;
        let make = self.make.clone();
        let (send, receive) = oneshot::channel();
        // As above: a decoder that is stuck keeps its turn, and only that. A
        // folder of the network may not answer, so it is looked at there too.
        std::thread::Builder::new()
            .name("gramvault-picture".into())
            .spawn(move || {
                let _turn = turn;
                let here = std::fs::symlink_metadata(&file)
                    .is_ok_and(|found| found.is_file() && !crate::sync::online_only(&found));
                let _ = send.send(here.then(|| make(&file)).flatten());
            })
            .ok()?;
        let picture = tokio::time::timeout(limit, receive).await.ok()?.ok()??;
        is_jpeg(&picture.jpeg).then_some(picture.jpeg)
    }
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xd8, 0xff])
}

/// A version the window shows, with the document that carries its picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Asked {
    pub version: VersionId,
    pub document: RemoteLocator,
    pub bytes: u64,
}

/// A picture there is on Telegram.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found<K = VersionId> {
    version: K,
    /// TDLib's number for the picture.
    file: i32,
    /// The blurred copy that comes with the message, in base64.
    small: Option<String>,
}

/// The picture carried by `message`, when it is the document asked for.
fn found(message: &Value, asked: &Asked) -> Option<Found> {
    let document = &message["content"]["document"];
    if message["@type"] != "message"
        || message["id"].as_i64() != Some(asked.document.message_id.get())
        || message["chat_id"].as_i64() != Some(asked.document.chat_id.get())
        || message["content"]["@type"] != "messageDocument"
        || document["document"]["size"].as_u64() != Some(asked.bytes)
    {
        return None;
    }
    let thumbnail = &document["thumbnail"];
    if thumbnail["format"]["@type"] != "thumbnailFormatJpeg" {
        return None;
    }
    picture(
        asked.version,
        &thumbnail["file"],
        &document["minithumbnail"],
    )
}

/// The picture in `file`, with its blurred copy `mini`.
fn picture<K>(version: K, file: &Value, mini: &Value) -> Option<Found<K>> {
    if (file["expected_size"].as_u64()).is_some_and(|size| size > MAX_READ) {
        return None;
    }
    let small = mini["data"]
        .as_str()
        .filter(|data| {
            data.len() <= MAX_SMALL
                && data
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
        })
        .map(str::to_owned);
    Some(Found {
        version,
        file: file["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)?,
        small,
    })
}

/// Downloads a picture and gives its bytes; TDLib's copy is deleted. Only a
/// file below `root`, TDLib's own folder, is read.
async fn fetch<S: Source>(source: &S, file: i32, root: &Path) -> Option<Vec<u8>> {
    let delete = || source.ask(json!({"@type":"deleteFile","file_id":file}));
    // Twice: right after an upload TDLib may still name the staged picture as
    // its own copy, until told to forget it.
    for _ in 0..2 {
        let answer = source
            .ask(json!({"@type":"downloadFile","file_id":file,"priority":1,"offset":0,"limit":0,"synchronous":true}))
            .await;
        let Ok(answer) = answer else {
            let _ = source
                .ask(json!({"@type":"cancelDownloadFile","file_id":file,"only_if_pending":false}))
                .await;
            let _ = delete().await;
            return None;
        };
        let path = answer["local"]["path"].as_str().unwrap_or_default();
        let own = std::fs::canonicalize(path)
            .ok()
            .filter(|path| path.starts_with(root));
        let bytes = own.as_ref().and_then(|path| {
            let size = std::fs::metadata(path).ok()?.len();
            (size <= MAX_READ).then(|| std::fs::read(path).ok())?
        });
        let _ = delete().await;
        if let Some(path) = own {
            // TDLib forgets a file even when it could not delete it.
            let _ = std::fs::remove_file(path);
            return bytes.filter(|bytes| is_jpeg(bytes));
        }
    }
    None
}

struct Shared<K> {
    /// Counts the questions: an answer that comes after another question was
    /// asked is dropped.
    turn: u64,
    listed: Option<oneshot::Receiver<Value>>,
    waiting: HashMap<K, oneshot::Receiver<Option<Vec<u8>>>>,
}

/// The pictures on their way from Telegram to the window, shared between the
/// session, which asks for them, and the window. A picture is held only until
/// the window takes it. They are known by the version, or by the message for
/// the files of the Saved Messages.
#[derive(Clone)]
pub struct Pictures<K = VersionId>(Arc<Mutex<Shared<K>>>);

impl<K> Default for Pictures<K> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Shared {
            turn: 0,
            listed: None,
            waiting: HashMap::new(),
        })))
    }
}

impl<K: Copy + Eq + Hash + Serialize + Send + 'static> Pictures<K> {
    fn shared(&self) -> MutexGuard<'_, Shared<K>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops what the window did not take of the last answer and waits for
    /// the next one, which goes to the sender returned.
    fn begin(&self) -> (u64, oneshot::Sender<Value>) {
        let (send, receive) = oneshot::channel();
        let mut shared = self.shared();
        shared.turn += 1;
        shared.waiting.clear();
        shared.listed = Some(receive);
        (shared.turn, send)
    }

    /// Which of the files last asked for have a picture, once Telegram has
    /// answered; None when it did not.
    pub async fn listed(&self) -> Option<Value> {
        let listed = self.shared().listed.take()?;
        tokio::time::timeout(PICTURE_LIMIT, listed).await.ok()?.ok()
    }

    /// The picture of `version`, once it has arrived; None when it did not.
    pub async fn take(&self, version: K) -> Option<Vec<u8>> {
        let waiting = self.shared().waiting.remove(&version)?;
        tokio::time::timeout(PICTURE_LIMIT, waiting)
            .await
            .ok()?
            .ok()?
    }

    /// Has the pictures fetched and tells which files have one, with the
    /// blurred copy to show meanwhile. None when another question came first.
    fn offer<S: Source + 'static>(
        &self,
        turn: u64,
        source: Arc<S>,
        found: Vec<Found<K>>,
        root: &Path,
    ) -> Option<Value> {
        let turns = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
        let mut shared = self.shared();
        if shared.turn != turn {
            return None;
        }
        let listed = found
            .into_iter()
            .map(|one| {
                let (send, receive) = oneshot::channel();
                shared.waiting.insert(one.version, receive);
                let (source, root, turns) = (source.clone(), root.to_owned(), turns.clone());
                tokio::spawn(async move {
                    let _turn = turns.acquire().await;
                    // Nobody is waiting any more: the folder was left.
                    if !send.is_closed() {
                        let _ = send.send(fetch(&*source, one.file, &root).await);
                    }
                });
                json!({"version": one.version, "small": one.small})
            })
            .collect();
        Some(Value::Array(listed))
    }

    /// Has the pictures that `find` sees in the messages `ids` of `chat`
    /// brought here. Telegram may take its time: the answer goes to
    /// [`Self::listed`], not to the session.
    fn bring(
        &self,
        live: &mut LiveSession,
        chat: i64,
        ids: Vec<i64>,
        find: impl Fn(&[Value]) -> Vec<Found<K>> + Send + 'static,
    ) {
        let (turn, send) = self.begin();
        if ids.is_empty() {
            let _ = send.send(json!([]));
            return;
        }
        // Without them `send` is dropped, and the window asks again later.
        let (Some(requests), Ok(root)) = (
            live.reader_requests(),
            live.session_directory().canonicalize(),
        ) else {
            return;
        };
        let sweep = live.first_pictures();
        let pictures = self.clone();
        tokio::spawn(async move {
            let look = pictures.look(turn, requests, chat, ids, find, &root, sweep);
            if let Some(listed) = look.await {
                let _ = send.send(listed);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn look<S: Source + 'static>(
        &self,
        turn: u64,
        source: S,
        chat: i64,
        ids: Vec<i64>,
        find: impl Fn(&[Value]) -> Vec<Found<K>>,
        root: &Path,
        sweep: bool,
    ) -> Option<Value> {
        if sweep {
            // Those a sudden end of the last session left in TDLib's folder.
            let _ = source.ask(documents::forget_thumbnails()).await;
        }
        let answer = source
            .ask(json!({"@type":"getMessages","chat_id":chat,"message_ids":ids}))
            .await
            .ok()?;
        let found = find(answer["messages"].as_array()?);
        self.offer(turn, Arc::new(source), found, root)
    }
}

/// The pictures of the documents `asked`, from the messages in that order.
fn all_found(messages: &[Value], asked: &[Asked]) -> Vec<Found> {
    (messages.iter().zip(asked))
        .filter_map(|(message, asked)| found(message, asked))
        .collect()
}

impl Pictures {
    /// Looks for the pictures of `asked`, all in one channel.
    pub(crate) fn open(&self, live: &mut LiveSession, asked: Vec<Asked>) {
        let chat = (asked.first()).map_or(0, |one| one.document.chat_id.get());
        let ids = (asked.iter())
            .map(|one| one.document.message_id.get())
            .collect();
        self.bring(live, chat, ids, move |messages| all_found(messages, &asked));
    }
}

/// The pictures of the files in some messages of a chat, by message.
fn saved_found(messages: &[Value], chat: i64) -> Vec<Found<i64>> {
    (messages.iter())
        .filter(|message| message["chat_id"].as_i64() == Some(chat))
        .filter_map(|message| {
            let (file, mini) = saved::picture_of(message)?;
            picture(message["id"].as_i64()?, file, mini)
        })
        .collect()
}

fn photos(chats: &[i64], file: impl Fn(i64) -> Option<i32>) -> Vec<Found<i64>> {
    (chats.iter())
        .filter_map(|chat| {
            Some(Found {
                version: *chat,
                file: file(*chat)?,
                small: None,
            })
        })
        .collect()
}

impl Pictures<i64> {
    /// Looks for the pictures of the files in `messages` of the Saved
    /// Messages, whose chat is the account's, or of another chat. Telegram
    /// has them already, so also with an encrypted archive.
    pub(crate) fn open_saved(&self, live: &mut LiveSession, chat: i64, messages: Vec<i64>) {
        self.bring(live, chat, messages, move |found| saved_found(found, chat));
    }

    /// Has the small photos of `chats` fetched, for those that have one.
    pub(crate) fn open_photos(&self, live: &LiveSession, chats: &[i64]) {
        let (turn, _) = self.begin();
        let (Some(requests), Ok(root)) = (
            live.reader_requests(),
            live.session_directory().canonicalize(),
        ) else {
            return;
        };
        let found = photos(chats, |chat| live.chat_photo(chat));
        self.offer(turn, Arc::new(requests), found, &root);
    }
}

#[cfg(test)]
mod tests;
