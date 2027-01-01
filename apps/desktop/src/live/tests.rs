use super::*;
use std::collections::HashMap;

fn download_batch() -> Command {
    Command::QueueDownloads {
        vault_id: gramvault_domain::VaultId::new_random(),
        nodes: vec![gramvault_domain::NodeId::new_random()],
        destination: None,
    }
}

#[tokio::test]
async fn download_batch_with_no_session_reports_closed() {
    let core = LiveCore::new(None, None);
    let error = core
        .queue_download_batch(download_batch())
        .await
        .unwrap_err();
    assert_eq!(error.code, Code::SessionClosed);
}

#[tokio::test]
async fn download_batch_replies_wait_for_the_driver_and_survive_inbox_polls() {
    let (bus, mut commands) = CommandBus::new(1);
    let inbox = Inbox::default();
    let replies = Arc::new(CommandReplies::default());
    let mut sink = ThreadSink {
        emit: Arc::new(inbox.clone()),
        status: Arc::new(Mutex::new(LiveStatus::default())),
        mirror: gramvault_app::mirror::Hydrations::default(),
        pictures: Default::default(),
        saved_pictures: Default::default(),
        chat_photos: Default::default(),
        left_out_files: Default::default(),
        player: gramvault_app::stream::Player::default(),
        replies: replies.clone(),
        rebuilding: None,
    };
    let mut first = replies.submit(&bus, download_batch()).unwrap();
    assert_eq!(
        replies.submit(&bus, download_batch()).unwrap_err().code,
        Code::BusyRetry
    );
    let (first_id, _) = commands.next().await.unwrap();
    assert!(matches!(
        first.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    let second = replies.submit(&bus, download_batch()).unwrap();
    let (second_id, _) = commands.next().await.unwrap();

    sink.finished(
        second_id,
        "queue_downloads",
        Err(UserError::new(Code::SessionClosed)),
    );
    sink.finished(
        first_id,
        "queue_downloads",
        Ok(serde_json::json!({ "queued": 3 })),
    );
    assert!(inbox.poll(None).finished.is_empty());
    assert_eq!(
        first.await.unwrap().unwrap(),
        serde_json::json!({ "queued": 3 })
    );
    assert_eq!(second.await.unwrap().unwrap_err().code, Code::SessionClosed);

    let outstanding = replies.submit(&bus, download_batch()).unwrap();
    drop(commands);
    drop(sink);
    assert!(outstanding.await.is_err());
    assert_eq!(
        replies.submit(&bus, download_batch()).unwrap_err().code,
        Code::SessionClosed
    );
}

struct Layout {
    _dir: tempfile::TempDir,
    exe: PathBuf,
    data: PathBuf,
}

fn layout() -> Layout {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("bin");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&exe).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(exe.join(TDJSON), b"").unwrap();
    std::fs::write(data.join(API_FILE), b"").unwrap();
    Layout {
        _dir: dir,
        exe,
        data,
    }
}

fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
    let map: HashMap<String, OsString> = pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), OsString::from(value)))
        .collect();
    move |name| map.get(name).cloned()
}

#[test]
fn defaults_find_the_dll_beside_the_executable_and_a_new_profile() {
    let at = layout();
    let config = resolve(vars(&[]), &at.exe, &at.data).unwrap();
    assert_eq!(config.dll, at.exe.join(TDJSON));
    assert_eq!(
        config.api,
        Some(ApiSource::Development(at.data.join(API_FILE)))
    );
    assert!(config.new_profile);
    assert!(!config.profile_id.is_nil());
}

#[test]
fn the_only_saved_session_is_reused_and_several_need_a_choice() {
    let at = layout();
    let sessions = at.data.join("sessions");
    let first = Uuid::new_v4();
    std::fs::create_dir_all(sessions.join(first.to_string())).unwrap();
    std::fs::create_dir_all(sessions.join("not-a-profile")).unwrap();
    std::fs::write(
        sessions.join(Uuid::new_v4().to_string()),
        b"file, not a folder",
    )
    .unwrap();
    let config = resolve(vars(&[]), &at.exe, &at.data).unwrap();
    assert_eq!((config.profile_id, config.new_profile), (first, false));

    let second = Uuid::new_v4();
    std::fs::create_dir_all(sessions.join(second.to_string())).unwrap();
    let problem = resolve(vars(&[]), &at.exe, &at.data).unwrap_err();
    assert_eq!(problem.code, Code::SessionsAmbiguous);
    let chosen = second.to_string();
    let config = resolve(
        vars(&[("GRAMVAULT_PROFILE_ID", &chosen)]),
        &at.exe,
        &at.data,
    )
    .unwrap();
    assert_eq!((config.profile_id, config.new_profile), (second, false));
}

#[test]
fn missing_files_and_bad_values_are_explained_without_starting() {
    let at = layout();
    std::fs::remove_file(at.exe.join(TDJSON)).unwrap();
    assert!(resolve(vars(&[]), &at.exe, &at.data).unwrap_err().code == Code::InstallBroken);

    let at = layout();
    assert!(
        resolve(
            vars(&[("GRAMVAULT_ENV_FILE", &missing(&at))]),
            &at.exe,
            &at.data
        )
        .unwrap_err()
        .code
            == Code::DevCredentials
    );

    let at = layout();
    assert!(
        resolve(
            vars(&[("GRAMVAULT_ENV_FILE", "relative.env")]),
            &at.exe,
            &at.data
        )
        .is_err()
    );
    assert!(resolve(vars(&[("GRAMVAULT_PROFILE_ID", "nope")]), &at.exe, &at.data).is_err());
    let nil = Uuid::nil().to_string();
    assert!(resolve(vars(&[("GRAMVAULT_PROFILE_ID", &nil)]), &at.exe, &at.data).is_err());
    assert!(resolve(vars(&[]), &at.exe, Path::new("relative")).is_err());
}

fn missing(at: &Layout) -> String {
    at.data.join("absent.env").to_string_lossy().into_owned()
}

#[test]
fn credentials_come_from_development_files_first_then_the_saved_ones() {
    let at = layout();
    std::fs::remove_file(at.data.join(API_FILE)).unwrap();
    assert_eq!(resolve(vars(&[]), &at.exe, &at.data).unwrap().api, None);

    std::fs::write(at.data.join(PROTECTED_FILE), b"ciphertext").unwrap();
    assert_eq!(
        resolve(vars(&[]), &at.exe, &at.data).unwrap().api,
        Some(ApiSource::Saved(at.data.join(PROTECTED_FILE)))
    );

    let explicit = at.data.join("dev.env");
    std::fs::write(&explicit, b"").unwrap();
    let path = explicit.to_string_lossy().into_owned();
    assert_eq!(
        resolve(vars(&[("GRAMVAULT_ENV_FILE", &path)]), &at.exe, &at.data)
            .unwrap()
            .api,
        Some(ApiSource::Development(explicit))
    );
}

#[test]
fn without_credentials_the_setup_is_asked_for_and_nothing_runs() {
    let at = layout();
    std::fs::remove_file(at.data.join(API_FILE)).unwrap();
    let core = LiveCore::new(Some(at.data.clone()), Some(at.exe.clone()));
    let status = core.start(Recorder::default());
    assert!(!status.running);
    assert!(status.needs_credentials);
    assert_eq!(status.problem, None);
    assert_eq!(
        core.api_info(),
        ApiInfo {
            source: "none",
            api_id: None
        }
    );
    // Values are checked before anything is written.
    assert!(core.save_credentials("abc", "").unwrap_err().code == Code::ApiIdInvalid);
    assert!(core.save_credentials("12345", "xyz").unwrap_err().code == Code::ApiHashInvalid);
    assert!(!at.data.join(PROTECTED_FILE).exists());
}

#[cfg(windows)]
#[tokio::test]
async fn a_proxy_is_saved_without_a_session_and_shown_without_its_key() {
    let at = layout();
    let core = LiveCore::new(Some(at.data.clone()), Some(at.exe.clone()));
    assert_eq!(core.saved_proxy().unwrap(), None);
    let mut proxy = Proxy {
        server: "proxy.example.org".into(),
        port: 443,
        kind: ProxyKind::Mtproto {
            secret: "000102030405060708090a0b0c0d0e0f".into(),
        },
    };
    core.test_proxy(&proxy).await.unwrap();
    let saved = SavedProxy {
        enabled: true,
        proxy: proxy.clone(),
    };
    core.set_proxy(Some(saved.clone())).await.unwrap();
    let read = core.saved_proxy().unwrap().unwrap();
    assert_eq!(read, saved);
    assert_eq!(
        serde_json::to_value(ProxyInfo::from(&read)).unwrap(),
        serde_json::json!({"enabled":true,"kind":"mtproto","server":"proxy.example.org","port":443})
    );
    proxy.port = 0;
    let refused = core.test_proxy(&proxy).await.unwrap_err();
    assert_eq!(refused.code, Code::ProxyInvalid);
    core.set_proxy(None).await.unwrap();
    assert_eq!(core.saved_proxy().unwrap(), None);
}

#[test]
fn a_development_file_is_never_replaced_by_the_setup() {
    let at = layout();
    let core = LiveCore::new(Some(at.data.clone()), Some(at.exe.clone()));
    let problem = core
        .save_credentials("12345", "0123456789abcdef0123456789abcdef")
        .unwrap_err();
    assert_eq!(problem.code, Code::DevCredentialsInUse);
    assert!(!at.data.join(PROTECTED_FILE).exists());
}

#[cfg(windows)]
#[test]
fn saved_credentials_are_used_by_the_next_start() {
    let at = layout();
    std::fs::remove_file(at.data.join(API_FILE)).unwrap();
    let core = LiveCore::new(Some(at.data.clone()), Some(at.exe.clone()));
    core.save_credentials("12345", "0123456789abcdef0123456789abcdef")
        .unwrap();
    assert_eq!(
        core.api_info(),
        ApiInfo {
            source: "saved",
            api_id: Some(12345)
        }
    );
}

#[test]
fn the_inbox_reports_a_gap_when_unacknowledged_results_overflow() {
    let inbox = Inbox::default();
    for id in 1..=(INBOX as u64 + 5) {
        inbox.finished(&Finished {
            id: CommandId(id),
            command: "vault_status",
            ok: true,
            result: Value::Null,
            error: None,
        });
    }
    inbox.invalidated();
    inbox.hovering(Some((10.0, 20.0)));
    for index in 0..10 {
        inbox.dropped(vec![format!("C:\\in\\{index}.txt")], 1.0, 2.0);
    }
    inbox.dropped(Vec::new(), 0.0, 0.0);
    let view = inbox.poll(None);
    assert_eq!(view.finished.len(), INBOX);
    assert_eq!(view.finished[0].finished.id, CommandId(6));
    assert!(view.finished_gap);
    assert_eq!(view.finished_through, INBOX as u64 + 5);
    assert_eq!(view.catalog_generation, 1);
    // Only the latest drops are kept, an empty drop only ends the hover.
    assert_eq!(view.drops.len(), 8);
    assert_eq!(view.drops[0].paths, ["C:\\in\\2.txt"]);
    assert_eq!(view.hover, None);
    let resent = inbox.poll(None);
    assert_eq!(resent.finished, view.finished);
    assert!(resent.finished_gap);
    let again = inbox.poll(Some(resent.finished_through));
    assert!(again.finished.is_empty() && again.drops.is_empty());
    assert!(!again.finished_gap);
    assert_eq!(again.catalog_generation, 1);
}

#[test]
fn a_lost_poll_can_read_the_same_finished_commands_until_acknowledged() {
    let inbox = Inbox::default();
    let finish = |id| {
        inbox.finished(&Finished {
            id: CommandId(id),
            command: "vault_status",
            ok: true,
            result: Value::Null,
            error: None,
        })
    };
    finish(50);
    finish(12);
    let lost = inbox.poll(Some(0));
    assert_eq!(lost.finished_through, 2);
    assert!(!lost.finished_gap);
    assert_eq!(
        lost.finished
            .iter()
            .map(|item| (item.sequence, item.finished.id))
            .collect::<Vec<_>>(),
        [(1, CommandId(50)), (2, CommandId(12))]
    );
    finish(0); // Multiple background results can share the same command ID.
    let retry = inbox.poll(Some(0));
    assert_eq!(retry.finished[..2], lost.finished);
    assert_eq!(retry.finished[2].finished.id, CommandId(0));
    assert_eq!(retry.finished_through, 3);
    let ack = inbox.poll(Some(2));
    assert_eq!(ack.finished, retry.finished[2..]);
    assert!(!ack.finished_gap);
    assert_eq!(inbox.poll(None).finished, ack.finished);
    assert!(inbox.poll(Some(3)).finished.is_empty());
    assert!(inbox.poll(None).finished.is_empty());
}

#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Vec<LiveStatus>>>);

impl Emit for Recorder {
    fn state(&self, status: &LiveStatus) {
        self.0.lock().unwrap().push(status.clone());
    }
    fn finished(&self, _finished: &Finished) {}
    fn invalidated(&self) {}
}

#[test]
fn a_configuration_problem_is_reported_and_nothing_runs() {
    let core = LiveCore::new(None, None);
    let recorder = Recorder::default();
    let status = core.start(recorder.clone());
    assert!(!status.running);
    assert!(status.problem.is_some());
    assert_eq!(recorder.0.lock().unwrap().len(), 1);
    assert_eq!(
        core.submit(serde_json::from_str(r#"{"command":"vault_status"}"#).unwrap()),
        Ok(Submit::Closed)
    );
    assert!(
        core.submit(serde_json::from_str(r#"{"command":"list_channels","limit":0}"#).unwrap())
            .is_err()
    );
    assert!(core.stop(Duration::from_millis(10)));
}

/// On Linux the credentials may wait for the user to unlock the keyring:
/// quitting meanwhile must not wait for them, nor start the session later.
#[test]
fn stopping_does_not_wait_for_a_locked_keyring() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(default_tdjson(root.path()), b"synthetic").unwrap();
    std::fs::write(root.path().join(PROTECTED_FILE), b"synthetic").unwrap();
    let core = LiveCore::new(Some(root.path().into()), Some(root.path().into()));
    let recorder = Recorder::default();
    let (asked, asks) = std::sync::mpsc::channel();
    let (unlock, unlocked) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let start = scope.spawn(|| {
            core.start_with(recorder.clone(), move |_| {
                asked.send(()).unwrap();
                let _ = unlocked.recv();
                Ok(Credentials::new("1", "0123456789abcdef0123456789abcdef").unwrap())
            })
        });
        asks.recv_timeout(Duration::from_secs(10)).unwrap();
        let (ended, ends) = std::sync::mpsc::channel();
        let stopping = &core;
        scope.spawn(move || ended.send(stopping.stop(Duration::from_secs(10))));
        let stopped = ends.recv_timeout(Duration::from_secs(10));
        // Unlocked before any assertion, so a failure cannot hang the test.
        drop(unlock);
        assert!(!start.join().unwrap().running);
        assert_eq!(stopped, Ok(true));
    });
    assert!(core.running.lock().unwrap().is_none());
    assert!(recorder.0.lock().unwrap().is_empty());
}

/// Every error the core can send has a text in the reference dictionary;
/// TypeScript then requires the same keys in every other language.
#[test]
fn every_error_code_has_a_text_in_the_dictionary() {
    let en = include_str!("../../frontend/i18n/locales/en.ts");
    let start = en.find("\n  errors: {").expect("errors section in en.ts");
    let section = &en[start..];
    let section = &section[..section.find("\n  },").expect("end of the errors section")];
    let missing: Vec<&str> = Code::ALL
        .iter()
        .map(|code| code.as_str())
        .filter(|code| !section.contains(&format!("\n    {code}: ")))
        .collect();
    assert!(
        missing.is_empty(),
        "codes without a text in en.ts: {missing:?}"
    );
}
