use serde_json::{Value, json};

/// The pinned TDLib schema wraps a local input file in inputDocument.
/// Documents are sent without media conversion, paid options or notifications.
pub fn send_document(chat_id: i64, path: &str, caption: &str) -> Value {
    json!({
        "@type":"sendMessage", "chat_id":chat_id,"topic_id":null,"reply_to":null,"reply_markup":null,
        "options":{"@type":"messageSendOptions","suggested_post_info":null,
            "disable_notification":true,"from_background":false,"protect_content":false,
            "allow_paid_broadcast":false,"paid_message_star_count":0,
            "update_order_of_installed_sticker_sets":false,"scheduling_state":null,
            "effect_id":"0","sending_id":1,"only_preview":false},
        "input_message_content":{"@type":"inputMessageDocument",
            "document":{"@type":"inputDocument","document":{"@type":"inputFileLocal","path":path},
                "thumbnail":null,"disable_content_type_detection":true},
            "caption":{"@type":"formattedText","text":caption,"entities":[]}}
    })
}
