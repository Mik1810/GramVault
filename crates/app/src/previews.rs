//! Small pictures of photos, films and PDFs (#121). Each travels as the Telegram
//! thumbnail of the file's own document: made while the file is uploaded,
//! read back for the grid, never kept on this PC. Telegram could see one, so
//! an encrypted archive neither sends nor asks for any.

use crate::live_session::LiveSession;
use crate::stream::Source;
use gramvault_domain::VersionId;
use gramvault_protocol::scalars::RemoteLocator;
use gramvault_telegram::documents;
use serde_json::{Value, json};
use std::collections::HashMap;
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
/// A file whose picture takes longer is uploaded without.
const MAKE_LIMIT: Duration = Duration::from_secs(5);
/// How long the window waits for the list, and for one picture.
const PICTURE_LIMIT: Duration = Duration::from_secs(30);
/// Pictures downloaded together.
const AT_ONCE: usize = 4;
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
struct Found {
    version: VersionId,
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
    let file = &thumbnail["file"];
    if thumbnail["format"]["@type"] != "thumbnailFormatJpeg"
        || file["expected_size"]
            .as_u64()
            .is_some_and(|size| size > MAX_READ)
    {
        return None;
    }
    let small = document["minithumbnail"]["data"]
        .as_str()
        .filter(|data| {
            data.len() <= MAX_SMALL
                && data
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
        })
        .map(str::to_owned);
    Some(Found {
        version: asked.version,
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

#[derive(Default)]
struct Shared {
    /// Counts the questions: an answer that comes after another question was
    /// asked is dropped.
    turn: u64,
    listed: Option<oneshot::Receiver<Value>>,
    waiting: HashMap<VersionId, oneshot::Receiver<Option<Vec<u8>>>>,
}

/// The pictures on their way from Telegram to the window, shared between the
/// session, which asks for them, and the window. A picture is held only until
/// the window takes it.
#[derive(Clone, Default)]
pub struct Pictures(Arc<Mutex<Shared>>);

impl Pictures {
    fn shared(&self) -> MutexGuard<'_, Shared> {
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
    pub async fn take(&self, version: VersionId) -> Option<Vec<u8>> {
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
        found: Vec<Found>,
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

    /// Looks for the pictures of `asked`, all in one channel. Telegram may
    /// take its time: the answer goes to [`Self::listed`], not to the session.
    pub(crate) fn open(&self, live: &mut LiveSession, asked: Vec<Asked>) {
        let (turn, send) = self.begin();
        if asked.is_empty() {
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
            if let Some(listed) = pictures.look(turn, requests, asked, &root, sweep).await {
                let _ = send.send(listed);
            }
        });
    }

    async fn look<S: Source + 'static>(
        &self,
        turn: u64,
        source: S,
        asked: Vec<Asked>,
        root: &Path,
        sweep: bool,
    ) -> Option<Value> {
        if sweep {
            // Those a sudden end of the last session left in TDLib's folder.
            let _ = source.ask(documents::forget_thumbnails()).await;
        }
        let chat = asked.first()?.document.chat_id.get();
        let ids: Vec<i64> = asked
            .iter()
            .map(|one| one.document.message_id.get())
            .collect();
        let answer = source
            .ask(json!({"@type":"getMessages","chat_id":chat,"message_ids":ids}))
            .await
            .ok()?;
        let found = answer["messages"]
            .as_array()?
            .iter()
            .zip(&asked)
            .filter_map(|(message, asked)| found(message, asked))
            .collect();
        self.offer(turn, Arc::new(source), found, root)
    }
}

#[cfg(test)]
mod tests;
