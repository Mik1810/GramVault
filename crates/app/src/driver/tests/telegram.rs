//! A Telegram small enough to read: one account, one private channel of its
//! own, documents. It answers the JSON requests the app really makes, so the
//! whole driver runs over it, and it can be made slow or say that the network
//! is gone (it still answers).
use super::*;
use gramvault_telegram::{client::testing::Wire, updates::Observation};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicI64, Ordering},
    },
};

pub(super) const ACCOUNT: i64 = 42;
/// A group of the user, with files of others.
pub(super) const FRIENDS: i64 = -555;
pub(super) const CHAT: i64 = -1_000_000_000_001;
const GROUP: i64 = 1;

/// Unlike in TDLib, ids of files are never shared by two of these: the app
/// keeps some state by file id for the whole process.
static NEXT_FILE: AtomicI64 = AtomicI64::new(1);

/// What Telegram does of a file sent from a message that has it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Copies {
    Sent,
    Refused,
    /// Accepted, and then not sent.
    Failed,
}

struct File {
    bytes: Vec<u8>,
    /// The copy on this PC, once whole.
    path: Option<PathBuf>,
    wanted: bool,
}

struct Message {
    caption: String,
    /// None for the message that says the channel was created.
    file: Option<i64>,
    sending: bool,
}

struct State {
    /// The Saved Messages: the content of each, by id.
    saved: BTreeMap<i64, Value>,
    /// The same of the group.
    friends: BTreeMap<i64, Value>,
    /// TDLib knows the group in this session.
    met: bool,
    /// Its files cannot be saved.
    protected: bool,
    /// The next requests of this kind are refused, for these seconds.
    flood: Option<(&'static str, u32)>,
    files_root: PathBuf,
    files: BTreeMap<i64, File>,
    messages: BTreeMap<i64, Message>,
    hold_downloads: bool,
    hold_sends: bool,
    copies: Copies,
    /// At the next request of this kind the connection goes through these.
    at: Option<(&'static str, &'static [&'static str])>,
    /// Requests of this kind get no answer.
    mute: Option<&'static str>,
    /// Requests of this kind fail, for a while.
    fail: Option<&'static str>,
    /// Gives no messages to who asks for the oldest ones.
    only_newest: bool,
    /// The state of the sign-in.
    auth: Value,
    log: Vec<String>,
}

#[derive(Clone)]
pub(super) struct Telegram {
    state: Arc<Mutex<State>>,
    wire: Wire,
}

impl State {
    fn file(&self, id: i64) -> Value {
        let file = &self.files[&id];
        let size = file.bytes.len();
        let whole = file.path.is_some();
        json!({"@type":"file","id":id,"size":size,"expected_size":size,
            "local":{"@type":"localFile","path":file.path.as_ref().map_or("", |path| path.to_str().unwrap()),
                "is_downloading_active":file.wanted && !whole,"is_downloading_completed":whole,
                "download_offset":0,"downloaded_prefix_size":if whole { size } else { 0 },
                "downloaded_size":if whole { size } else { 0 }},
            "remote":{"@type":"remoteFile","id":format!("r{id}"),"unique_id":format!("test-{id}"),
                "is_uploading_active":false,"is_uploading_completed":true,"uploaded_size":size}})
    }

    fn message(&self, id: i64) -> Value {
        let message = &self.messages[&id];
        let content = match message.file {
            None => json!({"@type":"messageSupergroupChatCreate","title":"Test"}),
            Some(file) => json!({"@type":"messageDocument",
                "document":{"@type":"document","file_name":"f","document":self.file(file)},
                "caption":{"@type":"formattedText","text":message.caption,"entities":[]}}),
        };
        let mut value = json!({"@type":"message","id":id,"chat_id":CHAT,"is_outgoing":true,
            "content":content});
        if message.sending {
            value["sending_state"] = json!({"@type":"messageSendingStatePending","sending_id":1});
        }
        value
    }

    /// The messages of a chat that is not the archive's.
    fn others(&self, chat: &Value) -> Option<&BTreeMap<i64, Value>> {
        match chat.as_i64()? {
            ACCOUNT => Some(&self.saved),
            FRIENDS if self.met => Some(&self.friends),
            _ => None,
        }
    }

    fn saved_message(&self, id: i64) -> Value {
        self.other_message(ACCOUNT, id)
    }

    fn other_message(&self, chat: i64, id: i64) -> Value {
        let all = if chat == ACCOUNT {
            &self.saved
        } else {
            &self.friends
        };
        let mut content = all[&id].clone();
        if let Some(file) = content["document"]["document"].as_i64() {
            content["document"]["document"] = self.file(file);
        }
        json!({"@type":"message","id":id,"chat_id":chat,"date":id >> 20,"can_be_saved":chat == ACCOUNT || !self.protected,
            "content":content})
    }

    fn chat(&self) -> Value {
        let last = self.messages.keys().last().map(|id| self.message(*id));
        json!({"@type":"chat","id":CHAT,"title":"Test","last_message":last,
            "type":{"@type":"chatTypeSupergroup","supergroup_id":GROUP,"is_channel":true}})
    }

    fn fetch(&mut self, id: i64) {
        let path = self.files_root.join(format!("document-{id}"));
        let file = self.files.get_mut(&id).unwrap();
        if file.path.is_none() {
            std::fs::write(&path, &file.bytes).unwrap();
            file.path = Some(path);
        }
        file.wanted = false;
    }

    /// Final ids are multiples of 2^20, as on a server; local ones are not.
    fn next_final(&self) -> i64 {
        let last = self.messages.keys().last().copied().unwrap_or(0);
        ((last >> 20) + 1) << 20
    }

    fn confirm(&mut self, sending: i64) -> Value {
        let mut message = self.messages.remove(&sending).unwrap();
        message.sending = false;
        let id = self.next_final();
        self.messages.insert(id, message);
        json!({"@type":"updateMessageSendSucceeded","old_message_id":sending,"message":self.message(id)})
    }

    fn answer(&mut self, request: Value) -> Vec<Value> {
        let kind = request["@type"].as_str().unwrap().to_owned();
        self.log.push(kind.clone());
        if self.mute == Some(kind.as_str()) {
            return Vec::new();
        }
        if self.fail == Some(kind.as_str()) {
            return vec![json!({"@type":"error","code":500,"message":"Internal"})];
        }
        if let Some((_, seconds)) = self.flood.take_if(|(at, _)| *at == kind) {
            let message = format!("Too Many Requests: retry after {seconds}");
            return vec![json!({"@type":"error","code":429,"message":message})];
        }
        let ok = || json!({"@type":"ok"});
        let missing = || json!({"@type":"error","code":404,"message":"Not Found"});
        let file = request["file_id"].as_i64().unwrap_or(0);
        let one = match kind.as_str() {
            "getAuthorizationState" => self.auth.clone(),
            // A scan, or a number in a session where a code was asked for.
            "requestQrCodeAuthentication" => {
                self.auth = qr_code(1);
                return vec![ok(), authorization(&self.auth)];
            }
            "setAuthenticationPhoneNumber" => {
                if self.auth["@type"] != "authorizationStateWaitPhoneNumber" {
                    return vec![json!({"@type":"error","code":400,"message":"Unexpected"})];
                }
                self.auth = json!({"@type":"authorizationStateWaitPassword","password_hint":""});
                return vec![ok(), authorization(&self.auth)];
            }
            "getMe" => json!({"@type":"user","id":ACCOUNT}),
            "close" => return vec![closed()],
            "logOut" => {
                // Not signed in yet: the next session asks from the start.
                if self.auth["@type"] != "authorizationStateReady" {
                    self.auth = json!({"@type":"authorizationStateWaitPhoneNumber"});
                }
                return vec![closed()];
            }
            // Its only channel, as if made now.
            "createNewSupergroupChat" => self.chat(),
            "getChat" if request["chat_id"] == CHAT => self.chat(),
            "getSupergroup" => json!({"@type":"supergroup","id":GROUP,"is_channel":true,
                "status":{"@type":"chatMemberStatusCreator","is_member":true}}),
            "getChatMember" => json!({"@type":"chatMember",
                "member_id":{"@type":"messageSenderUser","user_id":ACCOUNT},
                "status":{"@type":"chatMemberStatusCreator","is_member":true}}),
            "createPrivateChat" if request["user_id"] == ACCOUNT => json!({"@type":"chat",
                "id":ACCOUNT,"title":"Me","positions":[],
                "type":{"@type":"chatTypePrivate","user_id":ACCOUNT}}),
            "getChat" if request["chat_id"] == FRIENDS && self.met => friends(),
            "getChat" if request["chat_id"] == FRIENDS => missing(),
            "loadChats" => {
                let first = !std::mem::replace(&mut self.met, true);
                match first {
                    true => return vec![ok(), json!({"@type":"updateNewChat","chat":friends()})],
                    false => missing(),
                }
            }
            "getChatMessageByDate" => {
                let chat = request["chat_id"].as_i64().unwrap();
                let date = request["date"].as_i64().unwrap();
                let all = self.others(&request["chat_id"]).unwrap();
                match all.range(..(date + 1) << 20).next_back() {
                    Some((id, _)) => self.other_message(chat, *id),
                    None => missing(),
                }
            }
            "searchChatMessages" if self.others(&request["chat_id"]).is_some() => {
                let chat = request["chat_id"].as_i64().unwrap();
                let from = request["from_message_id"].as_i64().unwrap();
                let kinds: &[&str] = match request["filter"]["@type"].as_str().unwrap() {
                    "searchMessagesFilterDocument" => &["messageDocument"],
                    "searchMessagesFilterPhotoAndVideo" => &["messagePhoto", "messageVideo"],
                    "searchMessagesFilterAudio" => &["messageAudio"],
                    "searchMessagesFilterVoiceAndVideoNote" => {
                        &["messageVoiceNote", "messageVideoNote"]
                    }
                    "searchMessagesFilterAnimation" => &["messageAnimation"],
                    "searchMessagesFilterVideoNote" => &["messageVideoNote"],
                    "searchMessagesFilterVoiceNote" => &["messageVoiceNote"],
                    other => panic!("the scripted Telegram does not know {other}"),
                };
                let wanted = |content: &Value| kinds.iter().any(|kind| content["@type"] == *kind);
                let all = self.others(&request["chat_id"]).unwrap();
                let ids = (all.iter().rev())
                    .filter(|(id, content)| (from == 0 || **id < from) && wanted(content))
                    .map(|(id, _)| *id);
                // Fewer than asked for, as Telegram may do.
                let ids: Vec<i64> = ids.take(3).collect();
                let next = ids.last().copied().unwrap_or(0);
                let found: Vec<Value> =
                    ids.iter().map(|id| self.other_message(chat, *id)).collect();
                json!({"@type":"foundChatMessages","total_count":found.len(),"messages":found,
                    "next_from_message_id":next})
            }
            "getMessage" if self.others(&request["chat_id"]).is_some() => {
                let chat = request["chat_id"].as_i64().unwrap();
                let all = self.others(&request["chat_id"]).unwrap();
                match request["message_id"].as_i64() {
                    Some(id) if all.contains_key(&id) => self.other_message(chat, id),
                    _ => missing(),
                }
            }
            "getChatHistory" if request["chat_id"] == ACCOUNT => {
                let from = request["from_message_id"].as_i64().unwrap();
                let ids = self
                    .saved
                    .keys()
                    .rev()
                    .filter(|id| from == 0 || **id <= from);
                // Fewer than asked for, and with the one it starts from.
                let found: Vec<Value> = ids.take(2).map(|id| self.saved_message(*id)).collect();
                json!({"@type":"messages","total_count":found.len(),"messages":found})
            }
            "getChatHistory" => {
                let from = request["from_message_id"].as_i64().unwrap();
                let limit = request["limit"].as_u64().unwrap() as usize;
                let newer = request["offset"].as_i64().unwrap().unsigned_abs() as usize;
                let ids: Vec<i64> = if newer > 0 && self.only_newest {
                    Vec::new()
                } else if newer > 0 {
                    // The one it starts from and those after it, newest first.
                    let after = self.messages.range(from..).map(|(id, _)| *id);
                    let mut ids: Vec<i64> = after.take(newer.min(limit)).collect();
                    ids.reverse();
                    ids
                } else {
                    let end = if from == 0 { i64::MAX } else { from };
                    let older = self.messages.range(..end).rev().take(limit);
                    older.map(|(id, _)| *id).collect()
                };
                let found: Vec<Value> = ids.iter().map(|id| self.message(*id)).collect();
                json!({"@type":"messages","total_count":found.len(),"messages":found})
            }
            "getMessage" => match request["message_id"].as_i64() {
                Some(id) if self.messages.contains_key(&id) => self.message(id),
                _ => missing(),
            },
            "getChatSparseMessagePositions" => {
                let documents: Vec<i64> = (self.messages.iter().rev())
                    .filter(|(_, message)| message.file.is_some() && !message.sending)
                    .map(|(id, _)| *id)
                    .collect();
                let from = request["from_message_id"].as_i64().unwrap();
                let found: Vec<Value> = documents
                    .iter()
                    .filter(|id| **id < from)
                    .map(|id| json!({"@type":"messagePosition","message_id":id}))
                    .collect();
                json!({"@type":"messagePositions","total_count":documents.len(),"positions":found})
            }
            "getFile" if self.files.contains_key(&file) => self.file(file),
            "downloadFile" if self.files.contains_key(&file) => {
                self.log.push(format!("download {file}"));
                let wanted = self.files.get_mut(&file).unwrap();
                wanted.wanted = true;
                // The copy it was sent from may have been moved away since.
                wanted.path.take_if(|path| !path.is_file());
                if !self.hold_downloads {
                    self.fetch(file);
                }
                self.file(file)
            }
            "cancelDownloadFile" => {
                if let Some(file) = self.files.get_mut(&file) {
                    file.wanted = false;
                }
                ok()
            }
            "deleteFile" => {
                if let Some(path) = self.files.get_mut(&file).and_then(|file| file.path.take()) {
                    let _ = std::fs::remove_file(path);
                }
                ok()
            }
            "sendMessage" => return self.send(&request),
            "deleteMessages" => {
                let ids = request["message_ids"].as_array().unwrap();
                for id in ids.iter().filter_map(Value::as_i64) {
                    self.messages.remove(&id);
                }
                let gone = json!({"@type":"updateDeleteMessages","chat_id":CHAT,
                    "message_ids":ids,"is_permanent":true,"from_cache":false});
                return vec![ok(), gone];
            }
            "getNetworkStatistics" => json!({"@type":"networkStatistics","entries":[]}),
            "getStorageStatistics" | "optimizeStorage" => {
                json!({"@type":"storageStatistics","size":0})
            }
            "openChat" | "closeChat" | "setNetworkType" => ok(),
            other => panic!("the scripted Telegram does not know {other}"),
        };
        let mut said = vec![one];
        if let Some((_, states)) = self.at.take_if(|(at, _)| *at == kind) {
            said.extend(states.iter().map(|state| connection(state)));
        }
        said
    }

    fn send(&mut self, request: &Value) -> Vec<Value> {
        let content = &request["input_message_content"];
        let input = &content["document"]["document"];
        let copied = input["id"].as_i64();
        if copied.is_some() && self.copies == Copies::Refused {
            return vec![json!({"@type":"error","code":400,"message":"Wrong file identifier"})];
        }
        let file = copied.unwrap_or_else(|| {
            let path = PathBuf::from(input["path"].as_str().unwrap());
            let file = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
            let whole = File {
                bytes: std::fs::read(&path).unwrap(),
                path: Some(path),
                wanted: false,
            };
            self.files.insert(file, whole);
            file
        });
        if copied.is_some() {
            self.log.push("copy".into());
        }
        if let Some(picture) = content["document"]["thumbnail"]["thumbnail"]["path"].as_str() {
            assert!(Path::new(picture).is_file());
            let name = Path::new(input["path"].as_str().unwrap()).file_name();
            let name = name.and_then(|name| name.to_str()).unwrap();
            self.log.push(format!("picture of {name}"));
        }
        let sending = self.messages.keys().last().copied().unwrap_or(0) + 1;
        self.messages.insert(
            sending,
            Message {
                caption: content["caption"]["text"].as_str().unwrap().to_owned(),
                file: Some(file),
                sending: true,
            },
        );
        let pending = self.message(sending);
        let mut said = vec![
            pending.clone(),
            json!({"@type":"updateNewMessage","message":pending}),
        ];
        if copied.is_some() && self.copies == Copies::Failed {
            said.push(
                json!({"@type":"updateMessageSendFailed","old_message_id":sending,
                "message":pending}),
            );
        } else if !self.hold_sends {
            said.push(self.confirm(sending));
        }
        said
    }
}

fn friends() -> Value {
    json!({"@type":"chat","id":FRIENDS,"title":"Friends",
        "type":{"@type":"chatTypeBasicGroup","basic_group_id":555},
        "positions":[{"list":{"@type":"chatListMain"},"order":"7"}]})
}

fn connection(state: &str) -> Value {
    json!({"@type":"updateConnectionState","state":{"@type":state}})
}

fn authorization(state: &Value) -> Value {
    json!({"@type":"updateAuthorizationState","authorization_state":state})
}

fn qr_code(turn: u32) -> Value {
    json!({"@type":"authorizationStateWaitOtherDeviceConfirmation",
        "link":format!("tg://login?token=made-up-{turn}")})
}

fn closed() -> Value {
    authorization(&json!({"@type":"authorizationStateClosed"}))
}

impl Telegram {
    /// Its channel is empty but for its own creation, and it is connected.
    pub(super) fn new() -> Self {
        let created = Message {
            caption: String::new(),
            file: None,
            sending: false,
        };
        let telegram = Self {
            state: Arc::new(Mutex::new(State {
                saved: BTreeMap::new(),
                friends: BTreeMap::new(),
                met: false,
                protected: false,
                flood: None,
                files_root: PathBuf::new(),
                files: BTreeMap::new(),
                messages: BTreeMap::from([(1 << 20, created)]),
                hold_downloads: false,
                hold_sends: false,
                copies: Copies::Sent,
                at: None,
                mute: None,
                fail: None,
                only_newest: false,
                auth: json!({"@type":"authorizationStateReady"}),
                log: Vec::new(),
            })),
            wire: Wire::default(),
        };
        telegram.connection("connectionStateReady");
        telegram
    }

    /// The same account and channel, for an app that was started again.
    pub(super) fn again(&self) -> Self {
        let telegram = Self {
            state: self.state.clone(),
            wire: Wire::default(),
        };
        telegram.connection("connectionStateReady");
        telegram
    }

    /// The same account and channel on another PC, without any copy there.
    pub(super) fn elsewhere(&self) -> Self {
        for file in self.lock().files.values_mut() {
            file.path = None;
        }
        self.again()
    }

    pub(super) async fn sign_in(&self, data_root: &Path, profile: Uuid) -> LiveSession {
        struct Sink;
        impl gramvault_telegram::updates::ObservationSink for Sink {
            fn commit(
                &mut self,
                _: &Observation,
            ) -> Result<(), gramvault_telegram::requests::Error> {
                Ok(())
            }
        }
        let state = self.state.clone();
        let answer = move |request| state.lock().unwrap().answer(request);
        let opened = gramvault_telegram::client::testing::open(self.wire.clone(), answer, Sink)
            .await
            .unwrap();
        let live = LiveSession::scripted(opened, data_root, profile)
            .await
            .unwrap();
        self.lock().files_root = live.files_directory();
        live
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub(super) fn connection(&self, state: &'static str) {
        self.wire.push(connection(state));
    }

    /// The connection goes through `states` right after the answer to the
    /// next request of this kind.
    pub(super) fn connection_at(&self, kind: &'static str, states: &'static [&'static str]) {
        self.lock().at = Some((kind, states));
    }

    /// Leaves the requests of this kind without an answer.
    pub(super) fn mute(&self, kind: Option<&'static str>) {
        self.lock().mute = kind;
    }

    /// Answers the requests of this kind with an error that passes.
    pub(super) fn fail(&self, kind: Option<&'static str>) {
        self.lock().fail = kind;
    }

    pub(super) fn hold_downloads(&self, hold: bool) {
        let mut state = self.lock();
        state.hold_downloads = hold;
        if !hold {
            let wanted = |(id, file): (&i64, &File)| file.wanted.then_some(*id);
            for id in state.files.iter().filter_map(wanted).collect::<Vec<_>>() {
                state.fetch(id);
            }
        }
    }

    /// While held, what is sent stays on its way.
    pub(super) fn hold_sends(&self, hold: bool) {
        let mut state = self.lock();
        state.hold_sends = hold;
        if !hold {
            let sending = |(id, message): (&i64, &Message)| message.sending.then_some(*id);
            for id in state
                .messages
                .iter()
                .filter_map(sending)
                .collect::<Vec<_>>()
            {
                let update = state.confirm(id);
                self.wire.push(update);
            }
        }
    }

    /// How many times the file of a saved message was downloaded.
    pub(super) fn downloads(&self, message: i64) -> usize {
        let file = self.lock().saved[&message]["document"]["document"].clone();
        self.asked(&format!("download {file}"))
    }

    pub(super) fn copies(&self, copies: Copies) {
        self.lock().copies = copies;
    }

    /// How many messages are on their way.
    pub(super) fn sending(&self) -> usize {
        let state = self.lock();
        let sending = state.messages.values().filter(|message| message.sending);
        sending.count()
    }

    fn save(&self, content: Value) -> i64 {
        let mut state = self.lock();
        let id = state.saved.keys().last().copied().unwrap_or(0) + (1 << 20);
        state.saved.insert(id, content);
        let message = state.saved_message(id);
        self.wire
            .push(json!({"@type":"updateNewMessage","message":message}));
        id
    }

    /// A message with a file in the Saved Messages. Gives its id.
    pub(super) fn save_file(&self, name: &str, bytes: &[u8]) -> i64 {
        let content = self.document(name, bytes);
        self.save(content)
    }

    /// The same in the group, where messages are numbered from the start too.
    pub(super) fn share_file(&self, name: &str, bytes: &[u8]) -> i64 {
        let content = self.document(name, bytes);
        let mut state = self.lock();
        let id = state.friends.keys().last().copied().unwrap_or(0) + (1 << 20);
        state.friends.insert(id, content);
        id
    }

    /// As `save_file`, and Telegram has a small picture of it.
    pub(super) fn save_pictured(&self, name: &str, bytes: &[u8]) -> i64 {
        let mut content = self.document(name, bytes);
        content["document"]["thumbnail"] =
            json!({"format":{"@type":"thumbnailFormatJpeg"},"file":{"id":1}});
        self.save(content)
    }

    pub(super) fn protect(&self) {
        self.lock().protected = true;
    }

    /// TDLib starts again, and knows no chat until it loads the lists.
    pub(super) fn forget_chats(&self) {
        self.lock().met = false;
    }

    fn document(&self, name: &str, bytes: &[u8]) -> Value {
        let file = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        let whole = File {
            bytes: bytes.to_vec(),
            path: None,
            wanted: false,
        };
        self.lock().files.insert(file, whole);
        json!({"@type":"messageDocument",
            "document":{"@type":"document","file_name":name,"document":file},
            "caption":{"@type":"formattedText","text":""}})
    }

    /// One without a file.
    pub(super) fn save_text(&self) -> i64 {
        self.save(json!({"@type":"messageText"}))
    }

    pub(super) fn saved(&self) -> usize {
        self.lock().saved.len()
    }

    pub(super) fn unsave(&self, message: i64) {
        self.lock().saved.remove(&message);
    }

    /// The next request of this kind is refused, for these seconds.
    pub(super) fn flood(&self, kind: &'static str, seconds: u32) {
        self.lock().flood = Some((kind, seconds));
    }

    pub(super) fn only_newest(&self) {
        self.lock().only_newest = true;
    }

    /// `count` more documents in the channel, newer than all it has.
    pub(super) fn bury(&self, count: i64) {
        let file = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        let whole = File {
            bytes: b"other".to_vec(),
            path: None,
            wanted: false,
        };
        let mut state = self.lock();
        state.files.insert(file, whole);
        let first = state.next_final();
        for index in 0..count {
            let message = Message {
                caption: String::new(),
                file: Some(file),
                sending: false,
            };
            state.messages.insert(first + (index << 20), message);
        }
    }

    /// The session ends from another device.
    /// Nobody signed in on this PC yet.
    pub(super) fn signed_out() -> Self {
        let telegram = Self::new();
        telegram.lock().auth = json!({"@type":"authorizationStateWaitPhoneNumber"});
        telegram
    }

    /// The code expired and TDLib has another.
    pub(super) fn renew_code(&self) {
        let code = qr_code(2);
        self.lock().auth = code.clone();
        self.wire.push(authorization(&code));
    }

    /// The code was confirmed on the phone; with a password, that comes next.
    pub(super) fn scan(&self, password: bool) {
        let state = if password {
            json!({"@type":"authorizationStateWaitPassword","password_hint":""})
        } else {
            json!({"@type":"authorizationStateReady"})
        };
        self.lock().auth = state.clone();
        self.wire.push(authorization(&state));
    }

    pub(super) fn end_session(&self) {
        self.wire.push(closed());
    }

    /// Every document in the channel gives other bytes, as many as before.
    pub(super) fn spoil(&self) {
        for file in self.lock().files.values_mut() {
            file.bytes.iter_mut().for_each(|byte| *byte ^= 1);
        }
    }

    /// Whether any document in the channel has these bytes in it.
    #[cfg(windows)]
    pub(super) fn holds(&self, bytes: &[u8]) -> bool {
        let state = self.lock();
        let mut files = state.files.values();
        files.any(|file| file.bytes.windows(bytes.len()).any(|found| found == bytes))
    }

    /// Whether the archive's channel has a document with just these bytes.
    pub(super) fn received(&self, bytes: &[u8]) -> bool {
        let state = self.lock();
        let mut files = state.messages.values().filter_map(|message| message.file);
        files.any(|file| state.files[&file].bytes == bytes)
    }

    /// How many requests of this kind were made so far.
    pub(super) fn asked(&self, kind: &str) -> usize {
        self.lock()
            .log
            .iter()
            .filter(|asked| *asked == kind)
            .count()
    }
}
