use super::store::ProbeReceipt;
use serde_json::{Value, json};

pub(super) fn upload(receipt: &ProbeReceipt, path: &str) -> Value {
    json!({
        "@type":"sendMessage", "chat_id":receipt.chat_id,"topic_id":null,"reply_to":null,"reply_markup":null,
        "options":{"@type":"messageSendOptions","suggested_post_info":null,
            "disable_notification":true,"from_background":false,"protect_content":false,
            "allow_paid_broadcast":false,"paid_message_star_count":0,
            "update_order_of_installed_sticker_sets":false,"scheduling_state":null,
            "effect_id":"0","sending_id":1,"only_preview":false},
        "input_message_content":{"@type":"inputMessageDocument",
            "document":{"@type":"inputDocument","document":{"@type":"inputFileLocal","path":path},
                "thumbnail":null,"disable_content_type_detection":true},
            "caption":{"@type":"formattedText","text":receipt.marker(),"entities":[]}}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::store::ProbePhase;
    use std::collections::BTreeSet;
    use uuid::Uuid;

    #[test]
    fn actual_upload_envelope_matches_pinned_schema_including_nested_document() {
        let receipt = ProbeReceipt {
            format_version: 1,
            operation_id: Uuid::new_v4(),
            account_id: 42,
            chat_id: -100123,
            bytes: 3,
            sha256: "ab".repeat(32),
            phase: ProbePhase::Prepared,
            temporary_message_id: None,
            final_message_id: None,
            confirmation_sequence: None,
            confirmation_run_id: None,
            failure_code: None,
            server_reconciled: false,
            download_verified: false,
            upload_file_complete_observed: false,
            connection_loss_observed: false,
            disconnect_attempted_while_pending: false,
            delete_confirmed: false,
        };
        let envelope = upload(&receipt, "C:\\probe\\upload.bin");
        let schema = include_str!("../../../../tests/fixtures/tdlib/probe-signatures.tl");
        fn compare(value: &Value, schema: &str) {
            let kind = value["@type"].as_str().unwrap();
            let declaration = schema
                .lines()
                .find(|line| line.starts_with(&format!("{kind} ")))
                .unwrap();
            let expected: BTreeSet<_> = declaration
                .split(" = ")
                .next()
                .unwrap()
                .split_whitespace()
                .skip(1)
                .map(|field| field.split_once(':').unwrap().0)
                .collect();
            let actual: BTreeSet<_> = value
                .as_object()
                .unwrap()
                .keys()
                .filter(|key| *key != "@type")
                .map(String::as_str)
                .collect();
            assert_eq!(actual, expected, "request schema fields differ for {kind}");
            for (key, child) in value.as_object().unwrap() {
                if key != "@type" && child.is_object() {
                    compare(child, schema);
                }
            }
        }
        compare(&envelope, schema);
        assert_eq!(envelope["options"]["paid_message_star_count"], 0);
        assert_eq!(envelope["options"]["allow_paid_broadcast"], false);
        assert_eq!(envelope["options"]["only_preview"], false);
    }
}
