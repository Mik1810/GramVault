use super::*;
use std::collections::HashMap;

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
    std::fs::write(exe.join("tdjson.dll"), b"").unwrap();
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
    assert_eq!(config.dll, at.exe.join("tdjson.dll"));
    assert_eq!(config.env_file, at.data.join(API_FILE));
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
    assert!(problem.contains("GRAMVAULT_PROFILE_ID"));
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
    std::fs::remove_file(at.exe.join("tdjson.dll")).unwrap();
    assert!(
        resolve(vars(&[]), &at.exe, &at.data)
            .unwrap_err()
            .contains("GRAMVAULT_TDJSON")
    );

    let at = layout();
    std::fs::remove_file(at.data.join(API_FILE)).unwrap();
    assert!(
        resolve(vars(&[]), &at.exe, &at.data)
            .unwrap_err()
            .contains("GRAMVAULT_ENV_FILE")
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

#[test]
fn the_inbox_hands_each_result_over_once_and_stays_bounded() {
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
    let view = inbox.take();
    assert_eq!(view.finished.len(), INBOX);
    assert_eq!(view.finished[0].id, CommandId(6));
    assert_eq!(view.catalog_generation, 1);
    // Only the latest drops are kept, an empty drop only ends the hover.
    assert_eq!(view.drops.len(), 8);
    assert_eq!(view.drops[0].paths, ["C:\\in\\2.txt"]);
    assert_eq!(view.hover, None);
    let again = inbox.take();
    assert!(again.finished.is_empty() && again.drops.is_empty());
    assert_eq!(again.catalog_generation, 1);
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
