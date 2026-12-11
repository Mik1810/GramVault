use super::*;
use gramvault_app::{
    cache::{BlobCache, CacheConfig, Conflict, ExportOutcome},
    transfers::{DownloadError, DownloadService, DownloadTransport},
};
use gramvault_catalog::{FileMetadata, downloads::DownloadChange, queries::RemoteAvailability};
use gramvault_protocol::crypto::ArchiveKey;
use std::{
    io::Write,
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

pub(super) fn service(rig: &Rig) -> DownloadService {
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

/// A file in parts (#87) on the channel and in the catalog: each part its
/// own document, the blob listing them in order.
async fn stored_in_parts(rig: &Rig, name: &str, bytes: &[u8], part: usize) -> NodeId {
    let order: Vec<usize> = (0..bytes.len().div_ceil(part)).collect();
    stored_in_parts_sent(rig, name, bytes, part, &order).await
}

/// Like `stored_in_parts`, with the parts published in `order` (indices of
/// the chunks), so their messages need not follow the part numbers.
async fn stored_in_parts_sent(
    rig: &Rig,
    name: &str,
    bytes: &[u8],
    part: usize,
    order: &[usize],
) -> NodeId {
    store_parts(rig, name, bytes, part, order, None).await
}

async fn store_parts(
    rig: &Rig,
    name: &str,
    bytes: &[u8],
    part: usize,
    order: &[usize],
    key: Option<&ArchiveKey>,
) -> NodeId {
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
    let db = Connection::open(rig.path("catalog.sqlite3")).unwrap();
    let chunks: Vec<&[u8]> = bytes.chunks(part).collect();
    for &index in order {
        let chunk = chunks[index];
        let payload = key.map_or_else(|| chunk.to_vec(), |key| key.seal(chunk));
        let stored_size = key.map(|_| payload.len() as i64);
        let stored_hash = key.map(|_| Sha256::digest(&payload).to_vec());
        let SendOutcome::Confirmed(locator) = rig
            .fake
            .send_document(Document {
                chat: rig.chat(),
                caption: format!("fixture {name} part {}", index + 1),
                source: DocumentSource::Control(payload),
                name: None,
            })
            .await
        else {
            panic!("fixture part not confirmed");
        };
        db.execute(
            "INSERT INTO blob_parts(vault_id,blob_id,part_index,size,sha256,chat_id,message_id,availability,stored_size,stored_sha256) VALUES(?1,?2,?3,?4,?5,?6,?7,'unknown',?8,?9)",
            rusqlite::params![
                rig.seed.vault_id.as_bytes(),
                blob.as_bytes(),
                index as i64 + 1,
                chunk.len() as i64,
                &Sha256::digest(chunk)[..],
                rig.seed.chat_id,
                locator.message_id.get(),
                stored_size,
                stored_hash,
            ],
        )
        .unwrap();
    }
    node
}

/// 100 KiB of varied bytes.
fn large() -> Vec<u8> {
    (0..100 * 1024_u32).map(|i| (i % 251) as u8).collect()
}

/// Answers `InProgress` once for each part, as TDLib does while a part is
/// still downloading, then delivers it.
struct Slow<'a> {
    fake: &'a Fake,
    asked: std::sync::Mutex<std::collections::HashSet<i64>>,
    calls: AtomicUsize,
}

impl DownloadTransport for Slow<'_> {
    async fn download(
        &self,
        locator: RemoteLocator,
        expected_bytes: u64,
        staging: PathBuf,
    ) -> Result<(), RemoteError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.asked.lock().unwrap().insert(locator.message_id.get()) {
            return Err(RemoteError::InProgress);
        }
        self.fake.download(locator, expected_bytes, staging).await
    }
}

/// Parts are fetched one at a time and each is checked before it joins the
/// file; the whole file is verified before it reaches the cache, and every
/// part is then known to be available.
#[tokio::test]
async fn a_file_in_parts_is_rebuilt_and_verified_part_by_part() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let transport = Counting::new(&rig.fake);
    let lease = downloads.fetch_node(node, &transport).await.unwrap();
    assert_eq!(fs::read(lease.path()).unwrap(), bytes);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 3);
    let content = rig
        .catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap();
    assert!(content.copies.is_empty());
    assert!(
        content
            .parts
            .iter()
            .all(|part| part.availability == RemoteAvailability::Available)
    );
    drop(lease);
    downloads.fetch_node(node, &transport).await.unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 3, "a cache hit");
}

/// While TDLib downloads a part the call returns `InProgress`; the next one
/// resumes at that part and never fetches an appended part again.
#[tokio::test]
async fn a_file_in_parts_resumes_at_the_part_still_downloading() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let transport = Slow {
        fake: &rig.fake,
        asked: std::sync::Mutex::default(),
        calls: AtomicUsize::new(0),
    };
    for _ in 0..3 {
        assert!(matches!(
            downloads.fetch_node(node, &transport).await,
            Err(DownloadError::InProgress)
        ));
    }
    let lease = downloads.fetch_node(node, &transport).await.unwrap();
    assert_eq!(fs::read(lease.path()).unwrap(), bytes);
    // One InProgress and one delivery per part.
    assert_eq!(transport.calls.load(Ordering::SeqCst), 6);
}

const QUEUED_PART_SIZE: usize = 40 << 10;

#[tokio::test]
async fn queued_download_keeps_parts_from_a_legacy_cache_assembly() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, QUEUED_PART_SIZE).await;
    let destination = user_folder(&rig);
    let catalog = rig.catalog.handle();
    let vault = rig.seed.vault_id;
    catalog
        .change_download(
            vault,
            DownloadChange::Enqueue {
                nodes: vec![node],
                destination: destination.clone(),
                at: time(),
            },
        )
        .await
        .unwrap();
    let job = catalog.downloads(vault, true, 1).await.unwrap()[0].id;
    for change in [
        DownloadChange::Start(job),
        DownloadChange::Target(job, LogicalName::new("large.bin").unwrap()),
        DownloadChange::PartsDone(job, 1),
    ] {
        catalog.change_download(vault, change).await.unwrap();
    }
    let downloads = service(&rig);
    let assembly = downloads.cache().queued_assembly_path(job);
    fs::write(&assembly, &bytes[..QUEUED_PART_SIZE]).unwrap();
    let resumed = catalog.downloads(vault, true, 1).await.unwrap().remove(0);
    let transport = Counting::new(&rig.fake);
    let output = destination.join("large.bin");
    assert_eq!(
        downloads.export_queued(&resumed, &transport).await.unwrap(),
        ExportOutcome::Written(output.clone())
    );
    assert_eq!(fs::read(output).unwrap(), bytes);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert!(!assembly.exists());
}

#[tokio::test]
async fn queued_download_resumes_after_an_interrupted_part_write() {
    resume_queued_download(QUEUED_PART_SIZE / 2, false).await;
}

#[tokio::test]
async fn queued_download_resumes_after_a_part_write_without_a_catalog_commit() {
    resume_queued_download(QUEUED_PART_SIZE, true).await;
}

async fn resume_queued_download(uncommitted_bytes: usize, encrypted: bool) {
    let key = encrypted.then(|| std::sync::Arc::new(ArchiveKey::generate()));
    let rig = Rig::with_recipient(key.as_ref().map(|key| key.recipient_sha256().into())).await;
    let bytes = large();
    let node = store_parts(
        &rig,
        "large.bin",
        &bytes,
        QUEUED_PART_SIZE,
        &[0, 1, 2],
        key.as_deref(),
    )
    .await;
    let next = stored(&rig, "next.txt", FILE).await;
    let destination = user_folder(&rig);
    let vault = rig.seed.vault_id;
    let catalog = rig.catalog.handle();
    let queue = DownloadChange::Enqueue {
        nodes: vec![node, next.node],
        destination: destination.clone(),
        at: time(),
    };
    assert_eq!(catalog.change_download(vault, queue).await.unwrap(), 2);
    assert_eq!(
        catalog
            .change_download(
                vault,
                DownloadChange::Enqueue {
                    nodes: vec![node],
                    destination: destination.clone(),
                    at: time(),
                }
            )
            .await
            .unwrap(),
        0
    );
    let jobs = catalog.downloads(vault, true, 10).await.unwrap();
    assert_eq!(
        jobs.iter().map(|job| job.node).collect::<Vec<_>>(),
        [node, next.node]
    );
    catalog
        .change_download(vault, DownloadChange::Start(jobs[0].id))
        .await
        .unwrap();
    catalog
        .change_download(
            vault,
            DownloadChange::Target(jobs[0].id, LogicalName::new("large.bin").unwrap()),
        )
        .await
        .unwrap();
    let job = catalog.downloads(vault, true, 1).await.unwrap().remove(0);
    let downloads = if let Some(key) = &key {
        service(&rig).with_archive_key(key.clone())
    } else {
        service(&rig)
    };
    let slow = Slow {
        fake: &rig.fake,
        asked: std::sync::Mutex::default(),
        calls: AtomicUsize::new(0),
    };
    for _ in 0..2 {
        assert!(matches!(
            downloads.export_queued(&job, &slow).await,
            Err(DownloadError::InProgress)
        ));
    }
    let assembly = destination.join(format!(".gramvault-{}.part", job.id));
    let target = destination.join("large.bin");
    assert_eq!(fs::read(&assembly).unwrap(), bytes[..QUEUED_PART_SIZE]);
    assert!(!target.exists());
    assert!(!downloads.cache().queued_assembly_path(job.id).exists());
    assert_eq!(downloads.cache().usage().unwrap().total(), 0);
    // Leave unverified bytes on disk with only the first part recorded.
    let mut interrupted = fs::OpenOptions::new().append(true).open(&assembly).unwrap();
    interrupted
        .write_all(&vec![0xff; uncommitted_bytes])
        .unwrap();
    interrupted.sync_all().unwrap();
    drop(interrupted);
    drop(downloads);
    drop(catalog);
    let rig = rig.reopen();
    let downloads = if let Some(key) = &key {
        service(&rig).with_archive_key(key.clone())
    } else {
        service(&rig)
    };
    downloads.cache().reconcile().await.unwrap();
    let catalog = rig.catalog.handle();
    let jobs_after = catalog.downloads(vault, true, 10).await.unwrap();
    let resumed = &jobs_after[0];
    assert_eq!(resumed.id, job.id);
    assert_eq!(resumed.state, "running");
    assert_eq!(resumed.target, job.target);
    assert_eq!(resumed.destination, destination);
    assert_eq!(resumed.parts_done, 1);
    assert_eq!(jobs_after[1].id, jobs[1].id);
    let transport = Counting::new(&rig.fake);
    let disconnected = destination.with_extension("disconnected");
    fs::rename(&destination, &disconnected).unwrap();
    assert!(matches!(
        downloads.export_queued(resumed, &transport).await,
        Err(DownloadError::DestinationUnavailable)
    ));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        catalog.downloads(vault, true, 1).await.unwrap()[0].parts_done,
        1
    );
    fs::rename(&disconnected, &destination).unwrap();

    fs::write(&target, b"another file").unwrap();
    let result = downloads.export_queued(resumed, &transport).await.unwrap();
    assert_eq!(result, ExportOutcome::Skipped(target.clone()));
    assert_eq!(fs::read(&target).unwrap(), b"another file");
    assert_eq!(fs::metadata(&assembly).unwrap().len(), bytes.len() as u64);
    assert_eq!(downloads.cache().usage().unwrap().total(), 0);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);

    // Close with the complete assembly still unpublished, then finish without the network.
    drop(downloads);
    drop(catalog);
    let rig = rig.reopen();
    let downloads = if let Some(key) = key {
        service(&rig).with_archive_key(key)
    } else {
        service(&rig)
    };
    let catalog = rig.catalog.handle();
    assert_eq!(
        catalog.downloads(vault, true, 1).await.unwrap()[0].parts_done,
        3
    );
    catalog
        .change_download(
            vault,
            DownloadChange::Target(job.id, LogicalName::new("large (1).bin").unwrap()),
        )
        .await
        .unwrap();
    let resumed = catalog.downloads(vault, true, 1).await.unwrap().remove(0);
    let output = destination.join("large (1).bin");
    let result = downloads.export_queued(&resumed, &Offline).await.unwrap();
    assert_eq!(result, ExportOutcome::Written(output.clone()));
    let written = fs::read(output).unwrap();
    assert_eq!(Sha256::digest(&written), Sha256::digest(&bytes));
    assert_eq!(written, bytes);
    assert!(!assembly.exists());
    assert_eq!(downloads.cache().usage().unwrap().total(), 0);
    catalog
        .change_download(vault, DownloadChange::Cancel(jobs[1].id, time()))
        .await
        .unwrap();
    assert_eq!(catalog.download_count(vault).await.unwrap(), 1);
}

/// Records the progress frames; with `slow`, answers `InProgress` once per
/// part like `Slow`.
struct Framed<'a> {
    fake: &'a Fake,
    slow: bool,
    asked: std::sync::Mutex<std::collections::HashSet<i64>>,
    frames: std::sync::Mutex<Vec<Option<(u64, u64, u64)>>>,
}

impl DownloadTransport for Framed<'_> {
    async fn download(
        &self,
        locator: RemoteLocator,
        expected_bytes: u64,
        staging: PathBuf,
    ) -> Result<(), RemoteError> {
        if self.slow && self.asked.lock().unwrap().insert(locator.message_id.get()) {
            return Err(RemoteError::InProgress);
        }
        self.fake.download(locator, expected_bytes, staging).await
    }

    async fn download_frame(&self, frame: Option<gramvault_app::transfer_progress::Frame>) {
        self.frames
            .lock()
            .unwrap()
            .push(frame.map(|f| (f.before, f.part, f.whole)));
    }
}

/// The bar of a file in parts covers the whole file (#87): before each part
/// the transport learns the bytes already rebuilt, the part's size and the
/// whole size; the frame stays while TDLib downloads and goes at the end.
#[tokio::test]
async fn a_file_in_parts_reports_its_progress_as_the_whole_file() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let whole = bytes.len() as u64;
    let frame = |before: u64, part: u64| Some((before << 10, part << 10, whole));
    let downloads = service(&rig);
    let transport = Framed {
        fake: &rig.fake,
        slow: true,
        asked: std::sync::Mutex::default(),
        frames: std::sync::Mutex::default(),
    };
    while matches!(
        downloads.fetch_node(node, &transport).await,
        Err(DownloadError::InProgress)
    ) {}
    assert_eq!(
        *transport.frames.lock().unwrap(),
        vec![
            frame(0, 40),
            frame(0, 40),
            frame(40, 40),
            frame(40, 40),
            frame(80, 20),
            frame(80, 20),
            None
        ]
    );
}

/// The event lists the parts in order, whatever their messages (#87, P3):
/// parts published last-first are joined by part number.
#[tokio::test]
async fn parts_published_out_of_order_are_joined_by_part_number() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts_sent(&rig, "large.bin", &bytes, 40 << 10, &[2, 0, 1]).await;
    let content = rig
        .catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap();
    let messages: Vec<i64> = content
        .parts
        .iter()
        .map(|part| part.locator.message_id.get())
        .collect();
    assert!(messages[2] < messages[0] && messages[0] < messages[1]);
    let lease = service(&rig)
        .fetch_node(node, &Counting::new(&rig.fake))
        .await
        .unwrap();
    assert_eq!(fs::read(lease.path()).unwrap(), bytes);
}

/// A download stopped while a part was being joined (#87, P3): the next
/// call cuts the file back to the last whole part and goes on from there.
#[tokio::test]
async fn a_part_joined_halfway_is_cut_back_and_joined_again() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let transport = Slow {
        fake: &rig.fake,
        asked: std::sync::Mutex::default(),
        calls: AtomicUsize::new(0),
    };
    // Part 1 joined, part 2 still downloading.
    for _ in 0..2 {
        assert!(matches!(
            downloads.fetch_node(node, &transport).await,
            Err(DownloadError::InProgress)
        ));
    }
    let blob = rig
        .catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap()
        .blob_id;
    let assembly = downloads.cache().assembly_path(blob);
    assert_eq!(fs::metadata(&assembly).unwrap().len(), 40 << 10);
    // Half of part 2 written with wrong bytes, then the process stopped.
    let mut file = fs::OpenOptions::new().append(true).open(&assembly).unwrap();
    std::io::Write::write_all(&mut file, &vec![0xaa; 20 << 10]).unwrap();
    drop(file);
    let lease = loop {
        match downloads.fetch_node(node, &transport).await {
            Err(DownloadError::InProgress) => continue,
            result => break result.unwrap(),
        }
    };
    assert_eq!(fs::read(lease.path()).unwrap(), bytes);
}

/// A part found missing during the download (deleted since it was last
/// seen) ends it: the part is marked missing and the rebuilt start, which
/// cannot be completed, is removed (#87, P3).
#[tokio::test]
async fn a_part_found_missing_ends_the_download_and_drops_the_partial_file() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let parts = rig
        .catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap()
        .parts;
    rig.fake.delete(parts[2].locator);
    let downloads = service(&rig);
    assert!(matches!(
        downloads.fetch_node(node, &Counting::new(&rig.fake)).await,
        Err(DownloadError::NoCopy)
    ));
    let content = rig
        .catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap();
    assert_eq!(content.parts[2].availability, RemoteAvailability::Missing);
    assert_eq!(
        fs::read_dir(rig.path("cache").join("partial"))
            .unwrap()
            .count(),
        0
    );
}

/// A part whose bytes differ is never joined: the call fails as corrupt and
/// a later download rebuilds the file from where it was still correct.
#[tokio::test]
async fn a_corrupt_part_is_refused_and_the_file_is_rebuilt_later() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let broken = Counting {
        truncate: true,
        ..Counting::new(&rig.fake)
    };
    assert!(matches!(
        downloads.fetch_node(node, &broken).await,
        Err(DownloadError::Corrupt)
    ));
    let good = Counting::new(&rig.fake);
    let lease = downloads.fetch_node(node, &good).await.unwrap();
    assert_eq!(fs::read(lease.path()).unwrap(), bytes);
}
