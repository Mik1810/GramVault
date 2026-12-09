//! Caption discovery is separate from validation/authority of control bytes.
use gramvault_telegram::requests::Error;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct BootstrapCandidate {
    pub message_id: i64,
    pub vault_id: Option<Uuid>,
    pub current_file_id: Option<i32>,
}
#[derive(Debug, Serialize)]
pub struct DiscoveryPage {
    pub chat_id: i64,
    pub scanned_messages: usize,
    /// Telegram's own `messageSupergroupChatCreate` service messages.
    pub channel_creations: usize,
    pub candidates: Vec<BootstrapCandidate>,
    pub next_before_message_id: i64,
    pub no_earlier_messages_returned: bool,
    pub control_bytes_validated: bool,
}

pub(crate) fn page(response: &Value, chat_id: i64, before: i64) -> Result<DiscoveryPage, Error> {
    if response["@type"] != "messages" || chat_id >= 0 || before < 0 {
        return Err(Error::InvalidEnvelope);
    }
    let messages = response["messages"]
        .as_array()
        .filter(|messages| messages.len() <= 100)
        .ok_or(Error::InvalidEnvelope)?;
    let mut output = DiscoveryPage {
        chat_id,
        scanned_messages: 0,
        channel_creations: 0,
        candidates: Vec::new(),
        next_before_message_id: before,
        no_earlier_messages_returned: false,
        control_bytes_validated: false,
    };
    let mut previous = i64::MAX;
    for message in messages {
        let id = message["id"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or(Error::InvalidEnvelope)?;
        if message["@type"] != "message"
            || message["chat_id"].as_i64() != Some(chat_id)
            || id >= previous
        {
            return Err(Error::InvalidEnvelope);
        }
        previous = id;
        if before > 0 && id >= before {
            continue;
        }
        output.scanned_messages += 1;
        output.next_before_message_id = id;
        if message["content"]["@type"] == "messageSupergroupChatCreate" {
            output.channel_creations += 1;
        }
        if message["content"]["@type"] != "messageDocument" {
            continue;
        }
        let caption = message["content"]["caption"]["text"]
            .as_str()
            .ok_or(Error::InvalidEnvelope)?;
        if !caption.starts_with("GV1 BOOTSTRAP") && !caption.starts_with("GV2 BOOTSTRAP") {
            continue;
        }
        let vault_id = match gramvault_protocol::caption::Caption::for_archive(
            caption,
            caption.starts_with("GV2 "),
        ) {
            gramvault_protocol::caption::ArchiveCaption::Caption(
                gramvault_protocol::caption::Caption::Marker(
                    gramvault_protocol::caption::Marker::Bootstrap { vault_id },
                ),
            ) => Some(*vault_id.as_uuid()),
            _ => None,
        };
        let current_file_id = message["content"]["document"]["document"]["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0);
        output.candidates.push(BootstrapCandidate {
            message_id: id,
            vault_id,
            current_file_id,
        });
    }
    output.no_earlier_messages_returned = output.scanned_messages == 0;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn message(id: i64, caption: &str) -> Value {
        json!({"@type":"message","id":id,"chat_id":-100123,"content":{"@type":"messageDocument","caption":{"text":caption},"document":{"document":{"id":12}}}})
    }
    #[test]
    fn foreign_or_invalid_markers_remain_unvalidated_candidates() {
        let foreign = Uuid::new_v4();
        let response = json!({"@type":"messages","messages":[message(9,&format!("GV1 BOOTSTRAP vault={foreign}")),message(8,"GV1 BOOTSTRAP vault=invalid"),message(7,"ordinary file")]});
        let page = page(&response, -100123, 0).unwrap();
        assert_eq!(page.scanned_messages, 3);
        assert_eq!(page.candidates.len(), 2);
        assert_eq!(page.candidates[0].vault_id, Some(foreign));
        assert!(page.candidates[1].vault_id.is_none());
        assert!(!page.control_bytes_validated);
        assert_eq!(page.next_before_message_id, 7);
    }
    #[test]
    fn cursor_is_monotone_and_wrong_channel_never_leaks_into_selection() {
        let response =
            json!({"@type":"messages","messages":[message(9,"ordinary"),message(8,"ordinary")]});
        let first = page(&response, -100123, 9).unwrap();
        assert_eq!(first.scanned_messages, 1);
        assert_eq!(first.next_before_message_id, 8);
        let repeated = json!({"@type":"messages","messages":[message(8,"ordinary")]});
        assert!(
            page(&repeated, -100123, 8)
                .unwrap()
                .no_earlier_messages_returned
        );
        assert!(page(&response, -100999, 0).is_err());
    }
}
