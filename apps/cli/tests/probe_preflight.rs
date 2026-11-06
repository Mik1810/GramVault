use std::process::Command;

#[test]
fn wrong_target_confirmation_is_rejected_before_credentials_or_network() {
    let root = tempfile::tempdir().unwrap();
    let probe = root.path().join("probe");
    let missing = root.path().join("missing");
    let output = Command::new(env!("CARGO_BIN_EXE_gramvault-cli"))
        .arg("--data-dir")
        .arg(root.path())
        .args([
            "upload-probe",
            "--chat-id",
            "-100123",
            "--confirm-chat-id",
            "-100999",
        ])
        .arg("--dll")
        .arg(&missing)
        .arg("--env-file")
        .arg(&missing)
        .args(["--profile-id", "11111111-1111-4111-8111-111111111111"])
        .arg("--probe-dir")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Target confirmation does not match"));
    assert!(!probe.exists());
}

#[test]
fn invalid_channel_is_rejected_without_opening_a_profile_or_probe_store() {
    let root = tempfile::tempdir().unwrap();
    let probe = root.path().join("probe");
    let missing = root.path().join("missing");
    let output = Command::new(env!("CARGO_BIN_EXE_gramvault-cli"))
        .arg("--data-dir")
        .arg(root.path())
        .args(["inspect-channel", "--chat-id", "42"])
        .arg("--dll")
        .arg(&missing)
        .arg("--env-file")
        .arg(&missing)
        .args(["--profile-id", "11111111-1111-4111-8111-111111111111"])
        .arg("--probe-dir")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!probe.exists());
    assert!(!root.path().join("sessions").exists());
}
