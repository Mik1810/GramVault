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

/// Bounds TDLib's own file cache (pinned schema: size, ttl, count,
/// immunity_delay, file_types, chat_ids, exclude_chat_ids,
/// return_deleted_file_statistics, chat_limit). TDLib keeps files younger
/// than `immunity_delay_seconds`, which protects a download being copied into
/// the verified GramVault cache. Other limits use TDLib defaults (-1).
pub fn optimize_storage(size_limit_bytes: i64, immunity_delay_seconds: i32) -> Value {
    json!({
        "@type":"optimizeStorage","size":size_limit_bytes,"ttl":-1,"count":-1,
        "immunity_delay":immunity_delay_seconds,"file_types":[],"chat_ids":[],
        "exclude_chat_ids":[],"return_deleted_file_statistics":false,"chat_limit":0
    })
}

/// Removes TDLib's local copy of a file (schema: file_id:int32). The remote
/// document is untouched; callers check the copy lies in TDLib's directory.
pub fn delete_file(file_id: i32) -> Value {
    json!({"@type":"deleteFile","file_id":file_id})
}

/// Storage usage of TDLib's own files (verified schema: chat_limit:int32).
pub fn storage_statistics() -> Value {
    json!({"@type":"getStorageStatistics","chat_limit":0})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_requests_match_the_pinned_schema() {
        let request = optimize_storage(512 * 1024 * 1024, 3600);
        let object = request.as_object().unwrap();
        let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "@type",
                "chat_ids",
                "chat_limit",
                "count",
                "exclude_chat_ids",
                "file_types",
                "immunity_delay",
                "return_deleted_file_statistics",
                "size",
                "ttl"
            ]
        );
        assert_eq!(request["size"], 536_870_912);
        assert_eq!(request["immunity_delay"], 3600);
        assert_eq!(request["ttl"], -1);
        assert_eq!(storage_statistics()["@type"], "getStorageStatistics");
        assert_eq!(
            delete_file(7),
            serde_json::json!({"@type":"deleteFile","file_id":7})
        );
    }
}
