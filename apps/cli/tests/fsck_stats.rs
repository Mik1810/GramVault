//! `fsck` and `stats` read a vault's catalog without Telegram (FEAT-02).
use gramvault_catalog::{Catalog, CatalogOptions, FileMetadata, VaultSeed};
use gramvault_domain::{
    BlobId, Hash256, LogicalName, NodeId, VaultId, VaultPolicy, VersionId, WriterId,
};
use gramvault_platform::{lock::WriterLock, paths::AppPaths};
use gramvault_protocol::scalars::Timestamp;
use std::process::Command;

#[tokio::test]
async fn fsck_reports_a_file_without_copy_and_stats_counts_it() {
    let dir = tempfile::tempdir().unwrap();
    let vault = VaultId::new_random();
    let paths = AppPaths::for_vault(dir.path(), 7, vault.as_uuid()).unwrap();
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
    handle
        .materialize_file(FileMetadata {
            vault_id: vault,
            node_id: NodeId::new_random(),
            parent_id: root,
            name: LogicalName::new("Relazione.pdf").unwrap(),
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
            sha256: Hash256::from_bytes([2; 32]),
            size: 1234,
            created_at: Timestamp::parse("2026-12-11T00:00:00Z").unwrap(),
        })
        .await
        .unwrap();
    // The catalog stays open as the app would keep it: the reader needs no lock.
    let run = |command: &str| {
        Command::new(env!("CARGO_BIN_EXE_gramvault-cli"))
            .arg("--data-dir")
            .arg(dir.path())
            .args([command, "--account-id", "7", "--vault-id"])
            .arg(vault.as_uuid().to_string())
            .output()
            .unwrap()
    };

    let fsck = run("fsck");
    assert!(!fsck.status.success(), "a file without copy is an error");
    let report: serde_json::Value = serde_json::from_slice(&fsck.stdout).unwrap();
    assert_eq!(report["files"], 1);
    assert_eq!(report["findings"][0]["code"], "file_without_copy");
    assert_eq!(report["findings"][0]["examples"][0], "Relazione.pdf");

    let stats = run("stats");
    assert!(stats.status.success());
    let space: serde_json::Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(space["files"]["count"], 1);
    assert_eq!(space["files"]["bytes"], 1234);
    assert_eq!(space["largest"][0]["name"], "Relazione.pdf");
    catalog.close().unwrap();
}
