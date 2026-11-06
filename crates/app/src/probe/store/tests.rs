use super::*;
use crate::probe::{MAX_PROBE_BYTES, ProbeAction};

fn receipt() -> ProbeReceipt {
    ProbeReceipt {
        format_version: 1,
        operation_id: Uuid::new_v4(),
        chat_id: -100123,
        account_id: 42,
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
    }
}
fn message(receipt: &ProbeReceipt, id: i64, pending: bool) -> Value {
    let mut value = json!({"@type":"message","chat_id":receipt.chat_id,"id":id,"is_outgoing":true,
        "content":{"@type":"messageDocument","caption":{"@type":"formattedText","text":receipt.marker()},
            "document":{"document":{"@type":"file","id":12,"size":3}}}});
    if pending {
        value["sending_state"] = json!({"@type":"messageSendingStatePending","sending_id":1});
    }
    value
}
fn successful(receipt: &ProbeReceipt, id: i64) -> Value {
    json!({"@type":"updateMessageSendSucceeded","message":message(receipt,id,false),"old_message_id":-9})
}

#[test]
fn early_confirmation_survives_pending_response_and_process_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let expected = receipt();
    let id = expected.operation_id;
    {
        let store = ProbeStore::open(directory.path()).unwrap();
        store.prepare(expected.clone()).unwrap();
        store
            .observe(1, "updateMessageSendSucceeded", &successful(&expected, 99))
            .unwrap();
        store.response(id, &message(&expected, -9, true)).unwrap();
        let actual = store.receipt(id).unwrap();
        assert_eq!(actual.phase, ProbePhase::Confirmed);
        assert_eq!(actual.final_message_id, Some(99));
        assert_eq!(actual.temporary_message_id, Some(-9));
        assert!(actual.confirmation_run_id.is_some());
    }
    let reopened = ProbeStore::open(directory.path()).unwrap();
    let actual = reopened.receipt(id).unwrap();
    assert_eq!(actual.final_message_id, Some(99));
    assert_eq!(actual.confirmation_sequence, Some(1));
}

#[test]
fn completed_upload_file_is_not_a_sent_document_and_unresolved_probe_blocks_resend() {
    let directory = tempfile::tempdir().unwrap();
    let expected = receipt();
    let store = ProbeStore::open(directory.path()).unwrap();
    store.prepare(expected.clone()).unwrap();
    store
        .response(expected.operation_id, &message(&expected, -9, true))
        .unwrap();
    store
        .observe(
            1,
            "updateFile",
            &json!({"file":{"id":12,"remote":{"is_uploading_completed":true}}}),
        )
        .unwrap();
    let actual = store.receipt(expected.operation_id).unwrap();
    assert!(actual.upload_file_complete_observed);
    assert!(actual.final_message_id.is_none());
    assert!(actual.confirmation_sequence.is_none());
    assert!(matches!(
        store.ensure_new(Uuid::new_v4()),
        Err(ProbeError::Unresolved)
    ));
}

#[test]
fn unrelated_confirmations_do_not_resolve_probe_and_conflicts_do_not_overwrite_truth() {
    let directory = tempfile::tempdir().unwrap();
    let expected = receipt();
    let store = ProbeStore::open(directory.path()).unwrap();
    store.prepare(expected.clone()).unwrap();
    let mut foreign = successful(&expected, 99);
    foreign["message"]["chat_id"] = json!(-100999);
    store
        .observe(1, "updateMessageSendSucceeded", &foreign)
        .unwrap();
    assert!(
        store
            .receipt(expected.operation_id)
            .unwrap()
            .final_message_id
            .is_none()
    );
    store
        .observe(2, "updateMessageSendSucceeded", &successful(&expected, 99))
        .unwrap();
    assert!(matches!(
        store.observe(3, "updateMessageSendSucceeded", &successful(&expected, 100)),
        Err(ProbeError::Conflict)
    ));
    assert_eq!(
        store
            .receipt(expected.operation_id)
            .unwrap()
            .final_message_id,
        Some(99)
    );
}

#[test]
fn failed_receipt_commit_never_publishes_confirmation_in_memory() {
    let directory = tempfile::tempdir().unwrap();
    let expected = receipt();
    let store = ProbeStore::open(directory.path()).unwrap();
    store.prepare(expected.clone()).unwrap();
    let path = directory
        .path()
        .join(format!("{}.json", expected.operation_id));
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap(); // deterministic atomic-rename failure on both platforms
    assert!(
        store
            .observe(1, "updateMessageSendSucceeded", &successful(&expected, 99))
            .is_err()
    );
    let actual = store.receipt(expected.operation_id).unwrap();
    assert_eq!(actual.phase, ProbePhase::Prepared);
    assert!(actual.final_message_id.is_none());
}

#[test]
fn diagnostics_do_not_serialize_unrelated_payloads_or_authentication_values() {
    let directory = tempfile::tempdir().unwrap();
    let store = ProbeStore::open(directory.path()).unwrap();
    store
        .observe(
            1,
            "updateOption",
            &json!({"@type":"updateOption","name":"phone","value":"secret-value"}),
        )
        .unwrap();
    let trace = std::fs::read_dir(directory.path())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("trace-"))
        .unwrap()
        .path();
    let bytes = std::fs::read_to_string(trace).unwrap();
    assert!(!bytes.contains("secret-value"));
    assert!(!bytes.contains("phone"));
    assert!(bytes.contains("updateOption"));
}

#[test]
fn invalid_probe_actions_cannot_reach_transport() {
    let id = Uuid::new_v4();
    for action in [
        ProbeAction::Upload {
            chat_id: -100123,
            confirm_chat_id: -100123,
            operation_id: id,
            bytes: 0,
            disconnect_ms: 0,
        },
        ProbeAction::Upload {
            chat_id: -100123,
            confirm_chat_id: -100123,
            operation_id: id,
            bytes: MAX_PROBE_BYTES + 1,
            disconnect_ms: 0,
        },
        ProbeAction::Upload {
            chat_id: 42,
            confirm_chat_id: 42,
            operation_id: id,
            bytes: 1,
            disconnect_ms: 0,
        },
        ProbeAction::Upload {
            chat_id: -100123,
            confirm_chat_id: -100999,
            operation_id: id,
            bytes: 1,
            disconnect_ms: 0,
        },
        ProbeAction::Upload {
            chat_id: -100123,
            confirm_chat_id: -100123,
            operation_id: id,
            bytes: 1,
            disconnect_ms: 10_001,
        },
        ProbeAction::Delete {
            operation_id: id,
            confirm_chat_id: 42,
        },
        ProbeAction::Download {
            operation_id: Uuid::nil(),
        },
    ] {
        assert!(action.validate().is_err());
    }
}

#[test]
fn configured_capacity_is_updateable_without_treating_unknown_as_unlimited() {
    let directory = tempfile::tempdir().unwrap();
    let store = ProbeStore::open(directory.path()).unwrap();
    let defaults = store.capabilities().unwrap();
    assert!(defaults.remote_upload_max_bytes.is_none());
    assert!(defaults.check(MAX_PROBE_BYTES + 1).is_err());
    std::fs::write(
        directory.path().join("capabilities.json"),
        br#"{"format_version":1,"local_probe_max_bytes":4096,"remote_upload_max_bytes":1024}"#,
    )
    .unwrap();
    let configured = store.capabilities().unwrap();
    assert!(configured.check(1024).is_ok());
    assert!(configured.check(1025).is_err());
}
