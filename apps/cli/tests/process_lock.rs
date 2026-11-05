use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct ProcessGuard(Child);
impl Drop for ProcessGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn a_second_process_cannot_write_and_a_killed_owner_releases_the_lock() {
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let vault = "11111111-1111-4111-8111-111111111111";
    let base = [
        "--data-dir",
        data.path().to_str().unwrap(),
        "lock-probe",
        "--account-id",
        "123",
        "--vault-id",
        vault,
    ];
    let executable = env!("CARGO_BIN_EXE_gramvault-cli");
    let child = Command::new(executable)
        .args(base)
        .args(["--hold-ms", "60000"])
        .current_dir(cwd.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut owner = ProcessGuard(child);
    let stdout = owner.0.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = sender.send(result);
    });
    let ready = receiver
        .recv_timeout(Duration::from_secs(15))
        .expect("lock owner did not become ready")
        .unwrap();
    assert!(ready.contains("\"writer_lock_held\":true"));
    let second = Command::new(executable)
        .args(base)
        .current_dir(cwd.path())
        .output()
        .unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("another process"));
    owner.0.kill().unwrap();
    owner.0.wait().unwrap();
    let after_crash = Command::new(executable)
        .args(base)
        .current_dir(cwd.path())
        .output()
        .unwrap();
    assert!(after_crash.status.success());
}

#[test]
fn absolute_config_works_from_an_unrelated_current_directory() {
    let root = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let config = root.path().join("settings.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({"data_directory":root.path().join("data")}))
            .unwrap(),
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_gramvault-cli"))
        .arg("--config")
        .arg(&config)
        .arg("doctor")
        .current_dir(cwd.path())
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("\"absolute_data_directory\":true"));
    assert!(!String::from_utf8_lossy(&result.stdout).contains(root.path().to_str().unwrap()));
}
