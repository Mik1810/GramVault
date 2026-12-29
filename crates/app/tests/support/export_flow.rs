use super::*;
use gramvault_app::{
    cache::DownloadArea,
    folders::{MANIFEST, Manifest, Outcome, export_folder, verify_export},
    transfers::DownloadService,
};
use gramvault_catalog::FileMetadata;

async fn put_file(rig: &Rig, parent: NodeId, name: &str, bytes: &[u8]) -> (NodeId, RemoteLocator) {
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
            parent_id: parent,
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
    (node, locator)
}

async fn put_dir(rig: &Rig, parent: NodeId, name: &str) -> NodeId {
    let id = NodeId::new_random();
    rig.catalog
        .handle()
        .materialize_directory(
            rig.seed.vault_id,
            id,
            parent,
            LogicalName::new(name).unwrap(),
        )
        .await
        .unwrap();
    id
}

pub(super) fn downloads(rig: &Rig) -> DownloadService {
    let cache = DownloadArea::open(&rig.path("cache")).unwrap();
    DownloadService::new(rig.catalog.handle(), rig.seed.vault_id, cache)
}

struct NoNetwork;
impl gramvault_app::transfers::DownloadTransport for NoNetwork {
    async fn download(&self, _: RemoteLocator, _: u64, _: PathBuf) -> Result<(), RemoteError> {
        Err(RemoteError::Unavailable)
    }
}

#[tokio::test]
async fn an_interrupted_export_resumes_in_the_same_folder_without_touching_finished_files() {
    use gramvault_app::folders::resume_export;
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    let sub = put_dir(&rig, docs, "sub").await;
    put_file(&rig, docs, "a.txt", b"alpha\n").await;
    put_file(&rig, sub, "b.bin", &[3; 200]).await;
    let service = downloads(&rig);
    let out = rig.path("resume-out");
    fs::create_dir(&out).unwrap();
    // Offline: folders are written, files are recorded as offline.
    let first = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &NoNetwork,
        None,
    )
    .await
    .unwrap();
    assert!(!first.complete);
    assert_eq!(first.summary.failed, 2);
    assert_eq!(
        verify_export(&first.root).unwrap().incomplete,
        vec!["a.txt".to_string(), "sub/b.bin".to_string()]
    );
    let before = fs::read_dir(&out).unwrap().count();
    let resumed = resume_export(&service, &first.root, &rig.fake, None)
        .await
        .unwrap();
    assert!(resumed.complete);
    assert_eq!(resumed.root, first.root);
    assert_eq!(fs::read_dir(&out).unwrap().count(), before, "same folder");
    assert_eq!(fs::read(first.root.join("a.txt")).unwrap(), b"alpha\n");
    assert_eq!(
        fs::read(first.root.join("sub/b.bin")).unwrap(),
        vec![3; 200]
    );
    let verified = verify_export(&first.root).unwrap();
    assert!(verified.incomplete.is_empty() && verified.mismatched.is_empty());
    // Resuming a complete export changes nothing.
    let again = resume_export(&service, &first.root, &NoNetwork, None)
        .await
        .unwrap();
    assert!(again.complete);
    assert_eq!(again.summary, resumed.summary);
}

#[tokio::test]
async fn resume_never_overwrites_a_file_that_appeared_meanwhile() {
    use gramvault_app::folders::resume_export;
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    put_file(&rig, docs, "a.txt", b"alpha\n").await;
    let service = downloads(&rig);
    let out = rig.path("resume-clash");
    fs::create_dir(&out).unwrap();
    let first = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &NoNetwork,
        None,
    )
    .await
    .unwrap();
    fs::write(first.root.join("a.txt"), b"someone else's file").unwrap();
    let resumed = resume_export(&service, &first.root, &rig.fake, None)
        .await
        .unwrap();
    assert!(!resumed.complete);
    assert_eq!(
        fs::read(first.root.join("a.txt")).unwrap(),
        b"someone else's file"
    );
}

/// TDLib without waiting: the first request for each document only starts
/// the download, the next one finds it complete.
struct Started<'a> {
    fake: &'a Fake,
    started: std::sync::Mutex<std::collections::BTreeSet<i64>>,
    calls: std::sync::atomic::AtomicUsize,
}

impl gramvault_app::transfers::DownloadTransport for Started<'_> {
    async fn download(
        &self,
        locator: RemoteLocator,
        bytes: u64,
        staging: PathBuf,
    ) -> Result<(), RemoteError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self
            .started
            .lock()
            .unwrap()
            .insert(locator.message_id.get())
        {
            return Err(RemoteError::InProgress);
        }
        self.fake.download(locator, bytes, staging).await
    }
}

#[tokio::test]
async fn an_export_without_waiting_fetches_one_file_at_a_time_and_completes_on_resume() {
    use gramvault_app::folders::resume_export;
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    let sub = put_dir(&rig, docs, "sub").await;
    put_file(&rig, docs, "a.txt", b"alpha\n").await;
    put_file(&rig, sub, "b.bin", &[3; 200]).await;
    let service = downloads(&rig);
    let out = rig.path("pending-out");
    fs::create_dir(&out).unwrap();
    let transport = Started {
        fake: &rig.fake,
        started: Default::default(),
        calls: Default::default(),
    };
    let first = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &transport,
        None,
    )
    .await
    .unwrap();
    // Folders are written; only the first file was started in TDLib.
    assert!(first.root.join("sub").is_dir());
    assert_eq!((first.summary.pending, first.summary.failed), (2, 0));
    assert!(!first.complete);
    assert_eq!(transport.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let mut passes = 0;
    let done = loop {
        passes += 1;
        assert!(passes < 10, "the export never completed");
        let report = resume_export(&service, &first.root, &transport, None)
            .await
            .unwrap();
        if report.summary.pending == 0 {
            break report;
        }
    };
    assert!(done.complete);
    assert_eq!(done.root, first.root);
    assert_eq!(fs::read(first.root.join("a.txt")).unwrap(), b"alpha\n");
    assert_eq!(
        fs::read(first.root.join("sub/b.bin")).unwrap(),
        vec![3; 200]
    );
    let verified = verify_export(&first.root).unwrap();
    assert!(verified.incomplete.is_empty() && verified.mismatched.is_empty());
}

/// Telegram goes away after the first file.
struct OneFile<'a> {
    fake: &'a Fake,
    calls: std::sync::atomic::AtomicUsize,
}

impl gramvault_app::transfers::DownloadTransport for OneFile<'_> {
    async fn download(
        &self,
        locator: RemoteLocator,
        bytes: u64,
        staging: PathBuf,
    ) -> Result<(), RemoteError> {
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            return Err(RemoteError::Unavailable);
        }
        self.fake.download(locator, bytes, staging).await
    }
}

/// Exports a.txt, loses the connection before b.txt, lets `meanwhile` touch
/// the written a.txt, then resumes. A resumed export may call itself complete
/// only when every file it lists still matches (#122).
async fn resume_after(meanwhile: fn(&Path), intact: bool) {
    use gramvault_app::folders::resume_export;
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    put_file(&rig, docs, "a.txt", b"alpha\n").await;
    put_file(&rig, docs, "b.txt", b"beta\n").await;
    let service = downloads(&rig);
    let out = rig.path("resume-changed");
    fs::create_dir(&out).unwrap();
    let transport = OneFile {
        fake: &rig.fake,
        calls: Default::default(),
    };
    let first = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &transport,
        None,
    )
    .await
    .unwrap();
    assert_eq!((first.summary.failed, first.complete), (1, false));
    let written = first.root.join("a.txt");
    assert_eq!(fs::read(&written).unwrap(), b"alpha\n");
    meanwhile(&written);
    let left = fs::read(&written).ok();

    let resumed = resume_export(&service, &first.root, &rig.fake, None)
        .await
        .unwrap();
    assert_eq!(fs::read(first.root.join("b.txt")).unwrap(), b"beta\n");
    assert_eq!(
        fs::read(&written).ok(),
        left,
        "a.txt is left as it was found"
    );
    let verified = verify_export(&first.root).unwrap();
    let unsound = [verified.mismatched, verified.incomplete].concat();
    let expected: &[&str] = if intact { &[] } else { &["a.txt"] };
    assert_eq!(unsound, expected);
    let manifest: Manifest =
        serde_json::from_slice(&fs::read(first.root.join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(
        (resumed.complete, manifest.complete),
        (intact, intact),
        "reported and written completion"
    );
    let report = resumed.verify.expect("nothing is pending");
    assert_eq!(report.mismatched, expected);
    assert_eq!(report.files, 2 - expected.len() as u64);
    if !intact {
        // The right file put back by hand makes the export complete, offline.
        fs::write(&written, b"alpha\n").unwrap();
        let again = resume_export(&service, &first.root, &NoNetwork, None)
            .await
            .unwrap();
        assert!(again.complete);
    }
}

/// Folders removed from an export are told apart from the files in them.
#[tokio::test]
async fn missing_folders_are_reported_apart_from_files() {
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    let inner = put_dir(&rig, docs, "Inner").await;
    put_dir(&rig, docs, "Empty").await;
    put_file(&rig, inner, "a.txt", b"alpha\n").await;
    let out = rig.path("missing-folders");
    fs::create_dir(&out).unwrap();
    let done = export_folder(
        &downloads(&rig),
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert!(done.complete);
    fs::remove_dir_all(done.root.join("Inner")).unwrap();
    fs::remove_dir(done.root.join("Empty")).unwrap();
    let mut report = verify_export(&done.root).unwrap();
    report.mismatched.sort();
    report.folders.sort();
    assert_eq!(report.mismatched, ["Empty", "Inner", "Inner/a.txt"]);
    assert_eq!(report.folders, ["Empty", "Inner"]);
    assert_eq!(report.files, 0);
}

#[tokio::test]
async fn a_resumed_export_with_its_files_unchanged_is_complete() {
    resume_after(|_| {}, true).await;
}

#[tokio::test]
async fn a_resumed_export_is_not_complete_when_a_written_file_is_missing() {
    resume_after(|file| fs::remove_file(file).unwrap(), false).await;
}

#[tokio::test]
async fn a_resumed_export_is_not_complete_when_a_written_file_was_changed() {
    // Same length: only the fingerprint tells.
    resume_after(|file| fs::write(file, b"ALPHA\n").unwrap(), false).await;
}

struct Halt;
impl gramvault_app::transfers::Clock for Halt {
    fn now_ms(&self) -> i64 {
        0
    }
}

#[tokio::test]
async fn conserved_versions_are_exported_beside_the_file_without_overwrites() {
    check_conserved_versions("report.txt", "report (versione 1).txt", false).await;
}

#[tokio::test]
async fn long_version_names_keep_the_suffix_and_original_name_in_the_manifest() {
    let name = format!("{}xyz.pdf", "é".repeat(124));
    let version = format!("{} (versione 1).pdf", "é".repeat(119));
    check_conserved_versions(&name, &version, true).await;
}

async fn check_conserved_versions(name: &str, version_name: &str, mapped: bool) {
    use gramvault_app::{
        folders::{ExportOptions, export_folder_with},
        transfers::{Limits, RetryPolicy, Scheduler, Stager, UploadService},
    };
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    let (report, _) = put_file(&rig, docs, name, b"first draft\n").await;
    let staging = rig.path("staging-files");
    fs::create_dir_all(&staging).unwrap();
    let uploads = UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(staging, 1 << 20, 0, 1 << 20).unwrap(),
    );
    let source = rig.path("final draft");
    fs::write(&source, b"final version\n").unwrap();
    let revision = rig
        .catalog
        .handle()
        .node(rig.seed.vault_id, report)
        .await
        .unwrap()
        .unwrap()
        .revision;
    uploads
        .submit(Intention::new(
            Command {
                operation_id: OperationId::new_random(),
                vault_id: rig.seed.vault_id,
                action: Action::AddFileVersion {
                    node_id: report,
                    expected_revision: revision,
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
            },
            DataPlan::Upload { source },
        ))
        .await
        .unwrap();
    let mut scheduler = Scheduler::new(
        uploads,
        rig.catalog.handle(),
        &rig.fake,
        std::sync::Arc::new(Halt),
        Limits::default(),
        RetryPolicy::default(),
    );
    scheduler.rebuild().await.unwrap();
    scheduler.run_until_idle(0).await.unwrap();
    drop(scheduler);

    let service = downloads(&rig);
    let out = rig.path("versions-out");
    fs::create_dir(&out).unwrap();
    let plain = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert_eq!(fs::read(plain.root.join(name)).unwrap(), b"final version\n");
    assert!(
        !plain.root.join(version_name).exists(),
        "current only by default"
    );

    let full = export_folder_with(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &rig.fake,
        None,
        ExportOptions {
            include_older: true,
        },
    )
    .await
    .unwrap();
    assert!(full.complete);
    assert_eq!(fs::read(full.root.join(name)).unwrap(), b"final version\n");
    assert_eq!(
        fs::read(full.root.join(version_name)).unwrap(),
        b"first draft\n"
    );
    let manifest: Manifest =
        serde_json::from_slice(&fs::read(full.root.join(MANIFEST)).unwrap()).unwrap();
    let version = manifest
        .entries
        .iter()
        .find(|e| e.kind == "version")
        .unwrap();
    assert_eq!(version.node_id, report);
    assert_eq!(version.path, version_name);
    assert_eq!(version.original_name.as_deref(), mapped.then_some(name));
    let verified = verify_export(&full.root).unwrap();
    assert!(verified.mismatched.is_empty());
    assert_eq!(verified.verified, 2);
}

#[tokio::test]
async fn long_export_roots_and_reserved_components_fit_on_disk() {
    let rig = Rig::new().await;
    let root_name = "r".repeat(255);
    let docs = put_dir(&rig, rig.seed.root_id, &root_name).await;
    let original = format!("CON.{}.pdf", "x".repeat(247));
    let mapped = format!("_CON.{}.pdf", "x".repeat(246));
    put_file(&rig, docs, &original, b"archive file").await;
    let out = rig.path("long-export");
    fs::create_dir(&out).unwrap();
    let existing = out.join(&root_name);
    fs::create_dir(&existing).unwrap();
    let report = export_folder(
        &downloads(&rig),
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert!(report.complete);
    assert_eq!(report.root, out.join(format!("{} (1)", "r".repeat(251))));
    assert_eq!(fs::read_dir(existing).unwrap().count(), 0);
    assert_eq!(
        fs::read(report.root.join(&mapped)).unwrap(),
        b"archive file"
    );
    let manifest: Manifest = serde_json::from_slice(&fs::read(report.manifest).unwrap()).unwrap();
    assert_eq!(manifest.entries[0].path, mapped);
    assert_eq!(
        manifest.entries[0].original_name.as_deref(),
        Some(original.as_str())
    );
    assert_eq!(verify_export(&report.root).unwrap().verified, 1);
}

#[tokio::test]
async fn folder_export_is_a_verifiable_tree_with_mapped_names_and_partial_results() {
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    let nested = put_dir(&rig, docs, "nested").await;
    put_dir(&rig, docs, "empty").await;
    put_file(&rig, docs, "report.txt", b"report bytes\n").await;
    put_file(&rig, nested, "deep.bin", &[7; 300]).await;
    put_file(&rig, docs, "a:b.txt", b"colon\n").await;
    put_file(&rig, docs, "CON.txt", b"device\n").await;
    // Collides with the mapped name of "a:b.txt" (case-insensitive names
    // are already unique in the catalog).
    put_file(&rig, docs, "A_B.txt", b"underscore\n").await;
    put_file(&rig, docs, "gramvault-export.json", b"user file\n").await;
    let (_, lost) = put_file(&rig, docs, "lost.txt", b"gone\n").await;
    rig.fake.delete(lost);

    let out = rig.path("export-target");
    fs::create_dir(&out).unwrap();
    fs::create_dir(out.join("Docs")).unwrap(); // an existing folder is never merged
    let service = downloads(&rig);
    let report = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert_eq!(report.root, out.join("Docs (1)"));
    assert!(
        !report.complete,
        "the missing copy makes the export partial"
    );
    assert_eq!(report.summary.failed, 1);
    assert_eq!(report.summary.renamed, 4);
    let root = &report.root;
    assert_eq!(
        fs::read(root.join("report.txt")).unwrap(),
        b"report bytes\n"
    );
    assert_eq!(
        fs::read(root.join("nested/deep.bin")).unwrap(),
        vec![7; 300]
    );
    assert!(root.join("empty").is_dir());
    assert_eq!(fs::read(root.join("a_b.txt")).unwrap(), b"colon\n");
    assert_eq!(fs::read(root.join("A_B (1).txt")).unwrap(), b"underscore\n");
    assert_eq!(fs::read(root.join("_CON.txt")).unwrap(), b"device\n");
    assert!(root.join("gramvault-export (1).json").is_file());

    let manifest: Manifest =
        serde_json::from_slice(&fs::read(root.join(MANIFEST)).unwrap()).unwrap();
    let head = rig.catalog.handle().vault(rig.seed.vault_id).await.unwrap();
    assert_eq!(
        (manifest.head_seq, manifest.head_hash),
        (head.head_seq, head.head_hash)
    );
    assert_eq!(manifest.root_node_id, docs);
    let lost_entry = manifest
        .entries
        .iter()
        .find(|e| e.path == "lost.txt")
        .unwrap();
    assert_eq!(lost_entry.outcome, Outcome::Missing);
    let mapped = manifest
        .entries
        .iter()
        .find(|e| e.path == "a_b.txt")
        .unwrap();
    assert_eq!(mapped.original_name.as_deref(), Some("a:b.txt"));

    // Offline check from the manifest alone: no catalog, no Telegram.
    drop(service);
    let verified = verify_export(root).unwrap();
    assert!(verified.mismatched.is_empty(), "{:?}", verified.mismatched);
    assert_eq!(verified.incomplete, vec!["lost.txt".to_string()]);
    assert_eq!(verified.verified, manifest.summary.ok);
    fs::write(root.join("nested/deep.bin"), [8; 300]).unwrap();
    assert_eq!(
        verify_export(root).unwrap().mismatched,
        vec!["nested/deep.bin".to_string()]
    );
}

/// Real Windows: a directory junction, made without administrator rights.
#[cfg(windows)]
pub(crate) fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(made.status.success(), "mklink /J failed");
}

/// Real Windows: a folder exported below a path longer than the classic
/// 260-character limit, with reserved names mapped, then verified offline.
#[cfg(windows)]
#[tokio::test]
async fn a_folder_exports_beyond_the_260_character_limit_and_verifies() {
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Documenti con un nome lungo").await;
    let nested = put_dir(&rig, docs, "sottocartella anch'essa con un nome lungo").await;
    put_file(
        &rig,
        nested,
        "relazione finale con un nome lungo.txt",
        b"long\n",
    )
    .await;
    put_file(&rig, nested, "aux.txt", b"device\n").await;
    let mut out = rig.path("long");
    while out.as_os_str().len() < 240 {
        out.push("cartella di destinazione profonda");
    }
    fs::create_dir_all(&out).unwrap();
    let report = export_folder(
        &downloads(&rig),
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &rig.fake,
        None,
    )
    .await
    .unwrap();
    assert!(report.complete);
    let file = report
        .root
        .join("sottocartella anch'essa con un nome lungo")
        .join("relazione finale con un nome lungo.txt");
    assert!(file.as_os_str().len() > 300, "{}", file.as_os_str().len());
    assert_eq!(fs::read(&file).unwrap(), b"long\n");
    assert_eq!(
        fs::read(file.with_file_name("_aux.txt")).unwrap(),
        b"device\n"
    );
    let verified = verify_export(&report.root).unwrap();
    assert!(verified.mismatched.is_empty() && verified.incomplete.is_empty());
    assert_eq!(verified.verified, 3, "the subfolder and its two files");
}

/// Real Windows: a junction as the export destination is refused, so the
/// export never writes where the junction points.
#[cfg(windows)]
#[tokio::test]
async fn a_junction_is_refused_as_a_folder_export_destination() {
    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    put_file(&rig, docs, "a.txt", b"alpha\n").await;
    let elsewhere = rig.path("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let link = rig.path("link");
    junction(&link, &elsewhere);
    let result = export_folder(
        &downloads(&rig),
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &link,
        &rig.fake,
        None,
    )
    .await;
    assert!(
        matches!(
            result,
            Err(gramvault_app::folders::ExportError::InvalidDestination)
        ),
        "{:?}",
        result.err()
    );
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

/// A damaged file is not downloaded again while the export goes on with the
/// others.
#[tokio::test]
async fn damaged_files_are_tried_once_in_an_export() {
    use gramvault_app::folders::resume_export;

    struct Damaged<'a>(Started<'a>);
    impl gramvault_app::transfers::DownloadTransport for Damaged<'_> {
        async fn download(
            &self,
            locator: RemoteLocator,
            bytes: u64,
            staging: PathBuf,
        ) -> Result<(), RemoteError> {
            self.0.download(locator, bytes, staging.clone()).await?;
            fs::write(staging, vec![0; bytes as usize]).unwrap();
            // Its copy goes: asked again, it starts from nothing.
            let id = locator.message_id.get();
            self.0.started.lock().unwrap().remove(&id);
            Ok(())
        }
    }

    let rig = Rig::new().await;
    let docs = put_dir(&rig, rig.seed.root_id, "Docs").await;
    put_file(&rig, docs, "a.txt", b"alpha\n").await;
    put_file(&rig, docs, "b.txt", b"beta\n").await;
    let service = downloads(&rig);
    let out = rig.path("damaged");
    fs::create_dir(&out).unwrap();
    let transport = Damaged(Started {
        fake: &rig.fake,
        started: Default::default(),
        calls: Default::default(),
    });
    let mut report = export_folder(
        &service,
        &rig.catalog.handle(),
        rig.seed.vault_id,
        Some(docs),
        &out,
        &transport,
        None,
    )
    .await
    .unwrap();
    while report.verify.is_none() {
        report = resume_export(&service, &report.root, &transport, None)
            .await
            .unwrap();
    }
    assert!(!report.complete);
    assert_eq!(report.summary.failed, 2);
    // Started and then fetched, each once.
    let calls = transport.0.calls.into_inner();
    assert_eq!(calls, 4);
}
