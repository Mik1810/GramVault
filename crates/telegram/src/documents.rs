use base64::Engine;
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

/// As [`send_document`], for a file Telegram already has: no byte is uploaded.
pub fn copy_document(chat_id: i64, file: i32, caption: &str) -> Value {
    let mut request = send_document(chat_id, "", caption);
    request["input_message_content"]["document"]["document"] =
        json!({"@type":"inputFileId","id":file});
    request
}

/// Adds a small JPEG to a request of [`send_document`], shown by Telegram and
/// read back for the grid (#121): at most 320 px and 200 KB.
pub fn with_thumbnail(mut request: Value, path: &str, width: u32, height: u32) -> Value {
    request["input_message_content"]["document"]["thumbnail"] = json!({
        "@type":"inputThumbnail","thumbnail":{"@type":"inputFileLocal","path":path},
        "width":width,"height":height
    });
    request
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

/// Deletes every small picture in TDLib's folder; the remote ones stay.
pub fn forget_thumbnails() -> Value {
    json!({
        "@type":"optimizeStorage","size":0,"ttl":0,"count":0,"immunity_delay":0,
        "file_types":[{"@type":"fileTypeThumbnail"}],"chat_ids":[],
        "exclude_chat_ids":[],"return_deleted_file_statistics":false,"chat_limit":0
    })
}

/// Removes TDLib's local copy of a file (schema: file_id:int32). The remote
/// document is untouched; callers check the copy lies in TDLib's directory.
pub fn delete_file(file_id: i32) -> Value {
    json!({"@type":"deleteFile","file_id":file_id})
}

/// Asks for a file from `offset` to its end, ahead of ordinary downloads
/// (priority 1 to 32). TDLib keeps one such range per file: this replaces it.
pub fn download_from(file_id: i32, offset: u64) -> Value {
    json!({"@type":"downloadFile","file_id":file_id,"priority":32,"offset":offset,"limit":0,"synchronous":false})
}

/// Asks only for the first `length` bytes of a file, like [`download_from`].
pub fn download_head(file_id: i32, length: u64) -> Value {
    json!({"@type":"downloadFile","file_id":file_id,"priority":32,"offset":0,"limit":length,"synchronous":false})
}

/// What TDLib knows of a file: ids, size and state of its local copy.
pub fn get_file(file_id: i32) -> Value {
    json!({"@type":"getFile","file_id":file_id})
}

/// Stops a download; what has arrived stays.
pub fn cancel_download(file_id: i32) -> Value {
    json!({"@type":"cancelDownloadFile","file_id":file_id,"only_if_pending":false})
}

/// How many bytes are there without a gap from `offset`.
pub fn downloaded_prefix(file_id: i32, offset: u64) -> Value {
    json!({"@type":"getFileDownloadedPrefixSize","file_id":file_id,"offset":offset})
}

/// The answer to [`downloaded_prefix`].
pub fn prefix_size(answer: &Value) -> Option<u64> {
    answer["size"].as_u64()
}

/// Reads bytes already downloaded. TDLib refuses a range with a gap, where
/// the partial file itself would read as zeros.
pub fn read_part(file_id: i32, offset: u64, count: u64) -> Value {
    json!({"@type":"readFilePart","file_id":file_id,"offset":offset,"count":count})
}

/// The bytes in the answer to [`read_part`].
pub fn part_bytes(answer: &Value) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(answer["data"].as_str()?)
        .ok()
}

/// Storage usage of TDLib's own files (verified schema: chat_limit:int32).
pub fn storage_statistics() -> Value {
    json!({"@type":"getStorageStatistics","chat_limit":0})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_carries_a_thumbnail_only_when_given_one() {
        let plain = send_document(-100, "a.jpg", "caption");
        let document = &plain["input_message_content"]["document"];
        assert!(document["thumbnail"].is_null());
        let request = with_thumbnail(plain.clone(), "small.jpg", 320, 213);
        assert_eq!(
            request["input_message_content"]["document"]["thumbnail"],
            json!({"@type":"inputThumbnail","thumbnail":{"@type":"inputFileLocal","path":"small.jpg"},
                "width":320,"height":213})
        );
        let mut same = request;
        same["input_message_content"]["document"]["thumbnail"] = Value::Null;
        assert_eq!(same, plain);
    }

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
