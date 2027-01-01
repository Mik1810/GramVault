use super::*;
use crate::requests::ErrorClass;

fn update(state: Value) -> Value {
    json!({"@type":"updateAuthorizationState","authorization_state":state})
}
fn set(machine: &mut AuthMachine, name: &str) -> Challenge {
    machine.observe(&update(json!({"@type":name}))).unwrap();
    machine.challenge().unwrap()
}
fn state_for_code(method: &str) -> Value {
    update(
        json!({"@type":"authorizationStateWaitCode","code_info":{"type":{"@type":method,"length":5},"timeout":30}}),
    )
}
fn parameters() -> Parameters {
    let base = std::env::temp_dir();
    Parameters {
        database_directory: base.join("gramvault-test-db"),
        files_directory: base.join("gramvault-test-files"),
        api_id: 12345,
        api_hash: "0123456789abcdef0123456789abcdef".into(),
        database_key: [7; 32],
        language_code: "it".into(),
        application_version: "0.1.0".into(),
    }
}

fn serialized(request: Request) -> Value {
    serde_json::from_str(&request.with_id(1)).unwrap()
}

fn assert_schema(request: &Value) {
    let schema = include_str!("../../../../tests/fixtures/tdlib/auth-signatures.tl");
    let name = request["@type"].as_str().unwrap();
    let signature = schema
        .lines()
        .find(|line| line.split_whitespace().next() == Some(name))
        .expect("request type must exist in pinned schema");
    let fields: std::collections::BTreeMap<_, _> = signature
        .split(" = ")
        .next()
        .unwrap()
        .split_whitespace()
        .skip(1)
        .map(|field| field.split_once(':').unwrap())
        .collect();
    let actual: std::collections::BTreeSet<_> = request
        .as_object()
        .unwrap()
        .keys()
        .filter(|key| !key.starts_with('@'))
        .map(String::as_str)
        .collect();
    assert_eq!(actual, fields.keys().copied().collect());
    for (field, kind) in fields {
        match kind {
            "Bool" => assert!(request[field].is_boolean()),
            "int32" => assert!(
                request[field]
                    .as_i64()
                    .is_some_and(|n| i32::try_from(n).is_ok())
            ),
            "string" | "bytes" => assert!(request[field].is_string()),
            "vector<string>" => assert!(
                request[field]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(Value::is_string)
            ),
            _ if request[field].is_object() => assert_schema(&request[field]),
            _ => assert!(request[field].is_null()),
        }
    }
}

#[test]
fn parameter_request_matches_pinned_schema_and_base64_key() {
    let mut auth = AuthMachine::default();
    let challenge = set(&mut auth, "authorizationStateWaitTdlibParameters");
    let request = serialized(auth.parameters(challenge, parameters()).unwrap());
    assert_schema(&request);
    assert_eq!(
        STANDARD
            .decode(request["database_encryption_key"].as_str().unwrap())
            .unwrap(),
        vec![7; 32]
    );
    assert_eq!(request["use_secret_chats"], false);
    assert!(!auth.is_ready());
    assert!(auth.pending());
    auth.request_finished(challenge.generation, Ok(()));
    assert_eq!(auth.challenge().unwrap().kind, AuthKind::Parameters);
    assert!(!auth.is_ready()); // an Ok response is not authorizationStateReady
}

#[test]
fn wrong_code_can_retry_and_only_server_updates_advance_to_password_or_ready() {
    let mut auth = AuthMachine::default();
    auth.observe(&state_for_code("authenticationCodeTypeTelegramMessage"))
        .unwrap();
    assert_eq!(auth.code_delivery(), Some(CodeDelivery::Telegram));
    let challenge = auth.challenge().unwrap();
    let request = auth
        .answer(challenge, AuthInput::Code("12345".into()))
        .unwrap();
    assert_schema(&serialized(request));
    assert!(matches!(
        auth.answer(challenge, AuthInput::Code("12345".into())),
        Err(AuthError::AlreadyPending)
    ));
    auth.request_finished(
        challenge.generation,
        Err(Error::TdLib {
            code: 400,
            class: ErrorClass::Parameters,
            wait: None,
        }),
    );
    assert_eq!(auth.challenge(), Some(challenge));
    assert!(!auth.pending());
    auth.answer(challenge, AuthInput::Code("54321".into()))
        .unwrap();
    auth.observe(&update(
        json!({"@type":"authorizationStateWaitPassword","password_hint":"private-hint"}),
    ))
    .unwrap();
    assert_eq!(auth.challenge().unwrap().kind, AuthKind::Password);
    // A delayed reply to the old code request cannot mutate the password challenge.
    auth.request_finished(challenge.generation, Err(Error::Timeout));
    assert!(auth.last_error().is_none());
    let password = auth.challenge().unwrap();
    assert_schema(&serialized(
        auth.answer(password, AuthInput::Password(" secret password ".into()))
            .unwrap(),
    ));
    set(&mut auth, "authorizationStateReady");
    assert!(auth.is_ready());
}

#[test]
fn session_restart_can_begin_ready_without_reentering_a_phone_number() {
    let mut auth = AuthMachine::default();
    set(&mut auth, "authorizationStateReady");
    assert!(auth.is_ready());
    let ready = auth.challenge().unwrap();
    assert!(matches!(
        auth.answer(ready, AuthInput::Phone("+391234567890".into())),
        Err(AuthError::WrongInput)
    ));
    set(&mut auth, "authorizationStateLoggingOut");
    assert!(!auth.is_ready());
    set(&mut auth, "authorizationStateClosing");
    set(&mut auth, "authorizationStateClosed");
    assert!(!auth.is_ready());
}

#[test]
fn stale_inputs_email_flows_and_unknown_methods_are_explicit() {
    let mut auth = AuthMachine::default();
    let phone = set(&mut auth, "authorizationStateWaitPhoneNumber");
    let phone_request = serialized(
        auth.answer(phone, AuthInput::Phone("+391234567890".into()))
            .unwrap(),
    );
    assert_schema(&phone_request);
    auth.observe(&update(json!({"@type":"authorizationStateWaitEmailAddress","allow_apple_id":false,"allow_google_id":true}))).unwrap();
    assert!(matches!(
        auth.answer(phone, AuthInput::Phone("+391234567890".into())),
        Err(AuthError::StaleChallenge)
    ));
    let email = auth.challenge().unwrap();
    assert_schema(&serialized(
        auth.answer(
            email,
            AuthInput::EmailAddress("test@example.invalid".into()),
        )
        .unwrap(),
    ));
    auth.observe(&update(json!({"@type":"authorizationStateWaitEmailCode","code_info":{"email_address_pattern":"t***@example.invalid","length":6}}))).unwrap();
    let code = auth.challenge().unwrap();
    assert_schema(&serialized(
        auth.answer(code, AuthInput::EmailCode("123456".into()))
            .unwrap(),
    ));
    set(&mut auth, "authorizationStateWaitPremiumPurchase");
    assert_eq!(auth.challenge().unwrap().kind, AuthKind::PremiumPurchase);
    set(&mut auth, "authorizationStateWaitRegistration");
    assert_eq!(auth.challenge().unwrap().kind, AuthKind::Registration);
    set(&mut auth, "authorizationStateFutureMethod");
    assert_eq!(auth.challenge().unwrap().kind, AuthKind::Unsupported);
    assert!(!auth.is_ready());
}

#[test]
fn a_code_to_scan_is_asked_for_only_instead_of_a_number() {
    let mut auth = AuthMachine::default();
    auth.observe(&update(
        json!({"@type":"authorizationStateWaitPhoneNumber"}),
    ))
    .unwrap();
    let phone = auth.challenge().unwrap();
    assert_eq!(auth.qr_link(), None);
    auth.answer(phone, AuthInput::QrCode).unwrap();
    assert!(auth.pending());
    auth.observe(&update(json!({"@type":"authorizationStateWaitOtherDeviceConfirmation","link":"tg://login?token=one"}))).unwrap();
    assert_eq!(auth.qr_link(), Some("tg://login?token=one"));
    let first = auth.challenge().unwrap();
    assert!(!auth.pending());
    assert_eq!(
        auth.answer(first, AuthInput::QrCode).err(),
        Some(AuthError::WrongInput)
    );
    auth.observe(&update(json!({"@type":"authorizationStateWaitOtherDeviceConfirmation","link":"tg://login?token=two"}))).unwrap();
    assert_eq!(auth.qr_link(), Some("tg://login?token=two"));
    assert_ne!(auth.challenge(), Some(first));
    auth.observe(&update(
        json!({"@type":"authorizationStateWaitPassword","password_hint":""}),
    ))
    .unwrap();
    assert_eq!(auth.qr_link(), None);
}

#[test]
fn auth_debug_errors_never_contain_credentials_codes_links_or_hints() {
    let mut auth = AuthMachine::default();
    auth.observe(&update(json!({"@type":"authorizationStateWaitOtherDeviceConfirmation","link":"tg://login?token=secret-token"}))).unwrap();
    assert!(!format!("{auth:?}").contains("secret-token"));
    auth.observe(&update(
        json!({"@type":"authorizationStateWaitPassword","password_hint":"secret-hint"}),
    ))
    .unwrap();
    assert!(!format!("{auth:?}").contains("secret-hint"));
    assert!(
        !format!("{:?}", AuthInput::Password("secret-password".into())).contains("secret-password")
    );
    assert!(!format!("{:?}", parameters()).contains("0123456789abcdef"));
    let challenge = auth.challenge().unwrap();
    let request = auth
        .answer(challenge, AuthInput::Password("secret-password".into()))
        .unwrap();
    assert!(!format!("{request:?}").contains("secret-password"));
}

#[test]
fn missing_or_invalid_required_fields_are_rejected_without_mutating_valid_state() {
    let mut auth = AuthMachine::default();
    let challenge = set(&mut auth, "authorizationStateWaitPhoneNumber");
    assert!(
        auth.observe(&update(json!({"@type":"authorizationStateWaitCode"})))
            .is_err()
    );
    assert_eq!(auth.challenge(), Some(challenge));
    assert!(
        auth.answer(challenge, AuthInput::Phone("not a phone".into()))
            .is_err()
    );
    assert!(!auth.pending());
    assert!(
        auth.answer(challenge, AuthInput::Password("secret".into()))
            .is_err()
    );
    assert!(!auth.pending());
    let mut invalid = parameters();
    invalid.database_directory = "relative".into();
    let challenge = set(&mut auth, "authorizationStateWaitTdlibParameters");
    assert!(auth.parameters(challenge, invalid).is_err());
}
