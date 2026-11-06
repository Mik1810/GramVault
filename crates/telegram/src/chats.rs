//! Ordered chat discovery from loadChats/updates, including the archive.
use crate::requests::{Error, Request};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

const MAX_CHATS: usize = 10000;
type SortKey = (u8, Reverse<i64>, Reverse<i64>);

#[derive(Deserialize)]
struct WireChat {
    id: i64,
    title: String,
    #[serde(rename = "type")]
    kind: Value,
    positions: Vec<Value>,
}

#[derive(Clone)]
pub struct ChannelSummary {
    pub chat_id: i64,
    pub title: String,
}
impl fmt::Debug for ChannelSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChannelSummary([REDACTED])")
    }
}

struct Record {
    title: String,
    is_channel: bool,
}

#[derive(Default)]
pub struct ChannelDirectory {
    chats: HashMap<i64, Record>,
    positions: HashMap<i64, [i64; 2]>,
    ordered: BTreeSet<SortKey>,
    loaded: [bool; 2],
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
                let is_channel = match chat.kind["@type"].as_str() {
                    Some("chatTypeSupergroup") => chat.kind["is_channel"]
                        .as_bool()
                        .ok_or(Error::InvalidEnvelope)?,
                    Some("chatTypePrivate" | "chatTypeBasicGroup" | "chatTypeSecret") => false,
                    _ => return Err(Error::InvalidEnvelope),
                };
                for position in &chat.positions {
                    self.position(chat.id, position)?;
                }
                self.chats.insert(
                    chat.id,
                    Record {
                        title: chat.title,
                        is_channel,
                    },
                );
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
            _ => {}
        }
        Ok(())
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

    /// Candidate channels only. Privacy/membership/posting permissions must be
    /// freshly validated by Session before selection or sending.
    pub fn page(&self, offset: usize, limit: usize) -> Result<Vec<ChannelSummary>, Error> {
        if limit == 0 || limit > 1000 {
            return Err(Error::InvalidRequest);
        }
        let mut seen = HashSet::new();
        let mut skipped = 0;
        let mut output = Vec::new();
        for (_, _, Reverse(id)) in &self.ordered {
            let Some(chat) = self.chats.get(id).filter(|chat| chat.is_channel) else {
                continue;
            };
            if !seen.insert(*id) {
                continue;
            }
            if skipped < offset {
                skipped += 1;
                continue;
            }
            output.push(ChannelSummary {
                chat_id: *id,
                title: chat.title.clone(),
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
        json!({"@type":"updateNewChat","chat":{"id":id,"title":"private title","type":{"@type":"chatTypeSupergroup","is_channel":true},"positions":[{"list":{"@type":list},"order":order}]}})
    }
    #[test]
    fn ordering_preserves_int64_precision_and_archive_candidates() {
        let mut directory = ChannelDirectory::default();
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
                }))
                .unwrap();
        }
        assert!(directory.is_complete());
        assert!(directory.load_request().unwrap().is_none());
        let mut bad = chat(-10, "1", "chatListMain");
        bad["chat"]["positions"][0]["order"] = json!(9007199254740992.0);
        assert!(directory.observe(&bad).is_err());
    }
}
