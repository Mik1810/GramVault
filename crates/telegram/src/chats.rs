//! Ordered chat discovery from loadChats/updates, including the archive.
use crate::requests::{Error, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

const MAX_CHATS: usize = 10000;
/// The blurred copy of a photo is about a kilobyte of base64.
const MAX_BLURRED: usize = 4096;
/// Telegram's own colours; the others are made of these.
const COLORS: i64 = 7;
type SortKey = (u8, Reverse<i64>, Reverse<i64>);

#[derive(Deserialize)]
struct WireChat {
    id: i64,
    title: String,
    #[serde(rename = "type")]
    kind: Value,
    positions: Vec<Value>,
    #[serde(default)]
    has_protected_content: bool,
    #[serde(default)]
    accent_color_id: i64,
    #[serde(default)]
    photo: Value,
    #[serde(default)]
    last_message: Value,
}

#[derive(Clone)]
pub struct ChannelSummary {
    pub chat_id: i64,
    pub title: String,
    /// Which of Telegram's seven colours stands behind the initials.
    pub color: u8,
    /// When the last message was sent, in seconds from 1970.
    pub last_message: Option<i64>,
    pub photo: Option<ChatPhoto>,
}
impl fmt::Debug for ChannelSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChannelSummary([REDACTED])")
    }
}

/// What a chat is, for who chooses one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Private,
    Group,
    Channel,
}

/// A chat whose files can be looked at.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ChatSummary {
    pub chat_id: i64,
    /// Empty for an account that was deleted.
    pub title: String,
    pub kind: ChatKind,
    /// Its files cannot be saved.
    pub protected: bool,
    /// Which of Telegram's seven colours stands behind the initials.
    pub color: u8,
    pub photo: Option<ChatPhoto>,
}
impl fmt::Debug for ChatSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChatSummary([REDACTED])")
    }
}

/// The small photo of a chat.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ChatPhoto {
    /// TDLib's number for it, in this session.
    #[serde(skip)]
    pub file: i32,
    /// The blurred copy that comes with the chat, in base64.
    pub blurred: Option<String>,
}
impl ChatPhoto {
    /// None without a photo, or with one that is not understood: a list of
    /// chats does not fail for it.
    fn read(photo: &Value) -> Option<Self> {
        let file = photo["small"]["id"].as_i64()?;
        let blurred = photo["minithumbnail"]["data"].as_str().filter(|data| {
            data.len() <= MAX_BLURRED
                && (data.bytes()).all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
        });
        Some(Self {
            file: i32::try_from(file).ok().filter(|file| *file > 0)?,
            blurred: blurred.map(str::to_owned),
        })
    }
}

fn sent(message: &Value) -> Option<i64> {
    message["date"].as_i64().filter(|date| *date > 0)
}

struct Record {
    title: String,
    /// None for a secret chat, that only its device can read.
    kind: Option<ChatKind>,
    protected: bool,
    supergroup_id: Option<i64>,
    accent: i64,
    photo: Option<ChatPhoto>,
    last_message: Option<i64>,
}

#[derive(Default)]
pub struct ChannelDirectory {
    chats: HashMap<i64, Record>,
    positions: HashMap<i64, [i64; 2]>,
    ordered: BTreeSet<SortKey>,
    loaded: [bool; 2],
    /// Supergroups whose creator is this account, from `updateSupergroup`.
    created: HashSet<i64>,
    /// Which of the seven colours the other ones stand for.
    accents: HashMap<i64, u8>,
}

impl ChannelDirectory {
    pub fn is_complete(&self) -> bool {
        self.loaded.iter().all(|done| *done)
    }

    pub fn load_request(&self) -> Result<Option<Request>, Error> {
        let Some(list) = self.loaded.iter().position(|done| !done) else {
            return Ok(None);
        };
        Ok(Some(Request::new(
            json!({"@type":"loadChats","chat_list":{"@type":if list==0 {"chatListMain"}else{"chatListArchive"}},"limit":200}),
        )?))
    }

    /// A short load is not the end: only TDLib's documented 404 completes a list.
    pub fn load_finished(&mut self, outcome: Result<(), Error>) -> Result<(), Error> {
        match outcome {
            Ok(()) => Ok(()),
            Err(Error::TdLib { code: 404, .. }) => {
                if let Some(list) = self.loaded.iter().position(|done| !done) {
                    self.loaded[list] = true;
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub fn observe(&mut self, update: &Value) -> Result<(), Error> {
        match update["@type"].as_str() {
            Some("updateNewChat") => {
                let chat: WireChat = serde_json::from_value(update["chat"].clone())
                    .map_err(|_| Error::InvalidEnvelope)?;
                if chat.id == 0
                    || chat.title.len() > 16384
                    || (self.chats.len() >= MAX_CHATS && !self.chats.contains_key(&chat.id))
                {
                    return Err(Error::InvalidEnvelope);
                }
                let kind = match chat.kind["@type"].as_str() {
                    Some("chatTypeSupergroup") => match chat.kind["is_channel"].as_bool() {
                        Some(true) => Some(ChatKind::Channel),
                        Some(false) => Some(ChatKind::Group),
                        None => return Err(Error::InvalidEnvelope),
                    },
                    Some("chatTypePrivate") => Some(ChatKind::Private),
                    Some("chatTypeBasicGroup") => Some(ChatKind::Group),
                    Some("chatTypeSecret") => None,
                    _ => return Err(Error::InvalidEnvelope),
                };
                let supergroup_id = chat.kind["supergroup_id"].as_i64().filter(|id| *id > 0);
                for position in &chat.positions {
                    self.position(chat.id, position)?;
                }
                self.chats.insert(
                    chat.id,
                    Record {
                        title: chat.title,
                        kind,
                        protected: chat.has_protected_content,
                        supergroup_id,
                        accent: chat.accent_color_id,
                        photo: ChatPhoto::read(&chat.photo),
                        last_message: sent(&chat.last_message),
                    },
                );
            }
            Some("updateSupergroup") => {
                let group = &update["supergroup"];
                let id = group["id"]
                    .as_i64()
                    .filter(|id| *id > 0)
                    .ok_or(Error::InvalidEnvelope)?;
                let creator = group["status"]["@type"] == "chatMemberStatusCreator"
                    && group["status"]["is_member"] == true;
                if creator {
                    if self.created.len() >= MAX_CHATS && !self.created.contains(&id) {
                        return Err(Error::Backpressure);
                    }
                    self.created.insert(id);
                } else {
                    self.created.remove(&id);
                }
            }
            Some("updateChatPosition") => {
                let id = update["chat_id"]
                    .as_i64()
                    .filter(|id| *id != 0)
                    .ok_or(Error::InvalidEnvelope)?;
                self.position(id, &update["position"])?;
            }
            Some("updateChatTitle") => {
                let id = update["chat_id"].as_i64().ok_or(Error::InvalidEnvelope)?;
                let title = update["title"]
                    .as_str()
                    .filter(|title| title.len() <= 16384)
                    .ok_or(Error::InvalidEnvelope)?;
                if let Some(chat) = self.chats.get_mut(&id) {
                    chat.title = title.into();
                }
            }
            Some("updateChatPhoto") => {
                if let Some(chat) = self.known(update) {
                    chat.photo = ChatPhoto::read(&update["photo"]);
                }
            }
            Some("updateChatLastMessage") => {
                if let Some(chat) = self.known(update) {
                    chat.last_message = sent(&update["last_message"]);
                }
            }
            Some("updateChatAccentColors") => {
                if let (Some(accent), Some(chat)) =
                    (update["accent_color_id"].as_i64(), self.known(update))
                {
                    chat.accent = accent;
                }
            }
            Some("updateAccentColors") => {
                let colors = update["colors"].as_array().into_iter().flatten();
                self.accents = colors
                    .take(1000)
                    .filter_map(|color| {
                        let like = color["built_in_accent_color_id"].as_i64();
                        let like = like.filter(|like| (0..COLORS).contains(like))?;
                        Some((color["id"].as_i64()?, like as u8))
                    })
                    .collect();
            }
            Some("updateChatHasProtectedContent") => {
                let id = update["chat_id"].as_i64().ok_or(Error::InvalidEnvelope)?;
                let protected =
                    (update["has_protected_content"].as_bool()).ok_or(Error::InvalidEnvelope)?;
                if let Some(chat) = self.chats.get_mut(&id) {
                    chat.protected = protected;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn known(&mut self, update: &Value) -> Option<&mut Record> {
        self.chats.get_mut(&update["chat_id"].as_i64()?)
    }

    /// The small photo of a chat.
    pub fn photo(&self, chat: i64) -> Option<&ChatPhoto> {
        self.chats.get(&chat)?.photo.as_ref()
    }

    fn color(&self, accent: i64) -> u8 {
        let known = self.accents.get(&accent).copied();
        known.unwrap_or(accent.rem_euclid(COLORS) as u8)
    }

    /// Every chat in the lists of the user, in their order, but for the
    /// secret ones.
    pub fn all(&self) -> Vec<ChatSummary> {
        let mut seen = HashSet::new();
        let ids = self.ordered.iter().map(|(_, _, Reverse(id))| *id);
        ids.filter(|id| seen.insert(*id))
            .filter_map(|chat_id| {
                let chat = self.chats.get(&chat_id)?;
                Some(ChatSummary {
                    chat_id,
                    title: chat.title.clone(),
                    kind: chat.kind?,
                    protected: chat.protected,
                    color: self.color(chat.accent),
                    photo: chat.photo.clone(),
                })
            })
            .collect()
    }

    fn position(&mut self, id: i64, position: &Value) -> Result<(), Error> {
        let list = match position["list"]["@type"].as_str() {
            Some("chatListMain") => 0,
            Some("chatListArchive") => 1,
            Some("chatListFolder") => return Ok(()),
            _ => return Err(Error::InvalidEnvelope),
        };
        // int64 is a decimal JSON string in the TDLib wire format. Never f64.
        let order = position["order"]
            .as_str()
            .and_then(|order| order.parse::<i64>().ok())
            .filter(|order| *order >= 0)
            .ok_or(Error::InvalidEnvelope)?;
        if self.positions.len() >= MAX_CHATS && !self.positions.contains_key(&id) {
            return Err(Error::Backpressure);
        }
        let orders = self.positions.entry(id).or_default();
        if orders[list] > 0 {
            self.ordered
                .remove(&(list as u8, Reverse(orders[list]), Reverse(id)));
        }
        orders[list] = order;
        if order > 0 {
            self.ordered
                .insert((list as u8, Reverse(order), Reverse(id)));
        }
        Ok(())
    }

    /// Channels left out of `page` because this account did not create them.
    pub fn not_owned(&self) -> usize {
        self.chats
            .values()
            .filter(|chat| {
                chat.kind == Some(ChatKind::Channel)
                    && !chat
                        .supergroup_id
                        .is_some_and(|group| self.created.contains(&group))
            })
            .count()
    }

    /// Candidate channels only: channels this account created and still
    /// belongs to. Permissions must still be freshly validated by Session
    /// before selection or sending.
    pub fn page(&self, offset: usize, limit: usize) -> Result<Vec<ChannelSummary>, Error> {
        if limit == 0 || limit > 1000 {
            return Err(Error::InvalidRequest);
        }
        let owned = |id: &i64| {
            self.chats.get(id).filter(|chat| {
                chat.kind == Some(ChatKind::Channel)
                    && chat
                        .supergroup_id
                        .is_some_and(|group| self.created.contains(&group))
            })
        };
        // Ordered as in Telegram's chat lists; then channels that have no
        // position there yet (a channel just created, still without messages).
        let mut unplaced: Vec<i64> = self
            .chats
            .keys()
            .filter(|id| {
                owned(id).is_some()
                    && !self
                        .positions
                        .get(id)
                        .is_some_and(|orders| orders.iter().any(|order| *order > 0))
            })
            .copied()
            .collect();
        unplaced.sort_unstable_by_key(|id| Reverse(*id));
        let ids = self
            .ordered
            .iter()
            .map(|(_, _, Reverse(id))| *id)
            .chain(unplaced);
        let mut seen = HashSet::new();
        let mut skipped = 0;
        let mut output = Vec::new();
        for id in ids {
            let Some(chat) = owned(&id) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            if skipped < offset {
                skipped += 1;
                continue;
            }
            output.push(ChannelSummary {
                chat_id: id,
                title: chat.title.clone(),
                color: self.color(chat.accent),
                last_message: chat.last_message,
                photo: chat.photo.clone(),
            });
            if output.len() == limit {
                break;
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chat(id: i64, order: &str, list: &str) -> Value {
        json!({"@type":"updateNewChat","chat":{"id":id,"title":"private title","type":{"@type":"chatTypeSupergroup","supergroup_id":-id,"is_channel":true},"positions":[{"list":{"@type":list},"order":order}]}})
    }
    fn status(id: i64, status: Value) -> Value {
        json!({"@type":"updateSupergroup","supergroup":{"id":-id,"is_channel":true,"status":status}})
    }
    fn owned(directory: &mut ChannelDirectory, id: i64) {
        directory
            .observe(&status(
                id,
                json!({"@type":"chatMemberStatusCreator","is_member":true}),
            ))
            .unwrap();
    }
    #[test]
    fn ordering_preserves_int64_precision_and_archive_candidates() {
        let mut directory = ChannelDirectory::default();
        for id in [-10, -20, -30] {
            owned(&mut directory, id);
        }
        directory
            .observe(&chat(-10, "9223372036854775806", "chatListMain"))
            .unwrap();
        directory
            .observe(&chat(-20, "9223372036854775807", "chatListMain"))
            .unwrap();
        directory
            .observe(&chat(-30, "9223372036854775807", "chatListArchive"))
            .unwrap();
        let ids: Vec<_> = directory
            .page(0, 10)
            .unwrap()
            .iter()
            .map(|chat| chat.chat_id)
            .collect();
        assert_eq!(ids, vec![-20, -10, -30]);
        assert_eq!(directory.page(1, 1).unwrap()[0].chat_id, -10);
        assert!(!format!("{:?}", directory.page(0, 1).unwrap()).contains("private title"));
        directory.observe(&json!({"@type":"updateChatPosition","chat_id":-20,"position":{"list":{"@type":"chatListMain"},"order":"0"}})).unwrap();
        assert_eq!(directory.page(0, 1).unwrap()[0].chat_id, -10);
    }
    #[test]
    fn short_loads_are_not_mistaken_for_end_and_float_orders_are_rejected() {
        let mut directory = ChannelDirectory::default();
        directory.load_finished(Ok(())).unwrap();
        assert!(!directory.is_complete());
        for _ in 0..2 {
            directory
                .load_finished(Err(Error::TdLib {
                    code: 404,
                    class: crate::requests::ErrorClass::Parameters,
                    wait: None,
                }))
                .unwrap();
        }
        assert!(directory.is_complete());
        assert!(directory.load_request().unwrap().is_none());
        let mut bad = chat(-10, "1", "chatListMain");
        bad["chat"]["positions"][0]["order"] = json!(9007199254740992.0);
        assert!(directory.observe(&bad).is_err());
    }
    #[test]
    fn only_channels_created_by_this_account_are_listed() {
        let mut directory = ChannelDirectory::default();
        for id in [-10, -20, -30, -40] {
            directory.observe(&chat(id, "5", "chatListMain")).unwrap();
        }
        owned(&mut directory, -10);
        directory
            .observe(&status(-20, json!({"@type":"chatMemberStatusAdministrator","rights":{"can_post_messages":true}})))
            .unwrap();
        directory
            .observe(&status(-30, json!({"@type":"chatMemberStatusMember"})))
            .unwrap();
        // Created but left: not usable any more.
        directory
            .observe(&status(
                -40,
                json!({"@type":"chatMemberStatusCreator","is_member":false}),
            ))
            .unwrap();
        let ids: Vec<_> = directory
            .page(0, 10)
            .unwrap()
            .iter()
            .map(|chat| chat.chat_id)
            .collect();
        assert_eq!(ids, vec![-10]);
        // Ownership transferred away: the channel leaves the list.
        directory
            .observe(&status(-10, json!({"@type":"chatMemberStatusAdministrator","rights":{"can_post_messages":true}})))
            .unwrap();
        assert!(directory.page(0, 10).unwrap().is_empty());
    }
    #[test]
    fn a_channel_comes_with_its_look() {
        let mut directory = ChannelDirectory::default();
        owned(&mut directory, -10);
        let mut new = chat(-10, "5", "chatListMain");
        new["chat"]["accent_color_id"] = json!(12);
        new["chat"]["last_message"] = json!({"@type":"message","date":1700000000});
        new["chat"]["photo"] =
            json!({"small":{"id":31},"minithumbnail":{"data":"/9j/4AA="},"has_animation":false});
        directory.observe(&new).unwrap();
        directory
            .observe(&json!({"@type":"updateAccentColors","colors":[{"id":12,"built_in_accent_color_id":3}]}))
            .unwrap();
        let look = |directory: &ChannelDirectory| {
            let one = directory.page(0, 10).unwrap().remove(0);
            let photo = one.photo.map(|photo| (photo.file, photo.blurred));
            (one.color, one.last_message, photo)
        };
        assert_eq!(
            look(&directory),
            (3, Some(1700000000), Some((31, Some("/9j/4AA=".into()))))
        );

        for update in [
            json!({"@type":"updateChatAccentColors","chat_id":-10,"accent_color_id":5}),
            json!({"@type":"updateChatLastMessage","chat_id":-10,"last_message":null,"positions":[]}),
            json!({"@type":"updateChatPhoto","chat_id":-10,"photo":{"small":{"id":32},"minithumbnail":{"data":"<svg>"}}}),
            // Of a chat that is not known: nothing to change.
            json!({"@type":"updateChatPhoto","chat_id":-99,"photo":null}),
        ] {
            directory.observe(&update).unwrap();
        }
        assert_eq!(look(&directory), (5, None, Some((32, None))));
        directory
            .observe(&json!({"@type":"updateChatPhoto","chat_id":-10,"photo":null}))
            .unwrap();
        assert_eq!(look(&directory), (5, None, None));
    }
    #[test]
    fn every_chat_but_the_secret_ones_is_listed_in_the_order_of_the_user() {
        let mut directory = ChannelDirectory::default();
        let mut add = |id: i64, order: &str, list: &str, kind: Value| {
            let mut one = chat(id, order, list);
            one["chat"]["type"] = kind;
            directory.observe(&one).unwrap();
        };
        let group = |channel: bool| json!({"@type":"chatTypeSupergroup","supergroup_id":9,"is_channel":channel});
        add(
            5,
            "10",
            "chatListMain",
            json!({"@type":"chatTypePrivate","user_id":5}),
        );
        add(
            -6,
            "40",
            "chatListMain",
            json!({"@type":"chatTypeBasicGroup","basic_group_id":6}),
        );
        add(-7, "50", "chatListArchive", group(false));
        add(-8, "30", "chatListMain", group(true));
        add(
            -9,
            "60",
            "chatListMain",
            json!({"@type":"chatTypeSecret","secret_chat_id":9,"user_id":5}),
        );
        // Left: in no list any more.
        add(-10, "0", "chatListMain", group(true));
        directory
            .observe(&json!({"@type":"updateChatHasProtectedContent","chat_id":-8,"has_protected_content":true}))
            .unwrap();
        let all = directory.all();
        let found: Vec<_> = (all.iter())
            .map(|chat| (chat.chat_id, chat.kind, chat.protected))
            .collect();
        let expected = [
            (-6, ChatKind::Group, false),
            (-8, ChatKind::Channel, true),
            (5, ChatKind::Private, false),
            (-7, ChatKind::Group, false),
        ];
        assert_eq!(found, expected);
        assert!(!format!("{all:?}").contains("private title"));
        // TDLib's number of a photo is of no use to the window.
        let photo = ChatPhoto {
            file: 7,
            blurred: Some("QUJD".into()),
        };
        assert_eq!(json!(photo), json!({"blurred":"QUJD"}));
    }
    #[test]
    fn owned_channels_without_a_list_position_are_still_offered() {
        let mut directory = ChannelDirectory::default();
        owned(&mut directory, -10);
        owned(&mut directory, -20);
        directory.observe(&chat(-10, "5", "chatListMain")).unwrap();
        // Just created: no position in any chat list yet.
        let mut fresh = chat(-20, "0", "chatListMain");
        fresh["chat"]["positions"] = json!([]);
        directory.observe(&fresh).unwrap();
        let ids: Vec<_> = directory
            .page(0, 10)
            .unwrap()
            .iter()
            .map(|chat| chat.chat_id)
            .collect();
        assert_eq!(ids, vec![-10, -20]);
        assert_eq!(directory.page(1, 10).unwrap()[0].chat_id, -20);
    }
}
