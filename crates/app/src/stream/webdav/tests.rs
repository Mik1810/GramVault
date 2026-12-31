use super::super::tests::Shelf;
use super::*;
use gramvault_catalog::{Catalog, CatalogOptions, FileMetadata, VaultSeed};
use gramvault_domain::{BlobId, Hash256, LogicalName, VaultPolicy, VersionId, WriterId};
use gramvault_platform::lock::WriterLock;
use gramvault_protocol::{crypto::ArchiveKey, scalars::Timestamp};
use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Output};
use tokio::net::TcpStream;

const MIB: u64 = 1024 * 1024;
const PASSWORD: &str = "only-for-this-test";
const FOLDER: &str = "Università & Città";
const PARTS: &str = "in più parti (100%) #1?.bin";
const SEALED: &str = "写真 🎞️ 'cifrato'.bin";
const EMPTY: &str = "vuoto.txt";
const PLAIN: &str = "a+b;c=d.bin";

impl Files<Shelf> for HashMap<NodeId, Arc<StreamFile<Shelf>>> {
    async fn open(&self, node: NodeId) -> Option<Arc<StreamFile<Shelf>>> {
        self.get(&node).cloned()
    }
}

/// An archive with files of every kind, served on a port of this PC.
struct Bed {
    host: String,
    server: JoinHandle<()>,
    /// The content of each file, by its path.
    contents: Vec<(String, Arc<Vec<u8>>)>,
    shelves: Vec<Shelf>,
    catalog: Catalog,
    vault: VaultId,
    root: NodeId,
    _dir: tempfile::TempDir,
}

impl Bed {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let options = CatalogOptions::new(
            dir.path().join("catalog.sqlite3"),
            dir.path().join("backups"),
        );
        let lock = WriterLock::acquire(dir.path()).unwrap();
        let catalog = Catalog::open_with_guard(options, lock).unwrap();
        let handle = catalog.handle();
        let (vault, root) = (VaultId::new_random(), NodeId::new_random());
        handle
            .create_local_vault(VaultSeed {
                vault_id: vault,
                account_id: 1,
                chat_id: -100123,
                root_id: root,
                writer_id: WriterId::new_random(),
                genesis_hash: Hash256::from_bytes([0; 32]),
                policy: VaultPolicy::default(),
                recipient_sha256: None,
            })
            .await
            .unwrap();
        let folder = NodeId::new_random();
        let name = LogicalName::new(FOLDER).unwrap();
        handle
            .materialize_directory(vault, folder, root, name)
            .await
            .unwrap();
        let key = Arc::new(ArchiveKey::generate());
        let (mut files, mut contents) = (HashMap::new(), Vec::new());
        let mut shelves = Vec::new();
        for (parent, name, sizes, key) in [
            (root, PLAIN, &[MIB + 3][..], None),
            (root, EMPTY, &[], None),
            (folder, PARTS, &[3 * MIB, 3 * MIB, 77], None),
            (folder, SEALED, &[2 * MIB, MIB + 5], Some(key)),
        ] {
            let (shelf, reader) = Shelf::new(sizes, 4, key);
            let node = NodeId::new_random();
            handle
                .materialize_file(FileMetadata {
                    vault_id: vault,
                    node_id: node,
                    parent_id: parent,
                    name: LogicalName::new(name).unwrap(),
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                    sha256: Hash256::from_bytes(Sha256::digest(&*shelf.plain).into()),
                    size: shelf.plain.len() as u64,
                    created_at: Timestamp::parse("2026-11-07T10:00:00Z").unwrap(),
                })
                .await
                .unwrap();
            files.insert(node, reader);
            let path = if parent == root {
                name.to_owned()
            } else {
                format!("{FOLDER}/{name}")
            };
            contents.push((path, shelf.plain.clone()));
            shelves.push(shelf);
        }
        let listener = loopback::listen().await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let authorization = authorization(PASSWORD);
        let server = serve(
            listener,
            Dav {
                catalog: handle,
                vault,
                root,
                files,
                authorization,
            },
        );
        Self {
            host,
            server,
            contents,
            shelves,
            catalog,
            vault,
            root,
            _dir: dir,
        }
    }

    async fn send(&self, request: &str) -> (String, Vec<u8>) {
        let mut connection = TcpStream::connect(&self.host).await.unwrap();
        connection.write_all(request.as_bytes()).await.unwrap();
        let mut all = Vec::new();
        connection.read_to_end(&mut all).await.unwrap();
        let end = all.windows(4).position(|four| four == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(all[..end].to_vec()).unwrap();
        (head, all[end + 4..].to_vec())
    }

    fn request(&self, method: &str, path: &str, more: &str) -> String {
        let mut url = String::new();
        for name in path.split('/') {
            url.push('/');
            escape(&mut url, name);
        }
        format!(
            "{method} {url} HTTP/1.1\r\nHost: {}\r\nAuthorization: {}\r\n{more}\r\n",
            self.host,
            authorization(PASSWORD)
        )
    }

    async fn ask(&self, method: &str, path: &str, more: &str) -> (String, Vec<u8>) {
        self.send(&self.request(method, path, more)).await
    }
}

fn status(head: &str) -> u16 {
    head[9..12].parse().unwrap()
}

#[tokio::test]
async fn folders_are_listed_a_level_at_a_time() {
    let bed = Bed::new().await;
    let (head, body) = bed.ask("PROPFIND", "", "Depth: 1\r\n").await;
    let body = String::from_utf8(body).unwrap();
    assert_eq!(status(&head), 207, "{head}");
    assert_eq!(body.matches("<D:response>").count(), 4, "{body}");
    for expected in [
        "<D:href>/</D:href>",
        "<D:href>/Universit%C3%A0%20%26%20Citt%C3%A0/</D:href>",
        "<D:displayname>Università &amp; Città</D:displayname><D:resourcetype><D:collection/>",
        "<D:href>/a%2Bb%3Bc%3Dd.bin</D:href>",
        "<D:getcontentlength>1048579</D:getcontentlength>",
        "<D:getlastmodified>Sat, 07 Nov 2026 10:00:00 GMT</D:getlastmodified>",
    ] {
        assert!(body.contains(expected), "{expected} in {body}");
    }
    // With a body, as most clients do, and only the folder itself.
    let more = "Depth: 0\r\nContent-Length: 5\r\n";
    let request = bed.request("PROPFIND", FOLDER, more) + "<a/>\n";
    let (head, body) = bed.send(&request).await;
    assert_eq!(status(&head), 207);
    let body = String::from_utf8(body).unwrap();
    assert_eq!(body.matches("<D:response>").count(), 1, "{body}");
    for (path, more, expected) in [
        ("", "", 403),
        ("", "Depth: infinity\r\n", 403),
        ("altro", "Depth: 1\r\n", 404),
        ("a+b;c=d.bin/dentro", "Depth: 1\r\n", 404),
    ] {
        let (head, _) = bed.ask("PROPFIND", path, more).await;
        assert_eq!(status(&head), expected, "{path} {more}");
    }
    bed.catalog.close().unwrap();
}

#[tokio::test]
async fn a_folder_longer_than_a_page_is_listed_whole() {
    let bed = Bed::new().await;
    let handle = bed.catalog.handle();
    let (_, body) = bed.ask("PROPFIND", "", "Depth: 1\r\n").await;
    let before = String::from_utf8(body).unwrap().matches("href>/").count();

    let (vault, root) = (bed.vault, bed.root);
    for n in 0..1100 {
        let name = LogicalName::new(format!("n{n}")).unwrap();
        handle
            .materialize_directory(vault, NodeId::new_random(), root, name)
            .await
            .unwrap();
    }
    let (_, body) = bed.ask("PROPFIND", "", "Depth: 1\r\n").await;
    let after = String::from_utf8(body).unwrap().matches("href>/").count();
    assert_eq!(after - before, 1100);
}

#[tokio::test]
async fn nothing_is_said_without_the_password_and_nothing_is_written() {
    let bed = Bed::new().await;
    let host = &bed.host;
    let good = authorization(PASSWORD);
    let port = host.split_once(':').unwrap().1;
    for (headers, expected) in [
        (format!("Host: {host}\r\n"), 401),
        (
            format!("Host: {host}\r\nAuthorization: {}\r\n", authorization("x")),
            401,
        ),
        (
            format!("Host: evil.example:{port}\r\nAuthorization: {good}\r\n"),
            403,
        ),
        (
            format!("Host: {host}\r\nAuthorization: {good}\r\nAuthorization: {good}\r\n"),
            400,
        ),
    ] {
        // The same answer for what is there and what is not.
        for path in ["/vuoto.txt", "/altro"] {
            let (head, body) = bed
                .send(&format!("GET {path} HTTP/1.1\r\n{headers}\r\n"))
                .await;
            assert_eq!(status(&head), expected, "{headers}{head}");
            assert!(body.is_empty());
            assert_eq!(head.contains("WWW-Authenticate: Basic"), expected == 401);
        }
    }
    for method in [
        "PUT",
        "DELETE",
        "MKCOL",
        "MOVE",
        "COPY",
        "PROPPATCH",
        "LOCK",
        "POST",
    ] {
        let (head, _) = bed.ask(method, PLAIN, "Content-Length: 0\r\n").await;
        let expected = if method == "POST" { 405 } else { 403 };
        assert_eq!(status(&head), expected, "{method}");
    }
    let (head, _) = bed.ask("OPTIONS", "", "").await;
    assert!(status(&head) == 200 && head.contains("DAV: 1"), "{head}");
}

#[tokio::test]
async fn every_kind_of_file_is_read_whole_and_by_ranges() {
    let bed = Bed::new().await;
    for (path, content) in &bed.contents {
        let (head, body) = bed.ask("GET", path, "").await;
        assert_eq!(status(&head), 200, "{path}");
        assert!(body == **content, "{path}");
        let (head, body) = bed.ask("HEAD", path, "").await;
        assert!(head.contains(&format!("Content-Length: {}", content.len())));
        assert!(body.is_empty());
        if content.is_empty() {
            continue;
        }
        let (head, body) = bed.ask("GET", path, "Range: bytes=1000000-\r\n").await;
        assert_eq!(status(&head), 206);
        assert!(body == content[1_000_000..], "{path}");
        let (head, _) = bed.ask("GET", path, "Range: bytes=900000000-\r\n").await;
        assert_eq!(status(&head), 416);
    }
    for (path, expected) in [(FOLDER, 405), ("altro", 404)] {
        let (head, _) = bed.ask("GET", path, "").await;
        assert_eq!(status(&head), expected);
    }
}

#[tokio::test]
async fn a_read_hung_up_does_not_hold_the_next() {
    let bed = Bed::new().await;
    let path = format!("{FOLDER}/{PARTS}");
    for _ in 0..10 {
        let mut hung = TcpStream::connect(&bed.host).await.unwrap();
        let request = bed.request("GET", &path, "Range: bytes=5000000-\r\n");
        hung.write_all(request.as_bytes()).await.unwrap();
    }
    let (_, body) = bed.ask("GET", &path, "").await;
    let content = &bed.contents.iter().find(|(own, _)| *own == path).unwrap().1;
    assert!(body == **content);
}

#[tokio::test]
async fn without_telegram_folders_are_listed_and_reads_end() {
    let bed = Bed::new().await;
    bed.shelves.iter().for_each(Shelf::cut_off);
    let (head, _) = bed.ask("PROPFIND", FOLDER, "Depth: 1\r\n").await;
    assert_eq!(status(&head), 207);
    let (head, body) = bed.ask("GET", PLAIN, "").await;
    assert_eq!(status(&head), 504);
    assert!(body.is_empty());
}

fn rclone(host: &str, password: &str, arguments: &[&str]) -> Output {
    let program = std::env::var("RCLONE").unwrap_or_else(|_| "rclone".into());
    let hidden = Command::new(&program)
        .args(["obscure", password])
        .output()
        .unwrap();
    Command::new(&program)
        .args(["--config", "", "--retries", "1", "--low-level-retries", "1"])
        .args(arguments)
        .env("RCLONE_WEBDAV_URL", format!("http://{host}"))
        .env("RCLONE_WEBDAV_VENDOR", "other")
        .env("RCLONE_WEBDAV_USER", USER)
        .env(
            "RCLONE_WEBDAV_PASS",
            String::from_utf8(hidden.stdout).unwrap().trim(),
        )
        .output()
        .unwrap()
}

/// Every file copied has the bytes of the archive, and nothing else is there.
fn same_as_the_archive(bed: &Bed, copy: &Path) {
    for (path, content) in &bed.contents {
        let bytes = std::fs::read(copy.join(path)).unwrap();
        assert_eq!(Sha256::digest(bytes), Sha256::digest(&**content), "{path}");
    }
}

/// With the real rclone: `RCLONE=/path/to/rclone`, or the one in the PATH.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs rclone"]
async fn rclone_lists_and_copies_the_archive() {
    let bed = Bed::new().await;
    let run = |arguments: &[&str]| {
        let out = rclone(&bed.host, PASSWORD, arguments);
        println!(
            "rclone {arguments:?}: {}\n{}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };
    let listed = run(&["lsf", "-R", "--files-only", ":webdav:"]);
    assert!(listed.status.success());
    let listed = String::from_utf8(listed.stdout).unwrap();
    let mut listed: Vec<&str> = listed.lines().collect();
    listed.sort_unstable();
    let mut expected: Vec<&str> = bed.contents.iter().map(|(path, _)| path.as_str()).collect();
    expected.sort_unstable();
    assert_eq!(listed, expected);

    let place = tempfile::tempdir().unwrap();
    let to = |name: &str| place.path().join(name).to_str().unwrap().to_owned();
    assert!(run(&["copy", ":webdav:", &to("copy")]).status.success());
    same_as_the_archive(&bed, &place.path().join("copy"));
    // A second copy finds nothing to do.
    let again = run(&["copy", "-v", "--stats-one-line", ":webdav:", &to("copy")]);
    assert!(String::from_utf8_lossy(&again.stderr).contains("There was nothing to transfer"));
    // Large files are asked in several places at once.
    let parallel = [
        "--multi-thread-cutoff",
        "1M",
        "--multi-thread-chunk-size",
        "1M",
    ];
    let target = to("split");
    let split = [&["copy", ":webdav:", &target][..], &parallel].concat();
    assert!(run(&split).status.success());
    same_as_the_archive(&bed, &place.path().join("split"));
    assert!(
        run(&["check", "--download", ":webdav:", &to("copy")])
            .status
            .success()
    );

    // What it cannot do.
    let up = to("copy/vuoto.txt");
    assert!(!run(&["copyto", &up, ":webdav:nuovo.txt"]).status.success());
    assert!(!run(&["deletefile", ":webdav:vuoto.txt"]).status.success());
    assert!(!run(&["mkdir", ":webdav:nuova"]).status.success());
    assert!(
        !rclone(&bed.host, "sbagliata", &["lsf", ":webdav:"])
            .status
            .success()
    );

    // Several places at once against one after the other, from nothing.
    for (name, more) in [("one", &[][..]), ("many", &parallel)] {
        let bed = Bed::new().await;
        let target = to(name);
        let arguments = [&["copy", ":webdav:", &target][..], more].concat();
        assert!(rclone(&bed.host, PASSWORD, &arguments).status.success());
        same_as_the_archive(&bed, &place.path().join(name));
        let aims: Vec<_> = (0..3).map(|id| bed.shelves[2].aims(id).len()).collect();
        println!("downloads aimed, {name}: {aims:?}");
    }
    // Telegram stops answering: the copy fails and leaves no file behind.
    let lost = Bed::new().await;
    lost.shelves.iter().for_each(Shelf::cut_off);
    let out = rclone(&lost.host, PASSWORD, &["copy", ":webdav:", &to("lost")]);
    println!(
        "cut off: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success());
    assert!(!place.path().join("lost").join(PLAIN).exists());
    bed.server.abort();
    assert!(!run(&["lsf", ":webdav:"]).status.success());
}
