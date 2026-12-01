use super::*;
use gramvault_app::{
    cache::{BlobCache, CacheConfig, Conflict, ExportOutcome},
    transfers::{DownloadError, DownloadService, DownloadTransport},
};
use gramvault_catalog::{FileMetadata, queries::RemoteAvailability};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

/// Counts downloads; optionally delays or truncates the bytes it writes.
struct Counting<'a> {
    fake: &'a Fake,
    calls: AtomicUsize,
    delay: Duration,
    truncate: bool,
}

impl<'a> Counting<'a> {
    fn new(fake: &'a Fake) -> Self {
        Self {
            fake,
            calls: AtomicUsize::new(0),
            delay: Duration::ZERO,
            truncate: false,
        }
    }
}

impl DownloadTransport for Counting<'_> {
    async fn download(
        &self,
        locator: RemoteLocator,
        expected_bytes: u64,
        staging: PathBuf,
    ) -> Result<(), RemoteError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        self.fake
            .download(locator, expected_bytes, staging.clone())
            .await?;
        if self.truncate {
            // The connection dropped midway but the transport reported success.
            let bytes = fs::read(&staging).unwrap();
            fs::write(&staging, &bytes[..bytes.len() / 2]).unwrap();
        }
        Ok(())
    }
}

struct Offline;

impl DownloadTransport for Offline {
    async fn download(&self, _: RemoteLocator, _: u64, _: PathBuf) -> Result<(), RemoteError> {
        Err(RemoteError::Unavailable)
    }
}

struct Stored {
    node: NodeId,
    locator: RemoteLocator,
}

async fn stored(rig: &Rig, name: &str, bytes: &[u8]) -> Stored {
    let SendOutcome::Confirmed(locator) = rig
        .fake
        .send_document(Document {
            chat: rig.chat(),
            caption: format!("fixture {name}"),
            source: DocumentSource::Control(bytes.to_vec()),
            name: None,
        })
        .await
    else {
        panic!("fixture document not confirmed");
    };
    let node = NodeId::new_random();
    let blob = BlobId::new_random();
    rig.catalog
        .handle()
        .materialize_file(FileMetadata {
            vault_id: rig.seed.vault_id,
            node_id: node,
            parent_id: rig.seed.root_id,
            name: LogicalName::new(name).unwrap(),
            version_id: VersionId::new_random(),
            blob_id: blob,
            sha256: Hash256::from_bytes(Sha256::digest(bytes).into()),
            size: bytes.len() as u64,
            created_at: time(),
        })
        .await
        .unwrap();
    Connection::open(rig.path("catalog.sqlite3"))
        .unwrap()
        .execute(
            "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,'unknown')",
            rusqlite::params![
                rig.seed.vault_id.as_bytes(),
                blob.as_bytes(),
                rig.seed.chat_id,
                locator.message_id.get()
            ],
        )
        .unwrap();
    Stored { node, locator }
}

fn service(rig: &Rig) -> DownloadService {
    let cache = BlobCache::open(
        rig.catalog.handle(),
        rig.seed.vault_id,
        CacheConfig {
            root: rig.path("cache"),
            budget_bytes: 1 << 20,
        },
    )
    .unwrap();
    DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache)
}

async fn availability(rig: &Rig, node: NodeId) -> RemoteAvailability {
    rig.catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap()
        .copies[0]
        .availability
}

#[tokio::test]
async fn concurrent_requests_for_one_blob_share_a_single_download() {
    let rig = Rig::new().await;
    let file = stored(&rig, "shared.txt", FILE).await;
    let downloads = service(&rig);
    let transport = Counting {
        delay: Duration::from_millis(30),
        ..Counting::new(&rig.fake)
    };
    let (first, second) = tokio::join!(
        downloads.fetch_node(file.node, &transport),
        downloads.fetch_node(file.node, &transport)
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_eq!(first.path(), second.path());
    assert_eq!(fs::read(first.path()).unwrap(), FILE);
    assert_eq!(
        availability(&rig, file.node).await,
        RemoteAvailability::Available
    );
}

/// A folder for copies written for the user (Scarica, Apri), empty at first.
fn user_folder(rig: &Rig) -> PathBuf {
    let out = rig.path("user-downloads");
    fs::create_dir_all(&out).unwrap();
    out
}

#[tokio::test]
async fn interrupted_download_is_never_completed_and_offline_copies_only_cache() {
    let rig = Rig::new().await;
    let file = stored(&rig, "notes.txt", FILE).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let broken = Counting {
        truncate: true,
        ..Counting::new(&rig.fake)
    };
    assert!(matches!(
        downloads.fetch_node(file.node, &broken).await,
        Err(DownloadError::Corrupt)
    ));
    assert!(matches!(
        downloads
            .export_node(file.node, &out, Conflict::Rename, &Offline)
            .await,
        Err(DownloadError::Offline)
    ));
    assert_eq!(
        fs::read_dir(&out).unwrap().count(),
        0,
        "nothing unverified is written"
    );
    assert_eq!(downloads.cache().usage().unwrap().blobs, 0);

    let good = Counting::new(&rig.fake);
    drop(downloads.fetch_node(file.node, &good).await.unwrap());
    // Offline, the verified cache is enough.
    let written = downloads
        .export_node(file.node, &out, Conflict::Rename, &Offline)
        .await
        .unwrap();
    assert_eq!(written, ExportOutcome::Written(out.join("notes.txt")));
    assert_eq!(fs::read(out.join("notes.txt")).unwrap(), FILE);
}

#[tokio::test]
async fn a_corrupted_cache_entry_is_downloaded_again_never_copied() {
    let rig = Rig::new().await;
    let file = stored(&rig, "image.png", FILE).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let transport = Counting::new(&rig.fake);
    let cached = downloads
        .fetch_node(file.node, &transport)
        .await
        .unwrap()
        .path()
        .to_owned();
    fs::write(&cached, b"bit rot on the local disk!!!!!!").unwrap();
    assert!(matches!(
        downloads
            .export_node(file.node, &out, Conflict::Rename, &Offline)
            .await,
        Err(DownloadError::Offline)
    ));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    downloads
        .export_node(file.node, &out, Conflict::Rename, &transport)
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert_eq!(fs::read(out.join("image.png")).unwrap(), FILE);
    assert_eq!(fs::read(&cached).unwrap(), FILE);
}

#[tokio::test]
async fn missing_copies_are_recorded_and_exports_write_verified_bytes() {
    let rig = Rig::new().await;
    let gone = stored(&rig, "gone.txt", FILE).await;
    rig.fake.delete(gone.locator);
    let downloads = service(&rig);
    let transport = Counting::new(&rig.fake);
    assert!(matches!(
        downloads.fetch_node(gone.node, &transport).await,
        Err(DownloadError::NoCopy)
    ));
    assert_eq!(
        availability(&rig, gone.node).await,
        RemoteAvailability::Missing
    );
    // A copy recorded as missing is not requested again.
    assert!(matches!(
        downloads.fetch_node(gone.node, &transport).await,
        Err(DownloadError::NoCopy)
    ));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);

    // Blobs are unique per content, so the second file has its own bytes.
    let kept_bytes = b"a different synthetic document\n";
    let kept = stored(&rig, "kept.txt", kept_bytes).await;
    let out = rig.path("exported");
    fs::create_dir(&out).unwrap();
    let written = downloads
        .export_node(kept.node, &out, Conflict::Rename, &transport)
        .await
        .unwrap();
    assert_eq!(written, ExportOutcome::Written(out.join("kept.txt")));
    let again = downloads
        .export_node(kept.node, &out, Conflict::Rename, &transport)
        .await
        .unwrap();
    assert_eq!(again, ExportOutcome::Written(out.join("kept (1).txt")));
    assert_eq!(fs::read(out.join("kept (1).txt")).unwrap(), kept_bytes);
    assert_eq!(
        transport.calls.load(Ordering::SeqCst),
        2,
        "second export is a cache hit"
    );
}
