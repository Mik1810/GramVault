use super::*;
use std::time::Instant;

fn parse(text: &str) -> Command {
    serde_json::from_str(text).unwrap()
}

fn challenge(kind: AuthKind) -> Challenge {
    Challenge {
        generation: 7,
        kind,
    }
}

#[test]
fn commands_parse_with_defaults_and_unknown_fields_are_refused() {
    assert!(matches!(
        parse(r#"{"command":"list_channels"}"#),
        Command::ListChannels {
            offset: 0,
            limit: 200
        }
    ));
    assert!(matches!(
        parse(r#"{"command":"reconcile"}"#),
        Command::Reconcile { copy_checks: 20 }
    ));
    // serde ignores extra fields on unit variants of an internally tagged
    // enum; variants with data refuse them.
    assert!(
        serde_json::from_str::<Command>(r#"{"command":"reconcile","copy_checks":1,"extra":1}"#)
            .is_err()
    );
    assert!(serde_json::from_str::<Command>(r#"{"command":"delete_everything"}"#).is_err());
}

#[test]
fn validation_refuses_bad_input_before_any_request() {
    let refused = [
        (
            r#"{"command":"answer","generation":1,"value":"   "}"#,
            CommandError::Value,
        ),
        (
            r#"{"command":"list_channels","limit":0}"#,
            CommandError::Page,
        ),
        (
            r#"{"command":"list_channels","limit":1001}"#,
            CommandError::Page,
        ),
        (
            r#"{"command":"select_channel","chat_id":5,"vault_id":"17a6db3c-0000-4000-8000-000000000001"}"#,
            CommandError::Channel,
        ),
        (
            r#"{"command":"select_channel","chat_id":-5,"vault_id":"00000000-0000-0000-0000-000000000000"}"#,
            CommandError::Channel,
        ),
        (
            r#"{"command":"adopt_vault","confirm_chat_id":-5,"genesis_hash":" "}"#,
            CommandError::Confirmation,
        ),
        (
            r#"{"command":"import_folder","source":"relative/dir"}"#,
            CommandError::RelativePath,
        ),
        (
            r#"{"command":"export_vault","destination":"out"}"#,
            CommandError::RelativePath,
        ),
        (
            r#"{"command":"reconcile","copy_checks":10001}"#,
            CommandError::CopyChecks,
        ),
    ];
    for (text, expected) in refused {
        assert_eq!(parse(text).validate(), Err(expected), "{text}");
    }
    let absolute = if cfg!(windows) { r"C:\\in" } else { "/in" };
    let accepted = [
        r#"{"command":"answer","generation":1,"value":"+390000000000"}"#.to_owned(),
        r#"{"command":"select_channel","chat_id":-5,"vault_id":"17a6db3c-0000-4000-8000-000000000001"}"#.to_owned(),
        format!(r#"{{"command":"import_folder","source":"{absolute}"}}"#),
        r#"{"command":"logout"}"#.to_owned(),
    ];
    for text in accepted {
        assert_eq!(parse(&text).validate(), Ok(()), "{text}");
    }
}

#[test]
fn answers_follow_the_current_challenge_and_stale_forms_are_refused() {
    let value = || "  12345 ".to_owned();
    assert!(matches!(
        auth_input(challenge(AuthKind::Code), 7, value()),
        Ok(AuthInput::Code(code)) if code == "12345"
    ));
    assert!(matches!(
        auth_input(challenge(AuthKind::Password), 7, value()),
        Ok(AuthInput::Password(_))
    ));
    assert!(matches!(
        auth_input(challenge(AuthKind::Phone), 7, value()),
        Ok(AuthInput::Phone(_))
    ));
    assert_eq!(
        auth_input(challenge(AuthKind::Code), 6, value()).err(),
        Some(CommandError::StaleChallenge)
    );
    assert_eq!(
        auth_input(challenge(AuthKind::Ready), 7, value()).err(),
        Some(CommandError::NotAsked)
    );
    assert_eq!(
        auth_input(challenge(AuthKind::OtherDeviceConfirmation), 7, value()).err(),
        Some(CommandError::Unsupported)
    );
}

#[test]
fn debug_and_snapshots_never_carry_the_typed_value() {
    let secret = "+391234567890";
    let command = parse(&format!(
        r#"{{"command":"answer","generation":1,"value":"{secret}"}}"#
    ));
    assert!(!format!("{command:?}").contains(secret));
    assert_eq!(format!("{command:?}"), "Command(answer)");
    let closed = serde_json::to_string(&Snapshot::closed()).unwrap();
    assert!(closed.contains(r#""state":"Closed""#));
    assert!(!closed.contains("title"));
}

#[test]
fn edits_take_one_node_or_a_selection() {
    let (a, b) = (
        "8e7b1c52-4d6a-4f1e-9b3a-2c5d7e9f0a1b",
        "1f2e3d4c-5b6a-4978-8a9b-0c1d2e3f4a5b",
    );
    let single = parse(&format!(r#"{{"command":"trash","node":"{a}"}}"#));
    assert!(matches!(&single, Command::Trash { node: Some(_), nodes } if nodes.is_empty()));
    let many = parse(&format!(r#"{{"command":"restore","nodes":["{a}","{b}"]}}"#));
    assert!(matches!(&many, Command::Restore { node: None, nodes } if nodes.len() == 2));
    assert!(many.changes_catalog());
    // A folder cannot be moved into itself, even within a selection.
    assert_eq!(
        parse(&format!(
            r#"{{"command":"move","nodes":["{a}","{b}"],"parent":"{b}"}}"#
        ))
        .validate(),
        Err(CommandError::MoveIntoItself)
    );
    // Each node once, in order; an empty selection is refused.
    let id = |text: &str| text.parse::<NodeId>().unwrap();
    assert_eq!(
        selection(Some(id(a)), vec![id(b), id(a)]).unwrap(),
        vec![id(a), id(b)]
    );
    assert!(selection(None, Vec::new()).is_err());
}

#[test]
fn explorer_edits_carry_node_ids_and_refuse_bad_names_or_ids() {
    let node = "8e7b1c52-4d6a-4f1e-9b3a-2c5d7e9f0a1b";
    let command = parse(&format!(
        r#"{{"command":"rename","node":"{node}","name":"Tesi.pdf"}}"#
    ));
    assert!(matches!(&command, Command::Rename { node: id, .. } if id.to_string() == node));
    assert_eq!(command.validate(), Ok(()));
    assert!(command.changes_catalog());
    assert_eq!(
        parse(&format!(
            r#"{{"command":"rename","node":"{node}","name":"  "}}"#
        ))
        .validate(),
        Err(CommandError::Name)
    );
    assert!(matches!(
        parse(r#"{"command":"create_folder","name":"Nuova"}"#),
        Command::CreateFolder { parent: None, .. }
    ));
    assert!(matches!(
        parse(&format!(
            r#"{{"command":"import_folder","source":"/in","parent":"{node}"}}"#
        )),
        Command::ImportFolder {
            parent: Some(_),
            ..
        }
    ));
    let other = "1f2e3d4c-5b6a-4978-8a9b-0c1d2e3f4a5b";
    let moved = parse(&format!(
        r#"{{"command":"move","node":"{node}","parent":"{other}"}}"#
    ));
    assert_eq!(moved.validate(), Ok(()));
    assert!(moved.changes_catalog());
    assert_eq!(
        parse(&format!(
            r#"{{"command":"move","node":"{node}","parent":"{node}"}}"#
        ))
        .validate(),
        Err(CommandError::MoveIntoItself)
    );
    for refused in [
        r#"{"command":"trash","node":"not-a-uuid"}"#,
        r#"{"command":"trash","node":"00000000-0000-0000-0000-000000000000"}"#,
    ] {
        assert!(
            serde_json::from_str::<Command>(refused).is_err(),
            "{refused}"
        );
    }
    // Without any node the command parses but is refused before running.
    assert_eq!(
        parse(r#"{"command":"restore"}"#).validate(),
        Err(CommandError::NoSelection)
    );
}

#[test]
fn offline_only_status_close_and_logout_stay_available() {
    use crate::session::Connection;
    assert!(offline(Connection::WaitingForNetwork));
    assert!(offline(Connection::Connecting));
    assert!(!offline(Connection::Ready));
    assert!(!offline(Connection::Updating));
    for local in [
        r#"{"command":"vault_status"}"#,
        r#"{"command":"close"}"#,
        r#"{"command":"logout"}"#,
    ] {
        assert!(!parse(local).needs_connection(), "{local}");
    }
    for remote in [
        r#"{"command":"create_folder","name":"A"}"#,
        r#"{"command":"open_vault"}"#,
        r#"{"command":"export_vault","destination":"/out"}"#,
        r#"{"command":"open_file","node":"8e7b1c52-4d6a-4f1e-9b3a-2c5d7e9f0a1b"}"#,
    ] {
        assert!(parse(remote).needs_connection(), "{remote}");
    }
    let snapshot = serde_json::to_value(Snapshot::closed()).unwrap();
    assert_eq!(snapshot["connection"], "Unknown");
    assert!(snapshot["pending_operations"].is_null());
}

#[test]
fn pending_work_is_completed_in_background_with_backoff() {
    use crate::session::Connection;
    let start = Instant::now();
    let mut background = Background::default();
    // Nothing pending, no vault or offline: no automatic sends.
    assert!(!background.due(None, Connection::Ready, start));
    assert!(!background.due(Some(0), Connection::Ready, start));
    assert!(!background.due(Some(3), Connection::WaitingForNetwork, start));
    assert!(background.due(Some(3), Connection::Ready, start));
    // Successful steps follow each other without waiting.
    background.record(start, true);
    assert_eq!(background.wait(), Duration::ZERO);
    assert!(background.due(Some(3), Connection::Ready, start));
    // After a failure: one minute, then doubling up to the maximum.
    background.record(start, false);
    assert_eq!(background.wait(), BACKGROUND_INTERVAL);
    assert!(!background.due(Some(3), Connection::Ready, start + BACKGROUND_INTERVAL / 2));
    assert!(background.due(Some(3), Connection::Ready, start + BACKGROUND_INTERVAL));
    background.record(start, false);
    assert_eq!(background.wait(), BACKGROUND_INTERVAL * 2);
    for _ in 0..20 {
        background.record(start, false);
    }
    assert_eq!(background.wait(), BACKGROUND_MAX);
    background.record(start, true);
    assert_eq!(background.wait(), Duration::ZERO);
}

#[test]
fn the_channel_is_checked_at_opening_and_after_a_reconnection() {
    use crate::session::Connection;
    let start = Instant::now();
    let first = gramvault_domain::VaultId::new_random();
    let other = gramvault_domain::VaultId::new_random();
    let mut checks = ChannelCheck::default();
    // A connection lost before any check does not count as a reconnection.
    checks.observe(Connection::WaitingForNetwork);
    assert_eq!(checks.due(first, start), Some(CheckKind::Startup));
    checks.done(first, start);
    assert_eq!(checks.due(first, start), None);
    // Updating is not a loss; Connecting or no network is.
    checks.observe(Connection::Updating);
    checks.observe(Connection::Ready);
    assert_eq!(checks.due(first, start + RECHECK_EVERY / 2), None);
    checks.observe(Connection::Connecting);
    checks.observe(Connection::Ready);
    // At most one check every RECHECK_EVERY, kept due until it can run.
    assert_eq!(checks.due(first, start + RECHECK_EVERY / 2), None);
    let later = start + RECHECK_EVERY;
    assert_eq!(checks.due(first, later), Some(CheckKind::Reconnect));
    checks.done(first, later);
    assert_eq!(checks.due(first, later + RECHECK_EVERY / 2), None);
    // Another archive is checked at opening, whatever happened before.
    checks.observe(Connection::WaitingForNetwork);
    assert_eq!(checks.due(other, later), Some(CheckKind::Startup));
    checks.done(other, later);
    assert_eq!(checks.due(other, later + RECHECK_EVERY / 2), None);
}

/// STORAGE-02: a message from another PC is read shortly after the burst
/// ends, and a channel nothing was heard from is read again every few
/// minutes; neither restarts the sweep of remote copies.
#[test]
fn the_channel_is_read_again_after_activity_and_when_idle() {
    let start = Instant::now();
    let vault = gramvault_domain::VaultId::new_random();
    let mut checks = ChannelCheck::default();
    // Before the first check, the startup check covers any activity.
    checks.activity(start);
    assert_eq!(checks.due(vault, start), Some(CheckKind::Startup));
    checks.done(vault, start);
    assert_eq!(checks.due(vault, start + ACTIVITY_SETTLE), None);
    // A burst: read once, ACTIVITY_SETTLE after its last message.
    checks.activity(start + Duration::from_secs(1));
    checks.activity(start + Duration::from_secs(2));
    assert_eq!(checks.due(vault, start + Duration::from_secs(3)), None);
    let read = start + Duration::from_secs(2) + ACTIVITY_SETTLE;
    assert_eq!(checks.due(vault, read), Some(CheckKind::Activity));
    checks.done(vault, read);
    assert_eq!(checks.due(vault, read + ACTIVITY_SETTLE), None);
    // Nothing heard: the safety net after IDLE_RECHECK_EVERY.
    assert_eq!(checks.due(vault, read + IDLE_RECHECK_EVERY / 2), None);
    assert_eq!(
        checks.due(vault, read + IDLE_RECHECK_EVERY),
        Some(CheckKind::Idle)
    );
    assert_eq!(CheckKind::Activity.label(), CHANNEL_RECHECK);
    assert!(!CheckKind::Activity.sweeps_copies() && !CheckKind::Idle.sweeps_copies());
    assert!(CheckKind::Startup.sweeps_copies() && CheckKind::Reconnect.sweeps_copies());
}

#[test]
fn a_recheck_shows_only_what_is_new() {
    let quiet = json!({"access":"Ok","read_only":null,"replay_applied":0,"copies_missing":3});
    assert!(
        !recheck_worth_showing(&quiet, &Value::Null),
        "known missing copies stay quiet"
    );
    let applied = json!({"access":"Ok","read_only":null,"replay_applied":2});
    assert!(recheck_worth_showing(&applied, &Value::Null));
    let fork = json!({"access":"Ok","read_only":"EventFork","replay_applied":0});
    assert!(
        recheck_worth_showing(&fork, &Value::Null),
        "a new block is shown"
    );
    assert!(!recheck_worth_showing(&fork, &json!("EventFork")), "once");
    let denied = json!({"access":"Denied","read_only":null});
    assert!(recheck_worth_showing(&denied, &Value::Null));
}

#[test]
fn the_copy_sweep_runs_until_no_copy_is_unknown_and_stops_when_stuck() {
    let start = Instant::now();
    let mut sweep = CopySweep::default();
    // Right after opening: due at once.
    assert!(sweep.due(start));
    // Copies left and decreasing: the next step is due straight away.
    sweep.record(start, Some(25));
    assert!(sweep.due(start));
    sweep.record(start, Some(15));
    assert!(sweep.due(start));
    // None left: the next look comes after SWEEP_EVERY.
    sweep.record(start, Some(0));
    assert!(!sweep.due(start + SWEEP_EVERY / 2));
    assert!(sweep.due(start + SWEEP_EVERY));
    // A step that changes nothing, or fails, waits for the next look too.
    let mut stuck = CopySweep::default();
    stuck.record(start, Some(8));
    stuck.record(start, Some(8));
    assert!(!stuck.due(start + SWEEP_EVERY / 2));
    let mut failed = CopySweep::default();
    failed.record(start, None);
    assert!(!failed.due(start + SWEEP_EVERY / 2));
    assert!(failed.due(start + SWEEP_EVERY));
    // Opening an archive puts the copies at the front: no startup reads.
    assert_eq!(STARTUP_COPY_CHECKS, 0);
}

#[test]
fn automatic_checkpoints_wait_for_the_setting_and_back_off_after_a_failure() {
    let start = Instant::now();
    let mut auto = AutoCheckpoint::default();
    // Nothing until the window sends its setting.
    assert_eq!(auto.due_to_look(start), None);
    auto.set(500);
    assert_eq!(auto.due_to_look(start), Some(500));
    // Looked: not again within a minute.
    auto.looked(start);
    assert_eq!(auto.due_to_look(start + CHECKPOINT_LOOK_EVERY / 2), None);
    assert_eq!(auto.due_to_look(start + CHECKPOINT_LOOK_EVERY), Some(500));
    // A failure waits CHECKPOINT_RETRY.
    auto.failed(start);
    assert_eq!(auto.due_to_look(start + CHECKPOINT_RETRY / 2), None);
    assert_eq!(auto.due_to_look(start + CHECKPOINT_RETRY), Some(500));
    // A new setting applies at once; 0 turns them off.
    auto.set(200);
    assert_eq!(auto.due_to_look(start), Some(200));
    auto.set(0);
    assert_eq!(auto.due_to_look(start + CHECKPOINT_RETRY), None);
    // The command is local and bounded.
    let ok = parse(r#"{"command":"auto_checkpoint","every":500}"#);
    assert!(ok.validate().is_ok() && !ok.needs_connection());
    assert!(
        parse(r#"{"command":"auto_checkpoint","every":1000000}"#)
            .validate()
            .is_err()
    );
    assert!(!parse(r#"{"command":"checkpoint_status"}"#).needs_connection());
}

#[test]
fn a_check_after_a_reconnection_is_shown_only_when_it_found_something() {
    let clean = json!({
        "access": "Ok", "read_only": null, "copies_missing": 0, "copies_inaccessible": 0,
        "still_ambiguous": 0, "unresolved_events": 0, "replay_applied": 0, "copies_available": 20,
    });
    assert!(!check_found_something(&clean));
    for (key, value) in [
        ("read_only", json!("EventFork")),
        ("access", json!("Denied")),
        ("copies_missing", json!(1)),
        ("copies_inaccessible", json!(2)),
        ("still_ambiguous", json!(1)),
        ("unresolved_events", json!(3)),
        ("replay_applied", json!(1)),
    ] {
        let mut report = clean.clone();
        report[key] = value;
        assert!(check_found_something(&report), "{key}");
    }
}

#[test]
fn background_work_counts_operations_and_interrupted_jobs() {
    assert_eq!(Work::default().total(), None);
    let work = |operations, jobs| Work {
        operations,
        jobs,
        ..Work::default()
    };
    assert_eq!(work(Some(0), Some(0)).total(), Some(0));
    assert_eq!(work(Some(2), Some(1)).total(), Some(3));
    // A failed count does not hide the other kind of work.
    assert_eq!(work(None, Some(1)).total(), Some(1));
    assert_eq!(work(Some(4), None).total(), Some(4));
}

#[test]
fn start_uses_the_saved_channel_or_a_chosen_one_with_exactly_one_vault() {
    assert!(matches!(
        parse(r#"{"command":"start"}"#),
        Command::Start { chat_id: None }
    ));
    let chosen = parse(r#"{"command":"start","chat_id":-1001234}"#);
    assert_eq!(chosen.validate(), Ok(()));
    // Start waits for the connection itself instead of being refused offline.
    assert!(chosen.changes_catalog() && !chosen.needs_connection());
    assert_eq!(
        parse(r#"{"command":"start","chat_id":5}"#).validate(),
        Err(CommandError::Channel)
    );
    let mut found = std::collections::BTreeSet::new();
    assert_eq!(
        vault_choice(&found),
        Err(CommandError::NoVaultInChannel.into())
    );
    let first = Uuid::new_v4();
    found.insert(first);
    assert_eq!(vault_choice(&found), Ok(first));
    found.insert(Uuid::new_v4());
    assert_eq!(vault_choice(&found), Err(CommandError::ManyVaults.into()));
}

#[test]
fn dropped_paths_and_downloads_are_checked_before_queueing() {
    let absolute = if cfg!(windows) {
        r"C:\\in\\a.txt"
    } else {
        "/in/a.txt"
    };
    let dropped = parse(&format!(
        r#"{{"command":"import_paths","paths":["{absolute}"]}}"#
    ));
    assert_eq!(dropped.validate(), Ok(()));
    assert!(dropped.changes_catalog() && dropped.needs_connection());
    assert_eq!(
        parse(r#"{"command":"import_paths","paths":[]}"#).validate(),
        Err(CommandError::DroppedItems)
    );
    assert_eq!(
        parse(r#"{"command":"import_paths","paths":["rel/a.txt"]}"#).validate(),
        Err(CommandError::RelativePath)
    );
    let node = "8e7b1c52-4d6a-4f1e-9b3a-2c5d7e9f0a1b";
    let download = parse(&format!(r#"{{"command":"download_file","node":"{node}"}}"#));
    assert_eq!(download.validate(), Ok(()));
    // A download never changes the tree.
    assert!(!download.changes_catalog() && download.needs_connection());
    assert_eq!(
        parse(&format!(
            r#"{{"command":"download_file","node":"{node}","destination":"out"}}"#
        ))
        .validate(),
        Err(CommandError::RelativePath)
    );
}

#[test]
fn cache_commands_never_change_the_tree() {
    for text in [
        r#"{"command":"cache_usage"}"#,
        r#"{"command":"free_space"}"#,
    ] {
        let command = parse(text);
        assert_eq!(command.validate(), Ok(()));
        assert!(
            !command.changes_catalog() && command.needs_connection(),
            "{text}"
        );
    }
}

#[test]
fn only_writing_commands_invalidate_the_explorer() {
    assert!(parse(r#"{"command":"create_checkpoint"}"#).changes_catalog());
    assert!(parse(r#"{"command":"drain_uploads"}"#).changes_catalog());
    assert!(!parse(r#"{"command":"vault_status"}"#).changes_catalog());
    assert!(!parse(r#"{"command":"verify_restore"}"#).changes_catalog());
    // The local check and the space report read only, even offline.
    for command in [
        r#"{"command":"check_catalog"}"#,
        r#"{"command":"storage_space"}"#,
        r#"{"command":"check_status"}"#,
        r#"{"command":"stop_check"}"#,
    ] {
        let parsed = parse(command);
        assert!(
            !parsed.changes_catalog() && !parsed.needs_connection(),
            "{command}"
        );
    }
    // Opening downloads into the cache but never changes the tree.
    assert!(
        !parse(r#"{"command":"open_file","node":"8e7b1c52-4d6a-4f1e-9b3a-2c5d7e9f0a1b"}"#)
            .changes_catalog()
    );
}

#[test]
fn only_network_changes_seen_while_running_reach_tdlib() {
    use gramvault_platform::network::Internet::{Available, Missing};
    let start = Instant::now();
    let at = |seconds: u64| start + Duration::from_secs(seconds);
    let mut watch = NetworkWatch::default();
    // The first reading only sets the baseline, whatever it is.
    assert_eq!(watch.change(at(0), Some(Missing)), None);
    // Back online: TDLib reconnects at once.
    assert_eq!(watch.change(at(1), Some(Available)), Some(true));
    assert_eq!(watch.change(at(2), Some(Available)), None);
    // Readings closer than a second apart are not taken.
    assert_eq!(watch.change(at(2), Some(Missing)), None);
    // Lost: TDLib waits for the network.
    assert_eq!(watch.change(at(3), Some(Missing)), Some(false));
    // An unknown reading changes nothing and keeps the last state.
    assert_eq!(watch.change(at(4), None), None);
    assert_eq!(watch.change(at(5), Some(Available)), Some(true));
    // A network where Windows never reports Internet access is never
    // declared missing.
    let mut blocked = NetworkWatch::default();
    for second in 0..5 {
        assert_eq!(blocked.change(at(second), Some(Missing)), None);
    }
}

#[test]
fn a_channel_is_an_archive_empty_or_occupied() {
    use std::collections::BTreeSet;
    let none = BTreeSet::new();
    // Only Telegram's own creation message, or nothing at all.
    assert_eq!(channel_state(&none, 1, 1), Ok(ChannelState::Empty));
    assert_eq!(channel_state(&none, 0, 0), Ok(ChannelState::Empty));
    // Any other message makes it occupied.
    assert_eq!(channel_state(&none, 2, 1), Ok(ChannelState::Occupied));
    assert_eq!(channel_state(&none, 1, 0), Ok(ChannelState::Occupied));
    assert_eq!(channel_state(&none, 2, 2), Ok(ChannelState::Occupied));
    let one = BTreeSet::from([Uuid::new_v4()]);
    let id = *one.first().unwrap();
    assert_eq!(channel_state(&one, 9, 1), Ok(ChannelState::Archive(id)));
    let two = BTreeSet::from([Uuid::new_v4(), Uuid::new_v4()]);
    assert!(channel_state(&two, 9, 1).is_err());
}

#[test]
fn archive_commands_are_checked_before_anything_is_sent() {
    let parse = |json: &str| serde_json::from_str::<Command>(json).unwrap();
    assert!(
        parse(r#"{"command":"create_archive","title":"GramVault"}"#)
            .validate()
            .is_ok()
    );
    assert_eq!(
        parse(r#"{"command":"create_archive","title":"   "}"#).validate(),
        Err(CommandError::ArchiveTitle)
    );
    let long = format!(
        r#"{{"command":"create_archive","title":"{}"}}"#,
        "a".repeat(129)
    );
    assert_eq!(parse(&long).validate(), Err(CommandError::ArchiveTitle));
    // The window sends the channel description in the user's language.
    assert!(
        parse(r#"{"command":"create_archive","title":"x","description":"Archivio GramVault"}"#)
            .validate()
            .is_ok()
    );
    let long = format!(
        r#"{{"command":"create_archive","title":"x","description":"{}"}}"#,
        "a".repeat(256)
    );
    assert_eq!(
        parse(&long).validate(),
        Err(CommandError::ArchiveDescription)
    );
    assert_eq!(
        parse(r#"{"command":"initialize_channel","chat_id":5}"#).validate(),
        Err(CommandError::Channel)
    );
    assert!(
        parse(r#"{"command":"initialize_channel","chat_id":-5}"#)
            .validate()
            .is_ok()
    );
    assert!(parse(r#"{"command":"create_archive","title":"x"}"#).changes_catalog());
}

#[test]
fn the_transfer_list_is_a_local_read() {
    let command = parse(r#"{"command":"transfers"}"#);
    assert_eq!(command.label(), "transfers");
    assert!(command.validate().is_ok());
    assert!(!command.needs_connection() && !command.changes_catalog());
}

#[test]
fn retry_needs_the_channel_and_cancel_is_local() {
    let id = "00000000-0000-4000-8000-000000000001";
    let retry = parse(&format!(
        r#"{{"command":"retry_operation","operation":"{id}"}}"#
    ));
    let cancel = parse(&format!(
        r#"{{"command":"cancel_operation","operation":"{id}"}}"#
    ));
    assert_eq!(
        (retry.label(), cancel.label()),
        ("retry_operation", "cancel_operation")
    );
    assert!(retry.needs_connection() && retry.changes_catalog());
    assert!(!cancel.needs_connection() && cancel.changes_catalog());
    assert!(
        serde_json::from_str::<Command>(r#"{"command":"cancel_operation","operation":"x"}"#)
            .is_err()
    );
}
#[test]
fn encrypted_creation_requires_a_saved_key_and_a_password_without_debug_leaks() {
    let make = |password: &str, recovery_saved: bool| {
        parse(
            &json!({
                "command": "create_archive",
                "title": "Private archive",
                "encryption": {
                    "password": password,
                    "recovery_key": "test-key-not-for-logs",
                    "recovery_saved": recovery_saved,
                },
            })
            .to_string(),
        )
    };
    assert_eq!(
        make("short", true).validate(),
        Err(CommandError::ArchivePassword)
    );
    assert_eq!(
        make(" password for test", false).validate(),
        Err(CommandError::ArchiveRecoveryKey)
    );
    let valid = make("password for test", true);
    assert_eq!(valid.validate(), Ok(()));
    assert_eq!(format!("{valid:?}"), "Command(create_archive)");
    let Command::CreateArchive {
        encryption: Some(encryption),
        ..
    } = valid
    else {
        unreachable!()
    };
    assert!(matches!(
        encryption.into_key_and_password(),
        Err(CommandError::ArchiveRecoveryKey)
    ));
}
#[test]
fn unlock_command_validates_scope_and_redacts_the_credential() {
    let make = |chat: i64, hash: String, credential: &str| {
        parse(
            &json!({
                "command": "unlock_archive",
                "confirm_chat_id": chat,
                "genesis_hash": hash,
                "value": credential,
            })
            .to_string(),
        )
    };
    let genesis = "af".repeat(32);
    let unlock = make(-10042, genesis.clone(), "synthetic secret");
    assert_eq!(unlock.validate(), Ok(()));
    assert_eq!(format!("{unlock:?}"), "Command(unlock_archive)");
    assert!(unlock.changes_catalog());
    assert_eq!(
        make(42, genesis.clone(), "synthetic secret").validate(),
        Err(CommandError::Confirmation)
    );
    assert_eq!(
        make(-10042, "not a hash".into(), "synthetic secret").validate(),
        Err(CommandError::Confirmation)
    );
    assert_eq!(
        make(-10042, genesis, "").validate(),
        Err(CommandError::ArchiveUnlockValue)
    );
}

/// STORAGE-03: realigning names the copy and the queue the window counted,
/// replaces the catalog and needs Telegram.
#[test]
fn realigning_names_the_archive_and_the_queue_it_cancels() {
    let command = parse(
        r#"{"command":"realign_vault","vault_id":"17a6db3c-4a9e-44e7-ae81-79655eb7281b","queued":2}"#,
    );
    assert_eq!(command.label(), "realign_vault");
    assert!(command.changes_catalog());
    assert!(command.needs_connection());
    assert!(matches!(command, Command::RealignVault { queued: 2, .. }));
    assert!(
        serde_json::from_str::<Command>(r#"{"command":"realign_vault","queued":2}"#).is_err(),
        "the archive is named"
    );
}

/// STORAGE-03, phase 3: the list of changes left out is a local read; making
/// them again names the archive and at least one change.
#[test]
fn left_out_changes_are_read_offline_and_made_again_by_name() {
    let list = parse(r#"{"command":"left_out"}"#);
    assert_eq!(list.label(), "left_out");
    assert!(!list.needs_connection());
    assert!(!list.changes_catalog());
    let apply = parse(
        r#"{"command":"apply_left_out","vault_id":"17a6db3c-4a9e-44e7-ae81-79655eb7281b","operations":["27a6db3c-4a9e-44e7-ae81-79655eb7281b"]}"#,
    );
    assert_eq!(apply.label(), "apply_left_out");
    assert!(apply.changes_catalog());
    assert!(apply.needs_connection());
    assert_eq!(apply.validate(), Ok(()));
    let none = parse(
        r#"{"command":"apply_left_out","vault_id":"17a6db3c-4a9e-44e7-ae81-79655eb7281b","operations":[]}"#,
    );
    assert_eq!(none.validate(), Err(CommandError::NoSelection));
}

/// #65: the balanced frequency follows the size of the checkpoint and only
/// raises the setting for large archives.
#[test]
fn the_balanced_checkpoint_frequency_follows_the_checkpoint_size() {
    // A small archive keeps the slider: 13 MiB call for about 350.
    assert_eq!(balanced_checkpoint_every(0), 0);
    assert!(balanced_checkpoint_every(13 << 20).max(500) == 500);
    // 100,000 nodes and 200,000 changes, about 134 MiB: about 3,500.
    assert_eq!(balanced_checkpoint_every(134 << 20), 3_513);
    // Never above what the command accepts.
    assert_eq!(balanced_checkpoint_every(u64::MAX), MAX_CHECKPOINT_EVERY);
}

/// #65: the cleanup of superseded checkpoints runs only while it is on in
/// Settings, after a new checkpoint or when it is turned on, and waits
/// after a failure.
#[test]
fn the_checkpoint_cleanup_follows_the_setting() {
    let start = Instant::now();
    let mut auto = AutoCheckpoint::default();
    // Off by default: a checkpoint asks for nothing.
    auto.created();
    assert!(!auto.prune_wanted(start));
    // Turning it on asks for one at once.
    auto.set_prune(true);
    assert!(auto.prune_wanted(start));
    auto.pruned(true, start);
    assert!(!auto.prune_wanted(start));
    // Sent again unchanged with the frequency: no new cleanup.
    auto.set_prune(true);
    assert!(!auto.prune_wanted(start));
    // A new checkpoint asks for one; a failure waits CHECKPOINT_RETRY.
    auto.created();
    assert!(auto.prune_wanted(start));
    auto.pruned(false, start);
    assert!(!auto.prune_wanted(start + CHECKPOINT_RETRY / 2));
    assert!(auto.prune_wanted(start + CHECKPOINT_RETRY));
    // Turned off: nothing waits.
    auto.set_prune(false);
    assert!(!auto.prune_wanted(start + CHECKPOINT_RETRY));
    // The setting arrives with the frequency; older windows omit it.
    assert!(matches!(
        parse(r#"{"command":"auto_checkpoint","every":500}"#),
        Command::AutoCheckpoint { prune: false, .. }
    ));
    assert!(matches!(
        parse(r#"{"command":"auto_checkpoint","every":500,"prune":true}"#),
        Command::AutoCheckpoint { prune: true, .. }
    ));
}

/// STORAGE-03: after a realignment that read many changes again, the next
/// quiet moment makes a checkpoint, even below the usual frequency; only
/// while automatic checkpoints are on.
#[test]
fn a_realignment_asks_for_a_checkpoint_until_one_is_made() {
    let start = Instant::now();
    let mut auto = AutoCheckpoint::default();
    auto.set(500);
    auto.looked(start);
    assert!(!auto.wanted(302, 500), "below the frequency: not yet");
    auto.after_realign();
    assert_eq!(
        auto.due_to_look(start),
        Some(500),
        "looked at again at once"
    );
    assert!(auto.wanted(302, 500));
    // A failed attempt keeps the request for the retry.
    auto.failed(start);
    assert!(auto.wanted(302, 500));
    auto.created();
    assert!(!auto.wanted(302, 500));
    // Few changes left to cover: no early checkpoint.
    auto.after_realign();
    assert!(!auto.wanted(CHECKPOINT_AFTER_REALIGN - 1, 500));
    assert!(
        !auto.wanted(CHECKPOINT_AFTER_REALIGN + 1, 500),
        "the request is gone"
    );
    // Off: the driver never looks, so no checkpoint either.
    auto.set(0);
    auto.after_realign();
    assert_eq!(auto.due_to_look(start + CHECKPOINT_RETRY), None);
}

/// A recheck during a send would read the file back and hold the driver.
#[test]
fn a_light_recheck_waits_for_the_file_being_sent() {
    use crate::transfer_progress::{Direction, TransferProgress};
    let moving = |direction| {
        Some(TransferProgress {
            direction,
            done: 1,
            total: 2,
            files: 1,
            waiting: false,
        })
    };
    for kind in [CheckKind::Activity, CheckKind::Idle] {
        assert!(kind.waits_for(moving(Direction::Upload)));
        assert!(!kind.waits_for(moving(Direction::Download)));
        assert!(!kind.waits_for(None));
    }
    for kind in [CheckKind::Startup, CheckKind::Reconnect] {
        assert!(!kind.waits_for(moving(Direction::Upload)));
    }
}

/// Commands already waiting, taken faster than one tick apart, still leave
/// the periodic work its turn, and then go on being served.
#[tokio::test]
async fn frequent_commands_do_not_starve_the_periodic_work() {
    let (sender, mut commands) = tokio::sync::mpsc::channel(100);
    for n in 0..100 {
        sender.try_send(n).unwrap();
    }
    let mut commands = super::Inbox::new(&mut commands);
    let tick = Duration::from_millis(30);
    let mut due = None;
    let mut served = 0;
    while super::next_command(&mut due, tick, &mut commands)
        .await
        .is_some()
    {
        served += 1;
        assert!(served < 100, "the work never got its turn");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(served > 0);
    assert!(
        super::next_command(&mut due, tick, &mut commands)
            .await
            .is_some()
    );
}

/// Whoever asked for a checkpoint is answered when it cannot go on for the
/// limit, not while it only waits for a look or for other work.
#[test]
fn a_checkpoint_asked_for_does_not_wait_for_ever() {
    let start = std::time::Instant::now();
    let limit = super::STEP_LIMIT;
    assert!(!super::overdue(None, start + limit * 3));
    assert!(!super::overdue(Some(start), start + limit / 2));
    assert!(super::overdue(Some(start), start + limit));
}

#[test]
fn automatic_checks_are_off_until_asked_and_an_overdue_one_is_not_lost() {
    let now = Instant::now();
    let mut auto = AutoCheck::default();
    assert!(!auto.due_to_look(now));
    auto.set(7);
    assert!(auto.due_to_look(now));
    let day = 86_400;
    assert!(auto.wanted(None, 0), "never checked");
    assert!(!auto.wanted(Some(10 * day), 16 * day));
    assert!(auto.wanted(Some(10 * day), 17 * day));
    assert!(auto.wanted(Some(10 * day), 60 * day), "the app was closed");
    assert!(auto.wanted(Some(10 * day), 9 * day), "the clock went back");
    auto.looked(now);
    assert!(!auto.due_to_look(now + Duration::from_secs(59)));
    assert!(auto.due_to_look(now + Duration::from_secs(60)));
    auto.failed(now);
    assert!(!auto.due_to_look(now + Duration::from_secs(60)));
    auto.stopped(now);
    assert!(!auto.due_to_look(now + Duration::from_secs(3600)));
    auto.set(0);
    assert!(!auto.due_to_look(now + Duration::from_secs(90_000)));

    assert!(parse(r#"{"command":"start_check","scope":"unverified"}"#).needs_connection());
    assert!(!parse(r#"{"command":"auto_check","days":7}"#).needs_connection());
    assert_eq!(
        parse(r#"{"command":"auto_check","days":4000}"#).validate(),
        Err(CommandError::CheckEvery)
    );
}

mod flow;
mod telegram;
