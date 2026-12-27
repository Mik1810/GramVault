use super::*;
use serde_json::json;

fn authorization(kind: &str) -> Value {
    json!({"@type":"updateAuthorizationState","authorization_state":{"@type":kind}})
}
fn connection(kind: &str) -> Value {
    json!({"@type":"updateConnectionState","state":{"@type":kind}})
}
fn chat() -> Value {
    json!({"@type":"chat","id":-100123,"type":{"@type":"chatTypeSupergroup","supergroup_id":123,"is_channel":true}})
}
fn group() -> Value {
    json!({"@type":"supergroup","id":123,"is_channel":true,"status":{"@type":"chatMemberStatusCreator","is_member":true}})
}
fn ready() -> Session {
    let mut session = Session::new(Some(42)).unwrap();
    assert_eq!(
        session
            .observe(&authorization("authorizationStateReady"))
            .unwrap(),
        SessionEffect::IdentifyAccount
    );
    session
        .identify_account(&json!({"@type":"user","id":42}))
        .unwrap();
    session
        .observe(&connection("connectionStateReady"))
        .unwrap();
    session
}
fn select(session: &mut Session) -> (Uuid, Destination) {
    let vault = Uuid::new_v4();
    session.select_channel(&chat(), &group(), vault).unwrap();
    assert!(matches!(
        session.destination(),
        Err(SessionError::BootstrapUnverified)
    ));
    session
        .verify_bootstrap(BootstrapEvidence::ExistingValidated { vault_id: vault })
        .unwrap();
    (vault, session.destination().unwrap())
}

#[test]
fn private_channel_requires_membership_and_actual_posting_rights() {
    let mut session = ready();
    let (_, token) = select(&mut session);
    assert_eq!(
        session.validate_destination(token).unwrap().chat_id,
        -100123
    );
    for status in [
        json!({"@type":"chatMemberStatusCreator","is_member":false}),
        json!({"@type":"chatMemberStatusAdministrator","rights":{"can_post_messages":false}}),
        json!({"@type":"chatMemberStatusMember"}),
        json!({"@type":"chatMemberStatusLeft"}),
        json!({"@type":"chatMemberStatusBanned","banned_until_date":0}),
    ] {
        let mut group = group();
        group["status"] = status;
        assert!(matches!(
            session.select_channel(&chat(), &group, Uuid::new_v4()),
            Err(SessionError::InvalidChannel)
        ));
        assert!(session.destination().is_err());
    }
    let mut admin = group();
    admin["status"] =
        json!({"@type":"chatMemberStatusAdministrator","rights":{"can_post_messages":true}});
    assert!(
        session
            .select_channel(&chat(), &admin, Uuid::new_v4())
            .is_ok()
    );
}

#[test]
fn public_channel_group_wrong_account_or_malformed_data_cannot_be_selected() {
    let mut session = ready();
    let mut public = group();
    public["usernames"] =
        json!({"active_usernames":["public"],"editable_username":"public","secondary_username":""});
    assert!(matches!(
        session.select_channel(&chat(), &public, Uuid::new_v4()),
        Err(SessionError::InvalidChannel)
    ));
    let mut supergroup = chat();
    supergroup["type"]["is_channel"] = json!(false);
    assert!(
        session
            .select_channel(&supergroup, &group(), Uuid::new_v4())
            .is_err()
    );
    let mut malformed = group();
    malformed.as_object_mut().unwrap().remove("status");
    assert!(matches!(
        session.select_channel(&chat(), &malformed, Uuid::new_v4()),
        Err(SessionError::InvalidResponse)
    ));
    assert!(matches!(
        session.identify_account(&json!({"@type":"user","id":99})),
        Err(SessionError::AccountChanged)
    ));
    assert!(session.destination().is_err());
}

#[test]
fn omitted_optional_usernames_match_tdlib_without_accepting_malformed_objects() {
    let mut session = ready();
    // Pinned td_api_json_2.cpp only emits usernames when object.usernames_ exists.
    assert!(
        session
            .select_channel(&chat(), &group(), Uuid::new_v4())
            .is_ok()
    );
    assert!(matches!(
        session.destination(),
        Err(SessionError::BootstrapUnverified)
    ));
    for usernames in [
        Value::Null,
        json!({"active_usernames":[],"editable_username":"","secondary_username":""}),
    ] {
        let mut response = group();
        response["usernames"] = usernames;
        assert!(
            session
                .select_channel(&chat(), &response, Uuid::new_v4())
                .is_ok()
        );
    }
    for usernames in [json!({}), json!(false), json!({"active_usernames":[]})] {
        let mut response = group();
        response["usernames"] = usernames;
        assert!(matches!(
            session.select_channel(&chat(), &response, Uuid::new_v4()),
            Err(SessionError::InvalidResponse)
        ));
        assert!(session.destination().is_err());
    }
}

#[test]
fn transient_disconnect_revocation_and_auth_invalidation_revoke_tokens() {
    let mut session = ready();
    let (_, token) = select(&mut session);
    assert_eq!(
        session
            .observe(&connection("connectionStateWaitingForNetwork"))
            .unwrap(),
        SessionEffect::StopJobs
    );
    assert!(!session.invalidated()); // network loss is not a session revocation
    assert!(session.validate_destination(token).is_err());
    session
        .observe(&connection("connectionStateReady"))
        .unwrap();
    assert!(session.destination().is_err()); // reconnect never reuses stale permission evidence
    let (_, token) = select(&mut session);
    let mut revoked = group();
    revoked["status"] = json!({"@type":"chatMemberStatusLeft"});
    assert_eq!(
        session
            .observe(&json!({"@type":"updateSupergroup","supergroup":revoked}))
            .unwrap(),
        SessionEffect::StopJobs
    );
    assert!(session.validate_destination(token).is_err());
    select(&mut session);
    session
        .observe(&authorization("authorizationStateLoggingOut"))
        .unwrap();
    assert!(session.invalidated());
    assert!(session.destination().is_err());
}

#[test]
fn diagnostic_permission_cannot_authorize_vault_writes_or_survive_disconnect() {
    let mut session = ready();
    session
        .select_channel(&chat(), &group(), Uuid::new_v4())
        .unwrap();
    let permit = session.probe_destination().unwrap();
    assert!(session.validate_probe_destination(permit).is_ok());
    assert!(matches!(
        session.destination(),
        Err(SessionError::BootstrapUnverified)
    ));
    session
        .observe(&connection("connectionStateWaitingForNetwork"))
        .unwrap();
    session
        .observe(&connection("connectionStateReady"))
        .unwrap();
    assert!(session.validate_probe_destination(permit).is_err());
    assert!(session.probe_destination().is_err());
}

#[test]
fn unrelated_group_update_does_not_stop_the_selected_vault() {
    let mut session = ready();
    let (_, token) = select(&mut session);
    let mut other = group();
    other["id"] = json!(456);
    assert_eq!(
        session
            .observe(&json!({"@type":"updateSupergroup","supergroup":other}))
            .unwrap(),
        SessionEffect::None
    );
    assert!(session.validate_destination(token).is_ok());
}

/// STORAGE-02: a message posted by another PC of the account arrives already
/// sent; our own sends arrive while still being sent. Only the first, and
/// only in the selected channel, asks for the channel to be read again.
#[test]
fn a_message_from_another_device_marks_channel_activity() {
    let mut session = ready();
    let (_, token) = select(&mut session);
    let message = |chat: i64, sending: Value| {
        json!({"@type":"updateNewMessage","message":{"chat_id":chat,"is_outgoing":true,
            "sending_state":sending,
            "content":{"@type":"messageDocument","caption":{"text":"report.pdf"}}}})
    };
    assert_eq!(
        session.observe(&message(-100123, Value::Null)).unwrap(),
        SessionEffect::ChannelActivity
    );
    let pending = json!({"@type":"messageSendingStatePending"});
    assert_eq!(
        session.observe(&message(-100123, pending)).unwrap(),
        SessionEffect::None
    );
    assert_eq!(
        session.observe(&message(-100456, Value::Null)).unwrap(),
        SessionEffect::None
    );
    // Activity is not a revocation: writing stays allowed.
    assert!(session.validate_destination(token).is_ok());
}

#[test]
fn bootstrap_changes_invalidate_the_inspection_and_write_token() {
    let mut session = ready();
    let (vault, token) = select(&mut session);
    let inspection = session.channel_authority().unwrap();
    let caption = format!("GV1 BOOTSTRAP vault={vault}");
    let mut update = json!({"@type":"updateNewMessage","message":{"chat_id":-100456,
        "content":{"@type":"messageDocument","caption":{"text":caption}}}});
    assert_eq!(session.observe(&update).unwrap(), SessionEffect::None);
    assert!(session.validate_channel_authority(inspection).is_ok());
    update["message"]["chat_id"] = json!(-100123);
    assert_eq!(session.observe(&update).unwrap(), SessionEffect::StopJobs);
    assert!(session.validate_channel_authority(inspection).is_err());
    assert!(session.validate_destination(token).is_err());
    assert_eq!(session.selected_channel().unwrap().vault_id, vault);
    assert_eq!(session.last_revocation(), Some("bootstrap_message"));
    select(&mut session);
    session.note_bootstrap_message(1);
    // TDLib reports content updates for our own sends: an event document
    // is not the bootstrap and keeps the write authority.
    let event = format!("GV1 EVENT vault={vault} op=00000000-0000-4000-8000-000000000001 seq=1");
    session
        .observe(
            &json!({"@type":"updateMessageContent","chat_id":-100123,"message_id":2,
            "new_content":{"@type":"messageDocument","caption":{"text":event}}}),
        )
        .unwrap();
    assert!(session.destination().is_ok());
    // An edit of the verified bootstrap message revokes it.
    session
        .observe(
            &json!({"@type":"updateMessageContent","chat_id":-100123,"message_id":1,
            "new_content":{"@type":"messageDocument","caption":{"text":"edited"}}}),
        )
        .unwrap();
    assert!(session.destination().is_err());
    assert_eq!(session.last_revocation(), Some("message_content"));
    // So does any document turned into a bootstrap-like or invalid marker.
    select(&mut session);
    session.note_bootstrap_message(1);
    session
        .observe(
            &json!({"@type":"updateMessageContent","chat_id":-100123,"message_id":3,
            "new_content":{"@type":"messageDocument","caption":{"text":caption}}}),
        )
        .unwrap();
    assert!(session.destination().is_err());
    select(&mut session);
    session
        .observe(&connection("connectionStateConnecting"))
        .unwrap();
    assert_eq!(session.last_revocation(), Some("connection_state"));
}

#[test]
fn missing_or_foreign_bootstrap_never_implicitly_initializes_a_vault() {
    let mut session = ready();
    let selected = session
        .select_channel(&chat(), &group(), Uuid::new_v4())
        .unwrap();
    for evidence in [
        BootstrapEvidence::Unverified,
        BootstrapEvidence::AbsentAfterCompleteHistory,
        BootstrapEvidence::ConflictingOrInvalid,
        BootstrapEvidence::ExistingValidated {
            vault_id: Uuid::new_v4(),
        },
    ] {
        assert!(matches!(
            session.verify_bootstrap(evidence),
            Err(SessionError::BootstrapUnverified)
        ));
        assert!(session.destination().is_err());
    }
    session
        .verify_bootstrap(BootstrapEvidence::ExistingValidated {
            vault_id: selected.vault_id,
        })
        .unwrap();
    let token = session.destination().unwrap();
    let mut chat2 = chat();
    chat2["id"] = json!(-100789);
    chat2["type"]["supergroup_id"] = json!(789);
    let mut group2 = group();
    group2["id"] = json!(789);
    session
        .select_channel(&chat2, &group2, selected.vault_id)
        .unwrap();
    session
        .verify_bootstrap(BootstrapEvidence::ExistingValidated {
            vault_id: selected.vault_id,
        })
        .unwrap();
    assert!(matches!(
        session.validate_destination(token),
        Err(SessionError::StaleDestination)
    ));
}

#[test]
fn only_explicit_logout_removes_session_secrets_after_confirmed_closed() {
    let mut session = ready();
    select(&mut session);
    assert_eq!(session.begin_logout(), SessionEffect::StopJobs);
    assert!(session.destination().is_err());
    assert_eq!(
        session
            .observe(&authorization("authorizationStateLoggingOut"))
            .unwrap(),
        SessionEffect::StopJobs
    );
    assert_eq!(
        session
            .observe(&authorization("authorizationStateClosed"))
            .unwrap(),
        SessionEffect::RemoveSessionSecrets
    );
    let mut close = ready();
    close.begin_close();
    assert_ne!(
        close
            .observe(&authorization("authorizationStateClosed"))
            .unwrap(),
        SessionEffect::RemoveSessionSecrets
    );
}

#[test]
fn malformed_auth_or_future_state_fails_closed_and_debug_does_not_expose_payloads() {
    let mut session = ready();
    let (_, token) = select(&mut session);
    assert!(session.observe(&json!({"@type":"updateAuthorizationState","authorization_state":{"@type":"authorizationStateWaitCode","secret":"private"}})).is_err());
    assert!(session.validate_destination(token).is_err());
    assert!(!format!("{}", SessionError::InvalidResponse).contains("private"));
    session
        .observe(&authorization("authorizationStateFuture"))
        .unwrap();
    assert!(session.destination().is_err());
}

#[test]
fn only_channel_message_revocations_require_a_full_history_scan() {
    let mut session = ready();
    let (vault, _) = select(&mut session);
    session.note_bootstrap_message(1);
    // A connection change revokes the authority but the known bootstrap
    // can be checked alone.
    session
        .observe(&connection("connectionStateConnecting"))
        .unwrap();
    assert!(!session.full_scan_required());
    session
        .observe(&connection("connectionStateReady"))
        .unwrap();
    // A new bootstrap-like document requires the full scan, and stays
    // required across a later connection change until one is done.
    select(&mut session);
    let caption = format!("GV1 BOOTSTRAP vault={vault}");
    session
        .observe(
            &json!({"@type":"updateNewMessage","message":{"chat_id":-100123,
            "content":{"@type":"messageDocument","caption":{"text":caption}}}}),
        )
        .unwrap();
    assert!(session.full_scan_required());
    session
        .observe(&connection("connectionStateConnecting"))
        .unwrap();
    assert!(session.full_scan_required());
    session.full_scan_done();
    assert!(!session.full_scan_required());
    // A permanent deletion in the channel requires it too.
    session
        .observe(&connection("connectionStateReady"))
        .unwrap();
    select(&mut session);
    session
        .observe(&json!({"@type":"updateDeleteMessages","chat_id":-100123,
            "message_ids":[9],"is_permanent":true,"from_cache":false}))
        .unwrap();
    assert!(session.full_scan_required());
}

#[test]
fn deletions_made_by_gramvault_keep_the_authority() {
    let mut session = ready();
    select(&mut session);
    session.note_bootstrap_message(1);
    let delete = |ids: &[i64]| {
        json!({"@type":"updateDeleteMessages","chat_id":-100123,
            "message_ids":ids,"is_permanent":true,"from_cache":false})
    };
    session.expect_deletion(&[7, 8, 1]);
    session.observe(&delete(&[7, 8])).unwrap();
    assert!(session.destination().is_ok());
    assert!(!session.full_scan_required());
    // Each expectation is consumed once.
    session.observe(&delete(&[7])).unwrap();
    assert!(session.full_scan_required());
    // The bootstrap message is never an expected deletion.
    select(&mut session);
    session.full_scan_done();
    session.observe(&delete(&[1])).unwrap();
    assert!(session.full_scan_required());
}

#[test]
fn only_what_others_deleted_from_the_channel_is_kept_for_the_archive() {
    let mut session = ready();
    session
        .observe(&connection("connectionStateReady"))
        .unwrap();
    select(&mut session);
    let delete = |session: &mut Session, chat: i64, id: i64, permanent: bool, cache: bool| {
        session
            .observe(&json!({"@type":"updateDeleteMessages","chat_id":chat,
                "message_ids":[id],"is_permanent":permanent,"from_cache":cache}))
            .unwrap();
        session.take_deleted()
    };
    assert_eq!(
        delete(&mut session, -100123, 9, true, false),
        [(-100123, 9)]
    );
    assert!(delete(&mut session, -100123, 9, false, true).is_empty());
    assert!(delete(&mut session, -100123, 9, true, true).is_empty());
    assert!(delete(&mut session, -100999, 9, true, false).is_empty());
    session.expect_deletion(&[12]);
    assert!(delete(&mut session, -100123, 12, true, false).is_empty());
}
