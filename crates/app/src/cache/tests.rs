use super::*;
use gramvault_catalog::{Catalog, CatalogOptions, FileMetadata, VaultSeed};
use gramvault_domain::{NodeId, VaultPolicy, VersionId, WriterId};
use gramvault_platform::lock::WriterLock;
use sha2::{Digest, Sha256};

struct Bed {
    dir: tempfile::TempDir,
    catalog: Catalog,
    seed: VaultSeed,
    cache: BlobCache,
}

impl Bed {
    async fn new(budget: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::open_with_guard(
            CatalogOptions::new(
                dir.path().join("catalog.sqlite3"),
                dir.path().join("backups"),
            ),
            WriterLock::acquire(dir.path()).unwrap(),
        )
        .unwrap();
        let seed = VaultSeed {
            vault_id: VaultId::new_random(),
            account_id: 1,
            chat_id: -100123,
            root_id: NodeId::new_random(),
            writer_id: WriterId::new_random(),
            genesis_hash: Hash256::from_bytes([1; 32]),
            policy: VaultPolicy::default(),
        };
        catalog
            .handle()
            .create_local_vault(seed.clone())
            .await
            .unwrap();
        let cache = BlobCache::open(
            catalog.handle(),
            seed.vault_id,
            CacheConfig {
                root: dir.path().join("cache"),
                open_copies: dir.path().join("open-copies"),
                budget_bytes: budget,
            },
        )
        .unwrap();
        Self {
            dir,
            catalog,
            seed,
            cache,
        }
    }

    async fn content(&self, name: &str, bytes: &[u8]) -> ContentRef {
        let blob_id = BlobId::new_random();
        self.catalog
            .handle()
            .materialize_file(FileMetadata {
                vault_id: self.seed.vault_id,
                node_id: NodeId::new_random(),
                parent_id: self.seed.root_id,
                name: LogicalName::new(name).unwrap(),
                version_id: VersionId::new_random(),
                blob_id,
                sha256: Hash256::from_bytes(Sha256::digest(bytes).into()),
                size: bytes.len() as u64,
                created_at: Timestamp::parse("2026-11-26T10:00:00Z").unwrap(),
            })
            .await
            .unwrap();
        self.catalog
            .handle()
            .blob_content(self.seed.vault_id, blob_id)
            .await
            .unwrap()
    }

    fn partial(&self, content: &ContentRef, bytes: &[u8]) -> PathBuf {
        let path = self.cache.partial_path(content.blob_id);
        fs::write(&path, bytes).unwrap();
        path
    }

    async fn published(&self, name: &str, bytes: &[u8]) -> (ContentRef, Lease) {
        let content = self.content(name, bytes).await;
        let lease = self
            .cache
            .publish(&content, self.partial(&content, bytes))
            .await
            .unwrap();
        (content, lease)
    }

    async fn entry(&self, blob: BlobId) -> Option<CacheEntry> {
        self.catalog
            .handle()
            .cache_get(self.seed.vault_id, blob)
            .await
            .unwrap()
    }

    fn files(&self, sub: &str) -> usize {
        fs::read_dir(self.dir.path().join("cache").join(sub))
            .unwrap()
            .count()
    }
}

#[tokio::test]
async fn corrupted_cache_is_quarantined_and_never_returned() {
    let bed = Bed::new(1 << 20).await;
    let (content, lease) = bed.published("a.txt", b"verified bytes").await;
    assert_eq!(fs::read(lease.path()).unwrap(), b"verified bytes");
    assert!(lease.path().ends_with(content.blob_id.to_string()));
    drop(lease);
    assert!(bed.cache.lookup(&content).await.unwrap().is_some());
    fs::write(bed.cache.blob_path(content.blob_id), b"tampered bytes").unwrap();
    assert!(bed.cache.lookup(&content).await.unwrap().is_none());
    assert_eq!(bed.files("quarantine"), 1);
    assert_eq!(
        bed.entry(content.blob_id).await.unwrap().state,
        CacheState::Missing
    );
    assert!(bed.cache.lookup(&content).await.unwrap().is_none());
}

#[tokio::test]
async fn interrupted_or_wrong_downloads_never_become_complete() {
    let bed = Bed::new(1 << 20).await;
    let content = bed.content("b.bin", b"0123456789").await;
    for bytes in [&b"01234"[..], b"0123456789abc", b"9876543210"] {
        let result = bed
            .cache
            .publish(&content, bed.partial(&content, bytes))
            .await;
        assert!(matches!(result, Err(CacheError::Corrupt)));
    }
    assert!(bed.entry(content.blob_id).await.is_none());
    assert_eq!(bed.files("quarantine"), 3);
    assert_eq!(bed.files("blobs"), 0);
    assert_eq!(bed.files("partial"), 0);
}

#[tokio::test]
async fn lru_eviction_respects_budget_leases_and_pins() {
    let bed = Bed::new(25).await;
    let (old, old_lease) = bed.published("old", &[1; 10]).await;
    let (middle, middle_lease) = bed.published("middle", &[2; 10]).await;
    drop(middle_lease);
    // Third blob exceeds the budget: the leased oldest stays, middle goes.
    let (new, new_lease) = bed.published("new", &[3; 10]).await;
    assert!(bed.entry(old.blob_id).await.is_some());
    assert!(bed.entry(middle.blob_id).await.is_none());
    assert!(!bed.cache.blob_path(middle.blob_id).exists());
    drop(old_lease);
    drop(new_lease);
    let mut pinned = bed.entry(new.blob_id).await.unwrap();
    pinned.pinned = true;
    bed.catalog
        .handle()
        .cache_put(bed.seed.vault_id, pinned)
        .await
        .unwrap();
    let (_, extra) = bed.published("extra", &[4; 10]).await;
    drop(extra);
    assert!(
        bed.entry(old.blob_id).await.is_none(),
        "oldest unpinned goes"
    );
    assert!(bed.entry(new.blob_id).await.is_some(), "pinned stays");
    assert!(bed.cache.usage().unwrap().blobs <= 25);
}

#[tokio::test]
async fn reconcile_repairs_disk_and_catalog_after_a_crash() {
    let bed = Bed::new(1 << 20).await;
    let (kept, lease) = bed.published("kept", b"kept").await;
    drop(lease);
    let (lost, lease) = bed.published("lost", b"lost").await;
    drop(lease);
    fs::remove_file(bed.cache.blob_path(lost.blob_id)).unwrap();
    let stray = bed.content("stray", b"stray").await;
    fs::write(bed.cache.blob_path(stray.blob_id), b"stray").unwrap();
    fs::write(bed.cache.partial_path(stray.blob_id), b"half").unwrap();
    let report = bed.cache.reconcile().await.unwrap();
    assert_eq!(report.removed_entries, 1);
    assert_eq!(report.removed_files, 2);
    assert!(bed.entry(lost.blob_id).await.is_none());
    assert!(bed.cache.lookup(&kept).await.unwrap().is_some());
    assert_eq!(bed.files("partial"), 0);
    assert_eq!(bed.files("blobs"), 1);
}

#[tokio::test]
async fn export_policies_never_lose_an_existing_destination() {
    let bed = Bed::new(1 << 20).await;
    let (_, lease) = bed.published("x", b"new content").await;
    let out = bed.dir.path().join("out");
    fs::create_dir(&out).unwrap();
    let name = LogicalName::new("report.txt").unwrap();
    let target = out.join("report.txt");
    fs::write(&target, b"existing").unwrap();
    let skipped = bed
        .cache
        .export(&lease, &out, &name, Conflict::Skip)
        .await
        .unwrap();
    assert_eq!(skipped, ExportOutcome::Skipped(target.clone()));
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    let renamed = bed
        .cache
        .export(&lease, &out, &name, Conflict::Rename)
        .await
        .unwrap();
    assert_eq!(renamed, ExportOutcome::Written(out.join("report (1).txt")));
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    let replaced = bed
        .cache
        .export(&lease, &out, &name, Conflict::Replace)
        .await
        .unwrap();
    assert_eq!(replaced, ExportOutcome::Written(target.clone()));
    assert_eq!(fs::read(&target).unwrap(), b"new content");
    // A destination that cannot be replaced (here: a directory) survives.
    let blocked = out.join("blocked.txt");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("inside"), b"keep").unwrap();
    let result = bed
        .cache
        .export(
            &lease,
            &out,
            &LogicalName::new("blocked.txt").unwrap(),
            Conflict::Replace,
        )
        .await;
    assert!(matches!(result, Err(CacheError::Io)));
    assert_eq!(fs::read(blocked.join("inside")).unwrap(), b"keep");
    let leftovers = fs::read_dir(&out)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".gramvault-")
        })
        .count();
    assert_eq!(leftovers, 0, "temporary files are removed");
    for bad in ["CON.txt", "name.", "a:b"] {
        let result = bed
            .cache
            .export(
                &lease,
                &out,
                &LogicalName::new(bad).unwrap(),
                Conflict::Skip,
            )
            .await;
        assert!(matches!(result, Err(CacheError::InvalidName)), "{bad}");
    }
}

#[tokio::test]
async fn open_copies_are_separate_from_blobs_and_cleaned_by_age() {
    let bed = Bed::new(1 << 20).await;
    let (content, lease) = bed.published("y", b"shared bytes").await;
    let name = LogicalName::new("photo.jpg").unwrap();
    let copy = bed.cache.open_copy(&lease, &name).await.unwrap();
    assert!(copy.ends_with("photo.jpg"));
    assert_ne!(copy, bed.cache.blob_path(content.blob_id));
    fs::write(&copy, b"edited by an application").unwrap();
    assert_eq!(fs::read(lease.path()).unwrap(), b"shared bytes");
    let second = bed.cache.open_copy(&lease, &name).await.unwrap();
    assert_ne!(
        copy.parent(),
        second.parent(),
        "each copy has its own folder"
    );
    assert_eq!(bed.cache.usage().unwrap().open_copies, 24 + 12);
    let past = SystemTime::now() - std::time::Duration::from_secs(3600);
    assert_eq!(bed.cache.cleanup_open_copies(past).unwrap(), 0);
    let future = SystemTime::now() + std::time::Duration::from_secs(3600);
    assert_eq!(bed.cache.cleanup_open_copies(future).unwrap(), 2);
    assert!(!copy.exists());
    assert!(lease.path().exists());
}
