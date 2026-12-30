//! The files of the user's own Saved Messages, as the history gives them.
use serde::Serialize;
use serde_json::{Value, json};

/// Newer than any message of a chat, and still a valid message id.
const NEWEST: i64 = 9_007_198_180_999_168;
/// Telegram gives no more messages than this at a time.
const PAGE: u32 = 100;
/// A photo's picture has at least this on its longest side, if there is one.
const PICTURE_SIDE: i64 = 240;

/// Makes TDLib know the chat of the account with itself, whose id is the
/// account's. Nothing is sent.
pub fn open_chat(account: i64) -> Value {
    json!({"@type":"createPrivateChat","user_id":account,"force":false})
}

/// What Telegram can look for by itself: together, every kind of `SavedKind`.
const FILTERS: [&str; 5] = [
    "searchMessagesFilterDocument",
    "searchMessagesFilterPhotoAndVideo",
    "searchMessagesFilterAudio",
    "searchMessagesFilterVoiceAndVideoNote",
    "searchMessagesFilterAnimation",
];

/// The files of the chat from the newest, without going through the messages
/// that have none. Telegram looks for a few kinds at a time: each is read on
/// its own, and a file is given once no other kind can have a newer one.
#[derive(Debug)]
pub struct Listing {
    /// How far each kind was read, down to this message; None at its end.
    read: [Option<i64>; FILTERS.len()],
    /// Read, and older than what another kind may still have.
    held: Vec<SavedFile>,
}

impl Listing {
    /// Of the files before the message `before`, or of all.
    pub fn new(before: Option<i64>) -> Self {
        Self {
            read: [Some(before.unwrap_or(NEWEST)); FILTERS.len()],
            held: Vec::new(),
        }
    }

    /// Where it goes on: every file from this message on was given. None at
    /// the end.
    pub fn next(&self) -> Option<i64> {
        self.read.iter().copied().flatten().max()
    }

    /// The kind that is the furthest behind.
    fn behind(&self) -> Option<(usize, i64)> {
        let next = self.next()?;
        let at = self.read.iter().position(|read| *read == Some(next))?;
        Some((at, next))
    }

    pub fn request(&self, account: i64) -> Option<Value> {
        let (at, from) = self.behind()?;
        let from = if from == NEWEST { 0 } else { from };
        Some(
            json!({"@type":"searchChatMessages","chat_id":account,"topic_id":null,"query":"",
                "sender_id":null,"from_message_id":from,"offset":0,"limit":PAGE,
                "filter":{"@type":FILTERS[at]}}),
        )
    }

    /// The files that the answer to `request` lets give, from the newest.
    pub fn answered(&mut self, answer: &Value) -> Vec<SavedFile> {
        let Some((at, from)) = self.behind() else {
            return Vec::new();
        };
        let messages = answer["messages"].as_array().into_iter().flatten();
        let files = messages.filter_map(file_of);
        self.held.extend(files.filter(|file| file.message < from));
        // A page may be short, or empty, and not be the last.
        let next = answer["next_from_message_id"].as_i64();
        self.read[at] = next.filter(|next| (1..from).contains(next));
        let known = self.next().unwrap_or(0);
        let (mut given, held) =
            (self.held.drain(..)).partition::<Vec<_>, _>(|f| f.message >= known);
        self.held = held;
        given.sort_by_key(|file| std::cmp::Reverse(file.message));
        given
    }
}

pub fn message(account: i64, message: i64) -> Value {
    json!({"@type":"getMessage","chat_id":account,"message_id":message})
}

/// The messages before `before`, or the newest. Unlike a search, it cannot
/// miss one that has just come.
pub fn history(account: i64, before: Option<i64>) -> Value {
    json!({"@type":"getChatHistory","chat_id":account,"from_message_id":before.unwrap_or(0),
        "offset":0,"limit":PAGE,"only_local":false})
}

/// What an answer to `history` has after a message.
#[derive(Debug)]
pub struct Newer {
    pub files: Vec<SavedFile>,
    /// The newest message, with a file or not.
    pub newest: Option<i64>,
    /// Where to go on; None once that message is reached.
    pub next: Option<i64>,
}

pub fn newer(answer: &Value, before: Option<i64>, after: i64) -> Newer {
    let id = |message: &Value| message["id"].as_i64().unwrap_or(0);
    let messages = answer["messages"].as_array().into_iter().flatten();
    // One still being sent gets another id, and is told of again.
    let sent = messages.filter(|message| message["sending_state"].is_null());
    let sent: Vec<&Value> =
        (sent.filter(|one| before.is_none_or(|before| id(one) < before))).collect();
    let oldest = sent.iter().map(|message| id(message)).min();
    Newer {
        files: (sent.iter().filter(|message| id(message) > after))
            .filter_map(|message| file_of(message))
            .collect(),
        newest: sent.iter().map(|message| id(message)).max(),
        next: oldest.filter(|oldest| *oldest > after),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedKind {
    Document,
    Photo,
    Video,
    Animation,
    Audio,
    Voice,
    VideoNote,
}

/// A file in a message. What the sender wrote is untrusted: it is only ever
/// shown, or made into a name that is checked.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct SavedFile {
    pub message: i64,
    /// Seconds since 1970, of the message.
    pub date: i64,
    pub kind: SavedKind,
    pub size: u64,
    /// The name it was sent with, if any.
    pub name: Option<String>,
    /// What a name made up for it ends with, without the dot; may be empty.
    pub extension: &'static str,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub caption: Option<String>,
    /// Seconds a film lasts.
    pub duration: Option<u64>,
    /// TDLib's id of the file, good for this session only.
    #[serde(skip)]
    pub file: i32,
}

impl std::fmt::Debug for SavedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SavedFile([REDACTED])")
    }
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn extension(mime: &Value, or: &'static str) -> &'static str {
    match mime.as_str().unwrap_or("") {
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "text/plain" => "txt",
        _ => or,
    }
}

/// The file of `message`. None without one, or when Telegram does not let it
/// be saved or it is still being sent.
pub fn file_of(message: &Value) -> Option<SavedFile> {
    if message["@type"] != "message"
        || message["can_be_saved"] == false
        || !message["sending_state"].is_null()
        || !message["self_destruct_type"].is_null()
    {
        return None;
    }
    let content = &message["content"];
    let (kind, media, file, ending) = match content["@type"].as_str()? {
        "messageDocument" => (SavedKind::Document, "document", "document", ""),
        "messageVideo" => (SavedKind::Video, "video", "video", "mp4"),
        "messageAnimation" => (SavedKind::Animation, "animation", "animation", "mp4"),
        "messageAudio" => (SavedKind::Audio, "audio", "audio", "mp3"),
        "messageVoiceNote" => (SavedKind::Voice, "voice_note", "voice", "ogg"),
        "messageVideoNote" => (SavedKind::VideoNote, "video_note", "video", "mp4"),
        "messagePhoto" => (SavedKind::Photo, "photo", "photo", "jpg"),
        _ => return None,
    };
    let media = &content[media];
    let file = if kind == SavedKind::Photo {
        let sizes = media["sizes"].as_array()?.iter();
        let pixels = |size: &&Value| {
            size["width"].as_i64().unwrap_or(0) * size["height"].as_i64().unwrap_or(0)
        };
        &sizes.max_by_key(pixels)?["photo"]
    } else {
        &media[file]
    };
    let positive = |value: &Value| value.as_u64().filter(|value| *value > 0);
    Some(SavedFile {
        message: message["id"].as_i64().filter(|id| *id > 0)?,
        date: message["date"].as_i64().unwrap_or(0),
        kind,
        size: positive(&file["size"]).or_else(|| positive(&file["expected_size"]))?,
        name: text(&media["file_name"]),
        extension: extension(&media["mime_type"], ending),
        title: text(&media["title"]),
        performer: text(&media["performer"]),
        caption: text(&content["caption"]["text"]),
        duration: positive(&media["duration"]),
        file: file["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)?,
    })
}

/// The small picture that Telegram has of a photo or a film: the one to show,
/// as a `file`, and the `minithumbnail` that comes with the message. For a
/// photo it is another of its sizes, never the one that is imported.
pub fn picture_of(message: &Value) -> Option<(&Value, &Value)> {
    let whole = file_of(message)?;
    let content = &message["content"];
    let media = match whole.kind {
        SavedKind::Photo => &content["photo"],
        SavedKind::Document => &content["document"],
        SavedKind::Video => &content["video"],
        SavedKind::Animation => &content["animation"],
        SavedKind::VideoNote => &content["video_note"],
        SavedKind::Audio | SavedKind::Voice => return None,
    };
    let file = if whole.kind == SavedKind::Photo {
        let side = |size: &&Value| {
            size["width"]
                .as_i64()
                .max(size["height"].as_i64())
                .unwrap_or(0)
        };
        let small = || {
            (media["sizes"].as_array().into_iter().flatten())
                .filter(|size| size["photo"]["id"].as_i64() != Some(whole.file.into()))
        };
        let enough = small().filter(|size| side(size) >= PICTURE_SIDE);
        &enough
            .min_by_key(side)
            .or_else(|| small().max_by_key(side))?["photo"]
    } else {
        let thumbnail = &media["thumbnail"];
        if thumbnail["format"]["@type"] != "thumbnailFormatJpeg" {
            return None;
        }
        &thumbnail["file"]
    };
    Some((file, &media["minithumbnail"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(content: Value) -> Value {
        json!({"@type":"message","id":1048576,"date":1700000000,"can_be_saved":true,"content":content})
    }

    fn file(id: i64, size: u64) -> Value {
        json!({"@type":"file","id":id,"size":size,"expected_size":size})
    }

    #[test]
    fn every_kind_of_file_is_read() {
        let document = message(json!({"@type":"messageDocument",
            "document":{"file_name":"a.pdf","mime_type":"application/pdf","document":file(3, 10)},
            "caption":{"text":" note "}}));
        let found = file_of(&document).unwrap();
        assert_eq!((found.file, found.size, found.date), (3, 10, 1700000000));
        assert_eq!(found.name.as_deref(), Some("a.pdf"));
        assert_eq!(found.caption.as_deref(), Some("note"));
        assert!(!format!("{found:?}").contains("a.pdf"));

        // The largest picture, wherever it is in the list.
        let photo = message(json!({"@type":"messagePhoto","photo":{"sizes":[
            {"width":1280,"height":960,"photo":file(5, 900)},
            {"width":90,"height":60,"photo":file(4, 9)}]},"caption":{"text":""}}));
        let found = file_of(&photo).unwrap();
        assert_eq!((found.file, found.extension, found.name), (5, "jpg", None));
        assert_eq!(found.caption, None);

        for (kind, media, inside, extension) in [
            ("messageVideo", "video", "video", "mp4"),
            ("messageAnimation", "animation", "animation", "mp4"),
            ("messageAudio", "audio", "audio", "mp3"),
            ("messageVoiceNote", "voice_note", "voice", "ogg"),
            ("messageVideoNote", "video_note", "video", "mp4"),
        ] {
            let found = file_of(&message(json!({"@type":kind, media:{inside:file(7, 5)}})));
            assert_eq!(found.unwrap().extension, extension, "{kind}");
        }
    }

    #[test]
    fn files_of_every_kind_are_listed_in_order_and_once() {
        let of = |id: i64, kind: &str, media: &str| {
            let mut one = message(json!({"@type":kind, media:{media:file(id, 5)}}));
            one["id"] = json!(id);
            one
        };
        let documents = [90, 50, 10].map(|id| of(id, "messageDocument", "document"));
        let films = [80, 70, 60, 20].map(|id| of(id, "messageVideo", "video"));
        let songs = [30].map(|id| of(id, "messageAudio", "audio"));
        let answer = |request: &Value| {
            let all: &[Value] = match request["filter"]["@type"].as_str().unwrap() {
                "searchMessagesFilterDocument" => &documents,
                "searchMessagesFilterPhotoAndVideo" => &films,
                "searchMessagesFilterAudio" => &songs,
                _ => &[],
            };
            let from = request["from_message_id"].as_i64().unwrap();
            let older = |one: &&Value| from == 0 || one["id"].as_i64().unwrap() < from;
            let page: Vec<&Value> = all.iter().filter(older).take(2).collect();
            let next = page.last().map_or(0, |one| one["id"].as_i64().unwrap());
            json!({"@type":"foundChatMessages","messages":page,"next_from_message_id":next})
        };
        let read = |before: Option<i64>| {
            let (mut listing, mut found) = (Listing::new(before), Vec::new());
            let mut stops = Vec::new();
            while let Some(request) = listing.request(42) {
                let given = listing.answered(&answer(&request));
                found.extend(given.iter().map(|file| file.message));
                stops.push((listing.next(), found.len()));
            }
            (found, stops)
        };
        let (found, stops) = read(None);
        assert_eq!(found, [90, 80, 70, 60, 50, 30, 20, 10]);
        // Started again from any stop, it finds the others and only them.
        for (next, given) in stops {
            if next.is_some() {
                assert_eq!(read(next).0, found[given..], "{next:?}");
            }
        }
        // An answer that goes nowhere ends that kind.
        let mut listing = Listing::new(Some(5));
        for _ in 0..FILTERS.len() {
            listing.answered(&json!({"messages":[],"next_from_message_id":5}));
        }
        assert_eq!(listing.next(), None);
    }

    #[test]
    fn what_came_after_a_message_is_found_through_any_page() {
        let of = |id: i64| {
            let mut one =
                message(json!({"@type":"messageDocument","document":{"document":file(id, 5)}}));
            one["id"] = json!(id);
            one
        };
        let mut text = message(json!({"@type":"messageText"}));
        text["id"] = json!(95);
        let mut sending = of(99);
        sending["sending_state"] = json!({"@type":"messageSendingStatePending"});
        let ids = |page: &Newer| {
            page.files
                .iter()
                .map(|file| file.message)
                .collect::<Vec<_>>()
        };
        let first = newer(&json!({"messages":[sending, text, of(90)]}), None, 50);
        assert_eq!(
            (ids(&first), first.newest, first.next),
            (vec![90], Some(95), Some(90))
        );
        // The message it started from may come again.
        let last = newer(
            &json!({"messages":[of(90), of(70), of(50), of(40)]}),
            first.next,
            50,
        );
        assert_eq!((ids(&last), last.next), (vec![70], None));
        let empty = newer(&json!({"messages":[]}), None, 0);
        assert_eq!(
            (empty.files.len(), empty.newest, empty.next),
            (0, None, None)
        );
    }

    #[test]
    fn what_cannot_be_saved_is_left_out() {
        let content = json!({"@type":"messageDocument","document":{"document":file(3, 10)}});
        assert!(file_of(&message(content.clone())).is_some());
        for (field, value) in [
            ("can_be_saved", json!(false)),
            (
                "sending_state",
                json!({"@type":"messageSendingStatePending"}),
            ),
            (
                "self_destruct_type",
                json!({"@type":"messageSelfDestructTypeTimer"}),
            ),
        ] {
            let mut refused = message(content.clone());
            refused[field] = value;
            assert!(file_of(&refused).is_none(), "{field}");
        }
        assert!(file_of(&message(json!({"@type":"messageText"}))).is_none());
        let empty = json!({"@type":"messageDocument","document":{"document":file(3, 0)}});
        assert!(file_of(&message(empty)).is_none());
    }

    #[test]
    fn the_picture_of_a_photo_is_never_the_file_to_import() {
        let size = |id: i64, side: i64| json!({"width":side,"height":side / 2,"photo":file(id, 9)});
        let photo = |sizes: Value| {
            message(
                json!({"@type":"messagePhoto","photo":{"sizes":sizes,"minithumbnail":{"data":"AA"}}}),
            )
        };
        let picture = |message: &Value| Some(picture_of(message)?.0["id"].as_i64().unwrap());
        let whole = photo(json!([
            size(1, 90),
            size(2, 320),
            size(3, 800),
            size(4, 1280)
        ]));
        assert_eq!(picture(&whole), Some(2));
        assert_eq!(picture_of(&whole).unwrap().1["data"], "AA");
        assert_eq!(picture(&photo(json!([size(1, 90), size(2, 320)]))), Some(1));
        assert_eq!(picture(&photo(json!([size(1, 90)]))), None);
    }

    #[test]
    fn other_files_have_a_picture_only_when_telegram_sent_one() {
        let film = |thumbnail: Value| {
            message(
                json!({"@type":"messageVideo","video":{"duration":102,"video":file(5, 9),"thumbnail":thumbnail}}),
            )
        };
        let jpeg = json!({"format":{"@type":"thumbnailFormatJpeg"},"file":file(6, 9)});
        let with = film(jpeg.clone());
        assert_eq!(picture_of(&with).unwrap().0["id"], 6);
        assert_eq!(file_of(&with).unwrap().duration, Some(102));
        assert!(picture_of(&film(Value::Null)).is_none());
        let moving = json!({"format":{"@type":"thumbnailFormatMpeg4"},"file":file(6, 9)});
        assert!(picture_of(&film(moving)).is_none());
        let song = message(
            json!({"@type":"messageAudio","audio":{"audio":file(5, 9),"album_cover_thumbnail":jpeg}}),
        );
        assert!(picture_of(&song).is_none());
    }
}
