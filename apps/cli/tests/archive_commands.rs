//! `archives`, `list` and `verify-export` (#128): their JSON and exit codes
//! are what scripts rely on.
use gramvault_catalog::{Catalog, CatalogOptions, FileMetadata, VaultSeed};
use gramvault_domain::{
    BlobId, Hash256, LogicalName, NodeId, VaultId, VaultPolicy, VersionId, WriterId,
};
use gramvault_platform::{lock::WriterLock, paths::AppPaths};
use gramvault_protocol::scalars::Timestamp;
use serde_json::{Value, json};
use std::{ffi::OsStr, fs, path::Path, process::Command};

fn run<S: AsRef<OsStr>>(data: &Path, args: &[S]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_gramvault-cli"))
        .arg("--data-dir")
        .arg(data)
        .args(args)
        .output()
        .unwrap();
    let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "not one JSON object ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    (output.status.code().unwrap(), value)
}

/// An archive with `/Foto/2026/mare.jpg` and `/note.txt`, left open as the
/// app would keep it.
async fn archive(data: &Path) -> (Catalog, VaultId) {
    let vault = VaultId::new_random();
    let paths = AppPaths::for_vault(data, 7, vault.as_uuid()).unwrap();
    paths.create_directories().unwrap();
    let catalog = Catalog::open_with_guard(
        CatalogOptions::new(paths.catalog.join("catalog.sqlite3"), paths.backups.clone()),
        WriterLock::acquire(&paths.vault_root).unwrap(),
    )
    .unwrap();
    let root = NodeId::new_random();
    let handle = catalog.handle();
    handle
        .create_local_vault(VaultSeed {
            vault_id: vault,
            account_id: 7,
            chat_id: -100_777,
            root_id: root,
            writer_id: WriterId::new_random(),
            genesis_hash: Hash256::from_bytes([1; 32]),
            policy: VaultPolicy::default(),
            recipient_sha256: None,
        })
        .await
        .unwrap();
    fs::write(
        data.join("accounts/7/mirror-names.json"),
        r#"{"-100777":"Documenti"}"#,
    )
    .unwrap();
    let photos = NodeId::new_random();
    let year = NodeId::new_random();
    for (id, parent, name) in [(photos, root, "Foto"), (year, photos, "2026")] {
        handle
            .materialize_directory(vault, id, parent, LogicalName::new(name).unwrap())
            .await
            .unwrap();
    }
    for (parent, name, size) in [(year, "mare.jpg", 2481), (root, "note.txt", 12)] {
        handle
            .materialize_file(FileMetadata {
                vault_id: vault,
                node_id: NodeId::new_random(),
                parent_id: parent,
                name: LogicalName::new(name).unwrap(),
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
                sha256: Hash256::from_bytes([size as u8; 32]),
                size,
                created_at: Timestamp::parse("2026-12-20T18:04:11Z").unwrap(),
            })
            .await
            .unwrap();
    }
    (catalog, vault)
}

#[tokio::test]
async fn archives_and_files_are_listed_while_the_catalog_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let (catalog, vault) = archive(dir.path()).await;
    let id = vault.as_uuid().to_string();

    let (code, value) = run(dir.path(), &["archives"]);
    assert_eq!(code, 0);
    assert_eq!(
        value,
        json!({"schema":1,"ok":true,"archives":[{"id":id,"name":"Documenti",
            "encrypted":false,"read_only":false,"last_change":0}]})
    );

    let paths = |value: &Value| {
        value["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let (code, value) = run(dir.path(), &["list", "--archive", "documenti"]);
    assert_eq!(code, 0);
    assert_eq!(paths(&value), ["/Foto", "/note.txt"]);
    assert_eq!(
        value["entries"][1],
        json!({"path":"/note.txt","type":"file","size":12,
            "sha256":"0c".repeat(32),"uploaded_at":"2026-12-20T18:04:11Z"})
    );

    // Names are found whatever their case, and printed as they are.
    let (code, value) = run(
        dir.path(),
        &["list", "--archive", &id, "--path", "foto", "--recursive"],
    );
    assert_eq!(code, 0);
    assert_eq!(value["path"], "/Foto");
    assert_eq!(paths(&value), ["/Foto/2026", "/Foto/2026/mare.jpg"]);

    let (code, value) = run(
        dir.path(),
        &["list", "--archive", &id, "--path", "/Foto/2026/mare.jpg"],
    );
    assert_eq!(
        (code, paths(&value)),
        (0, vec!["/Foto/2026/mare.jpg".into()])
    );
    catalog.close().unwrap();
}

#[tokio::test]
async fn what_is_not_there_has_its_own_code_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let (catalog, _) = archive(dir.path()).await;
    let error = |args: &[&str]| {
        let (code, value) = run(dir.path(), args);
        assert_eq!(value["ok"], false);
        assert_eq!(value["schema"], 1);
        (code, value["error"]["code"].as_str().unwrap().to_owned())
    };
    assert_eq!(
        error(&["list", "--archive", "Altro"]),
        (3, "archive_not_found".into())
    );
    for path in ["/Foto/2027", "/note.txt/x"] {
        assert_eq!(
            error(&["list", "--archive", "Documenti", "--path", path]),
            (3, "path_not_found".into())
        );
    }
    assert_eq!(error(&["list"]), (2, "usage".into()));
    assert_eq!(error(&["archives", "--wrong"]), (2, "usage".into()));
    catalog.close().unwrap();

    // Before the first sign-in there is nothing, which is not an error.
    let empty = tempfile::tempdir().unwrap();
    let (code, value) = run(empty.path(), &["archives"]);
    assert_eq!((code, value["archives"].clone()), (0, json!([])));
}

#[tokio::test]
async fn an_unreadable_catalog_is_named_and_not_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let vault = VaultId::new_random();
    let paths = AppPaths::for_vault(dir.path(), 7, vault.as_uuid()).unwrap();
    paths.create_directories().unwrap();
    fs::write(paths.catalog.join("catalog.sqlite3"), b"not a database").unwrap();
    let id = vault.as_uuid().to_string();

    let (code, value) = run(dir.path(), &["archives"]);
    assert_eq!((code, value["unreadable"].clone()), (0, json!([id])));
    let (code, value) = run(dir.path(), &["list", "--archive", &id]);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (4, json!("data_unreadable"))
    );
}

#[test]
fn an_export_is_checked_against_its_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let export = dir.path().join("export");
    fs::create_dir_all(export.join("Foto")).unwrap();
    fs::write(export.join("Foto/mare.jpg"), b"sea").unwrap();
    let check = |folder: &Path| {
        run(
            dir.path(),
            &[OsStr::new("verify-export"), folder.as_os_str()],
        )
    };

    let (code, value) = check(&export);
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (4, json!("manifest_unreadable"))
    );
    let (code, value) = check(&dir.path().join("nowhere"));
    assert_eq!(
        (code, value["error"]["code"].clone()),
        (3, json!("path_not_found"))
    );

    let entry = |kind: &str, path: &str, size: Option<u64>, hash: Option<Hash256>| {
        json!({"kind":kind,"node_id":NodeId::new_random(),"version_id":null,"blob_id":null,
            "path":path,"original_name":null,"size":size,"sha256":hash,"outcome":"ok"})
    };
    let sea: Hash256 = gramvault_protocol::sha256(b"sea").into();
    let manifest = json!({"format":"gramvault-export","version":1,
        "vault_id":VaultId::new_random(),"root_node_id":NodeId::new_random(),
        "head_seq":1,"head_hash":Hash256::from_bytes([1;32]),
        "entries":[entry("dir","Foto",None,None),entry("file","Foto/mare.jpg",Some(3),Some(sea))],
        "summary":{"ok":2,"failed":0,"cancelled":0,"renamed":0},"complete":true});
    fs::write(export.join("gramvault-export.json"), manifest.to_string()).unwrap();

    let (code, value) = check(&export);
    assert_eq!(code, 0);
    assert_eq!(
        value,
        json!({"schema":1,"ok":true,"files":1,"verified":2,"mismatched":[],"incomplete":[]})
    );

    fs::write(export.join("Foto/mare.jpg"), b"see").unwrap();
    let (code, value) = check(&export);
    assert_eq!(code, 1);
    assert_eq!(value["ok"], false);
    assert_eq!(value["mismatched"], json!(["Foto/mare.jpg"]));
}

/// `download` and `export` refuse on this PC, before Telegram is contacted.
#[tokio::test]
async fn fetching_is_refused_before_any_session_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let (catalog, _) = archive(dir.path()).await;
    let out = dir.path().join("out");
    fs::create_dir(&out).unwrap();
    let out = out.to_str().unwrap().to_owned();
    let library = dir.path().join("fake-tdjson");
    fs::write(&library, b"not a library").unwrap();
    let library = library.to_str().unwrap().to_owned();
    let refused = |command: &str, path: &str, to: &str| {
        let (code, value) = run(
            dir.path(),
            &[
                command,
                "--archive",
                "Documenti",
                "--path",
                path,
                "--to",
                to,
                "--tdjson",
                &library,
            ],
        );
        (code, value["error"]["code"].as_str().unwrap().to_owned())
    };

    assert_eq!(refused("download", "/Foto", &out), (3, "not_a_file".into()));
    assert_eq!(
        refused("export", "/note.txt", &out),
        (3, "not_a_folder".into())
    );
    assert_eq!(
        refused("download", "/assente", &out),
        (3, "path_not_found".into())
    );
    assert_eq!(
        refused("export", "/", "nowhere-at-all"),
        (3, "path_not_found".into())
    );

    let upload = |to: &str, source: &str| {
        let (code, value) = run(
            dir.path(),
            &[
                "upload",
                "--archive",
                "Documenti",
                "--to",
                to,
                "--tdjson",
                &library,
                source,
            ],
        );
        (code, value["error"]["code"].as_str().unwrap().to_owned())
    };
    assert_eq!(upload("/note.txt", &library), (3, "not_a_folder".into()));
    assert_eq!(upload("/assente", &library), (3, "path_not_found".into()));
    assert_eq!(upload("/Foto", "not-here"), (3, "path_not_found".into()));
    assert_eq!(upload("/Foto", &library), (5, "sign_in_needed".into()));

    // Never signed in: no session is created by looking.
    assert_eq!(
        refused("download", "/note.txt", &out),
        (5, "sign_in_needed".into())
    );
    assert!(!dir.path().join("sessions").exists());

    // The app holds the session.
    let session = dir
        .path()
        .join("sessions")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&session).unwrap();
    fs::write(
        dir.path().join("telegram-api.env"),
        format!("TELEGRAM_API_ID=1\nTELEGRAM_API_HASH={}\n", "0".repeat(32)),
    )
    .unwrap();
    let app = WriterLock::acquire(&session).unwrap();
    assert_eq!(refused("export", "/", &out), (6, "app_open".into()));
    drop(app);
    catalog.close().unwrap();
}
