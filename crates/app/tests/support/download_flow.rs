use super::*;
use gramvault_app::{
    cache::{Conflict, DownloadArea, ExportOutcome},
    transfers::{DownloadError, DownloadService, DownloadTransport},
};
use gramvault_catalog::{FileMetadata, downloads::DownloadChange, queries::RemoteAvailability};
use gramvault_protocol::crypto::ArchiveKey;
use std::{
    io::Write,
    path::Path,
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
            whole: None,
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
    let area = DownloadArea::open(&rig.path("cache")).unwrap();
    DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, area)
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

/// A folder for copies written for the user (Download, Open), empty at first.
fn user_folder(rig: &Rig) -> PathBuf {
    let out = rig.path("user-downloads");
    fs::create_dir_all(&out).unwrap();
    out
}

/// "Download" of `node` into `out`: the path written.
pub(super) async fn export(
    downloads: &DownloadService,
    node: NodeId,
    out: &Path,
    transport: &impl DownloadTransport,
) -> Result<PathBuf, DownloadError> {
    match downloads
        .export_node(node, out, Conflict::Rename, transport)
        .await?
    {
        ExportOutcome::Written(path) => Ok(path),
        ExportOutcome::Skipped(path) => panic!("{path:?} skipped"),
    }
}

/// Files a download left in `dir` (`.gramvault-*.part`).
fn leftovers(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".gramvault-")
        })
        .count()
}

/// Nothing is kept on the PC besides the file the user asked for.
fn nothing_kept(rig: &Rig) {
    let cache = rig.path("cache");
    assert_eq!(fs::read_dir(cache.join("partial")).unwrap().count(), 0);
    assert!(!cache.join("blobs").exists());
    assert!(!cache.join("quarantine").exists());
}

#[tokio::test]
async fn concurrent_requests_for_one_file_write_two_whole_copies() {
    let rig = Rig::new().await;
    let file = stored(&rig, "shared.txt", FILE).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let transport = Counting {
        delay: Duration::from_millis(30),
        ..Counting::new(&rig.fake)
    };
    let (first, second) = tokio::join!(
        export(&downloads, file.node, &out, &transport),
        export(&downloads, file.node, &out, &transport)
    );
    let mut written = [first.unwrap(), second.unwrap()];
    written.sort();
    assert_eq!(
        written,
        [out.join("shared (1).txt"), out.join("shared.txt")]
    );
    for path in &written {
        assert_eq!(fs::read(path).unwrap(), FILE);
    }
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert_eq!(leftovers(&out), 0);
    nothing_kept(&rig);
    assert_eq!(
        availability(&rig, file.node).await,
        RemoteAvailability::Available
    );
}

#[tokio::test]
async fn interrupted_or_offline_downloads_write_nothing() {
    let rig = Rig::new().await;
    let file = stored(&rig, "notes.txt", FILE).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let broken = Counting {
        truncate: true,
        ..Counting::new(&rig.fake)
    };
    assert!(matches!(
        export(&downloads, file.node, &out, &broken).await,
        Err(DownloadError::Corrupt)
    ));
    assert!(matches!(
        export(&downloads, file.node, &out, &Offline).await,
        Err(DownloadError::Offline)
    ));
    assert_eq!(
        fs::read_dir(&out).unwrap().count(),
        0,
        "nothing unverified is written"
    );
    nothing_kept(&rig);

    let good = Counting::new(&rig.fake);
    let written = export(&downloads, file.node, &out, &good).await.unwrap();
    assert_eq!(written, out.join("notes.txt"));
    assert_eq!(fs::read(&written).unwrap(), FILE);
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    nothing_kept(&rig);
    // Offline again: the file is already where the user asked for it, and
    // nothing else on the PC holds a copy to write a second one from.
    assert!(matches!(
        export(&downloads, file.node, &out, &Offline).await,
        Err(DownloadError::Offline)
    ));
}

#[tokio::test]
async fn missing_copies_are_recorded_and_exports_write_verified_bytes() {
    let rig = Rig::new().await;
    let gone = stored(&rig, "gone.txt", FILE).await;
    rig.fake.delete(gone.locator);
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let transport = Counting::new(&rig.fake);
    assert!(matches!(
        export(&downloads, gone.node, &out, &transport).await,
        Err(DownloadError::NoCopy)
    ));
    assert_eq!(
        availability(&rig, gone.node).await,
        RemoteAvailability::Missing
    );
    // A copy recorded as missing is not requested again.
    assert!(matches!(
        export(&downloads, gone.node, &out, &transport).await,
        Err(DownloadError::NoCopy)
    ));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);

    // Blobs are unique per content, so the second file has its own bytes.
    let kept_bytes = b"a different synthetic document\n";
    let kept = stored(&rig, "kept.txt", kept_bytes).await;
    let written = export(&downloads, kept.node, &out, &transport)
        .await
        .unwrap();
    assert_eq!(written, out.join("kept.txt"));
    let again = export(&downloads, kept.node, &out, &transport)
        .await
        .unwrap();
    assert_eq!(again, out.join("kept (1).txt"));
    assert_eq!(fs::read(&again).unwrap(), kept_bytes);
    assert_eq!(
        transport.calls.load(Ordering::SeqCst),
        3,
        "no copy is kept: the second export downloads again"
    );
    assert_eq!(leftovers(&out), 0);
    nothing_kept(&rig);
}

/// A file in one document queued for "Download" goes straight to its folder.
#[tokio::test]
async fn a_queued_file_in_one_document_goes_straight_to_its_folder() {
    let rig = Rig::new().await;
    let file = stored(&rig, "notes.txt", FILE).await;
    let destination = user_folder(&rig);
    let catalog = rig.catalog.handle();
    let vault = rig.seed.vault_id;
    catalog
        .change_download(
            vault,
            DownloadChange::Enqueue {
                nodes: vec![file.node],
                destination: destination.clone(),
                at: time(),
            },
        )
        .await
        .unwrap();
    let job = catalog.downloads(vault, true, 1).await.unwrap()[0].id;
    for change in [
        DownloadChange::Start(job),
        DownloadChange::Target(job, LogicalName::new("notes.txt").unwrap()),
    ] {
        catalog.change_download(vault, change).await.unwrap();
    }
    let job = catalog.downloads(vault, true, 1).await.unwrap().remove(0);
    let downloads = service(&rig);
    let transport = Counting::new(&rig.fake);
    let output = destination.join("notes.txt");
    assert_eq!(
        downloads.export_queued(&job, &transport).await.unwrap(),
        ExportOutcome::Written(output.clone())
    );
    assert_eq!(fs::read(output).unwrap(), FILE);
    assert_eq!(leftovers(&destination), 0);
    nothing_kept(&rig);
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
                whole: None,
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

impl<'a> Slow<'a> {
    fn new(fake: &'a Fake) -> Self {
        Self {
            fake,
            asked: std::sync::Mutex::default(),
            calls: AtomicUsize::new(0),
        }
    }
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

/// The file a download of `node` is rebuilt in, inside `out`.
async fn rebuilt(rig: &Rig, node: NodeId, out: &Path) -> PathBuf {
    let blob = rig
        .catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap()
        .blob_id;
    out.join(format!(".gramvault-{blob}.part"))
}

/// Parts are fetched one at a time and each is checked before it joins the
/// file, rebuilt in the destination; the whole file is verified before it
/// takes its name, and every part is then known to be available.
#[tokio::test]
async fn a_file_in_parts_is_rebuilt_and_verified_part_by_part() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let transport = Counting::new(&rig.fake);
    let written = export(&downloads, node, &out, &transport).await.unwrap();
    assert_eq!(fs::read(&written).unwrap(), bytes);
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
    assert_eq!(leftovers(&out), 0);
    nothing_kept(&rig);
}

/// While TDLib downloads a part the call returns `InProgress`; the next one
/// resumes at that part and never fetches an appended part again.
#[tokio::test]
async fn a_file_in_parts_resumes_at_the_part_still_downloading() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let transport = Slow::new(&rig.fake);
    for _ in 0..3 {
        assert!(matches!(
            export(&downloads, node, &out, &transport).await,
            Err(DownloadError::InProgress)
        ));
    }
    assert!(rebuilt(&rig, node, &out).await.exists());
    let written = export(&downloads, node, &out, &transport).await.unwrap();
    assert_eq!(fs::read(written).unwrap(), bytes);
    // One InProgress and one delivery per part.
    assert_eq!(transport.calls.load(Ordering::SeqCst), 6);
    assert_eq!(leftovers(&out), 0);
}

const QUEUED_PART_SIZE: usize = 40 << 10;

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
    let slow = Slow::new(&rig.fake);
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
    nothing_kept(&rig);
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
    // As when the archive opens again.
    downloads.area().clear().unwrap();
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
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    nothing_kept(&rig);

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
    nothing_kept(&rig);
    catalog
        .change_download(vault, DownloadChange::Cancel(jobs[1].id, time()))
        .await
        .unwrap();
    assert_eq!(catalog.download_count(vault).await.unwrap(), 1);
    // The one running can be cancelled too, once, and does not come back.
    for changed in [1, 0] {
        assert_eq!(
            catalog
                .change_download(vault, DownloadChange::Cancel(job.id, time()))
                .await
                .unwrap(),
            changed
        );
    }
    assert_eq!(
        catalog
            .change_download(vault, DownloadChange::Start(job.id))
            .await
            .unwrap(),
        0
    );
    assert_eq!(catalog.download_count(vault).await.unwrap(), 0);
    let ended = catalog.downloads(vault, false, 10).await.unwrap();
    assert!(ended.iter().all(|job| job.state == "cancelled"));
    // The same file can be asked for again, from the beginning.
    let again = DownloadChange::Enqueue {
        nodes: vec![node],
        destination,
        at: time(),
    };
    assert_eq!(catalog.change_download(vault, again).await.unwrap(), 1);
    let again = catalog.downloads(vault, true, 1).await.unwrap().remove(0);
    assert_eq!((again.state.as_str(), again.parts_done), ("queued", 0));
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
    let out = user_folder(&rig);
    let transport = Framed {
        fake: &rig.fake,
        slow: true,
        asked: std::sync::Mutex::default(),
        frames: std::sync::Mutex::default(),
    };
    while matches!(
        export(&downloads, node, &out, &transport).await,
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
    let out = user_folder(&rig);
    let written = export(&service(&rig), node, &out, &Counting::new(&rig.fake))
        .await
        .unwrap();
    assert_eq!(fs::read(written).unwrap(), bytes);
}

/// A download stopped while a part was being joined (#87, P3): the next
/// call cuts the file back to the last whole part and goes on from there.
#[tokio::test]
async fn a_part_joined_halfway_is_cut_back_and_joined_again() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let transport = Slow::new(&rig.fake);
    // Part 1 joined, part 2 still downloading.
    for _ in 0..2 {
        assert!(matches!(
            export(&downloads, node, &out, &transport).await,
            Err(DownloadError::InProgress)
        ));
    }
    let assembly = rebuilt(&rig, node, &out).await;
    assert_eq!(fs::metadata(&assembly).unwrap().len(), 40 << 10);
    // Half of part 2 written with wrong bytes, then the process stopped.
    let mut file = fs::OpenOptions::new().append(true).open(&assembly).unwrap();
    std::io::Write::write_all(&mut file, &vec![0xaa; 20 << 10]).unwrap();
    drop(file);
    let written = loop {
        match export(&downloads, node, &out, &transport).await {
            Err(DownloadError::InProgress) => continue,
            result => break result.unwrap(),
        }
    };
    assert_eq!(fs::read(written).unwrap(), bytes);
    assert_eq!(leftovers(&out), 0);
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
    let out = user_folder(&rig);
    assert!(matches!(
        export(&downloads, node, &out, &Counting::new(&rig.fake)).await,
        Err(DownloadError::NoCopy)
    ));
    let content = rig
        .catalog
        .handle()
        .node_content(rig.seed.vault_id, node)
        .await
        .unwrap();
    assert_eq!(content.parts[2].availability, RemoteAvailability::Missing);
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    nothing_kept(&rig);
}

/// A part whose bytes differ is never joined: the call fails as corrupt and
/// a later download rebuilds the file.
#[tokio::test]
async fn a_corrupt_part_is_refused_and_the_file_is_rebuilt_later() {
    let rig = Rig::new().await;
    let bytes = large();
    let node = stored_in_parts(&rig, "large.bin", &bytes, 40 << 10).await;
    let downloads = service(&rig);
    let out = user_folder(&rig);
    let broken = Counting {
        truncate: true,
        ..Counting::new(&rig.fake)
    };
    assert!(matches!(
        export(&downloads, node, &out, &broken).await,
        Err(DownloadError::Corrupt)
    ));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    let good = Counting::new(&rig.fake);
    let written = export(&downloads, node, &out, &good).await.unwrap();
    assert_eq!(fs::read(written).unwrap(), bytes);
}
