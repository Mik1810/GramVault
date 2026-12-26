//! On a real Cloud Files folder, registered for the test in a temporary
//! folder and removed at the end. A version's content is a letter repeated:
//! `serve` below plays the archive.
use super::*;
use crate::explorer::*;
use gramvault_domain::Hash256;
use std::sync::atomic::AtomicUsize;

const SIZE: usize = 100_000;

/// Version 3 is empty.
pub fn content(version: u8) -> Vec<u8> {
    if version == 3 {
        return Vec::new();
    }
    vec![b'a' + version; SIZE]
}

/// SHA-256 of `content(1)` and `content(2)` (this crate has no sha2).
fn sha(version: u8) -> Hash256 {
    let hex = match version {
        1 => SHA_1,
        2 => SHA_2,
        3 => SHA_3,
        _ => unreachable!(),
    };
    let mut bytes = [0u8; 32];
    for (n, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[n * 2..n * 2 + 2], 16).unwrap();
    }
    Hash256::from_bytes(bytes)
}
const SHA_1: &str = "768b54e315c41a8d1ae3a29f677bff3b327e238e98e644dc7d566442f5920f8d";
const SHA_3: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const SHA_2: &str = "c280c4324f84f4884572910d1ca3e6f04b421c6928ee4aefc5bc270ee3307f69";

fn version(n: u8) -> VersionId {
    VersionId::from_uuid(uuid::Uuid::from_u128(0x7000 + u128::from(n))).unwrap()
}

/// Downloads by all the tests together.
static FETCHES: AtomicUsize = AtomicUsize::new(0);

/// Gives the version the identity names; version 1 when it names none.
unsafe extern "system" fn serve(
    info: *const CF_CALLBACK_INFO,
    _params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = unsafe { &*info };
    let named = decode_identity(info).unwrap().content;
    let second = named.is_some_and(|(named, _)| named == version(2));
    let empty = named.is_some_and(|(_, size)| size == 0);
    let bytes = content(if empty { 3 } else { 1 + u8::from(second) });
    FETCHES.fetch_add(1, Ordering::Relaxed);
    let _ = execute_transfer(
        info.ConnectionKey,
        info.TransferKey,
        STATUS_SUCCESS,
        bytes.as_ptr() as *const c_void,
        0,
        bytes.len() as i64,
    );
}

pub struct Rig {
    pub root: Root,
    _dir: tempfile::TempDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        unsafe {
            let _ = CfDisconnectSyncRoot(self.root.key);
            let _ = CfUnregisterSyncRoot(&HSTRING::from(self.root.folder.as_os_str()));
        }
    }
}

impl Rig {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("archive");
        std::fs::create_dir(&folder).unwrap();
        let path = HSTRING::from(folder.as_os_str());
        let name = HSTRING::from("GramVault test");
        let text = HSTRING::from("1");
        let registration = CF_SYNC_REGISTRATION {
            StructSize: std::mem::size_of::<CF_SYNC_REGISTRATION>() as u32,
            ProviderName: PCWSTR(name.as_ptr()),
            ProviderVersion: PCWSTR(text.as_ptr()),
            ..Default::default()
        };
        let mut policies = CF_SYNC_POLICIES {
            StructSize: std::mem::size_of::<CF_SYNC_POLICIES>() as u32,
            InSync: CF_INSYNC_POLICY_TRACK_FILE_CREATION_TIME
                | CF_INSYNC_POLICY_TRACK_DIRECTORY_CREATION_TIME,
            ..Default::default()
        };
        policies.Hydration.Primary = CF_HYDRATION_POLICY_FULL;
        policies.Population.Primary = CF_POPULATION_POLICY_ALWAYS_FULL;
        let callbacks = [
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_FETCH_DATA,
                Callback: Some(serve),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_NONE,
                Callback: None,
            },
        ];
        let key = unsafe {
            CfRegisterSyncRoot(&path, &registration, &policies, CF_REGISTER_FLAG_NONE).unwrap();
            CfConnectSyncRoot(
                &path,
                callbacks.as_ptr(),
                None,
                CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
            )
            .unwrap()
        };
        Self {
            root: Root {
                vault: VaultId::from_uuid(uuid::Uuid::from_u128(5)).unwrap(),
                catalog: PathBuf::new(),
                folder,
                key,
                head: 1,
                snapshot: Snapshot::default(),
                watch: Watch::default(),
                waiting: BTreeSet::new(),
            },
            _dir: dir,
        }
    }

    pub fn item(&self, node: u128, name: &str, n: u8) -> Item {
        let id = |n: u128| NodeId::from_uuid(uuid::Uuid::from_u128(n)).unwrap();
        Item {
            id: id(100 + node),
            parent: id(99),
            kind: NodeKind::File,
            name: name.into(),
            path: name.into(),
            size: content(n).len() as u64,
            version: Some(version(n)),
            sha256: Some(sha(n)),
            uploaded_at: Some("2026-12-04T10:00:00Z".into()),
        }
    }

    /// The archive now has `item`, and the folder is told of the change.
    pub fn archive(&mut self, item: Item) {
        let old = self.root.snapshot.clone();
        self.root.snapshot.items.insert(item.id, item);
        let changes = mirror::diff(&old, &self.root.snapshot);
        follow_changes(&mut self.root, &changes);
    }

    /// The archive changed while the app was closed.
    fn archive_while_closed(&mut self, item: Item) {
        self.root.snapshot.items.insert(item.id, item);
        reconcile(&mut self.root, true);
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.folder.join(name)
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.path(name)).unwrap()
    }

    pub fn on_disk(&self, name: &str) -> bool {
        state(&self.path(name)).unwrap().on_disk
    }

    fn known(&self, name: &str) -> Known {
        known(&hold_to_look(&self.path(name)).unwrap()).unwrap()
    }

    fn named(&self, name: &str) -> Option<VersionId> {
        self.known(name)
            .identity
            .unwrap()
            .content
            .map(|(version, _)| version)
    }

    /// As GramVault 1.8 left it: no version in the identity.
    fn forget_version(&self, item: &Item) {
        let file = open_for_sync(&self.root.folder.join(&item.path), false).unwrap();
        let old = Identity {
            content: None,
            ..Identity::of(self.root.vault, item)
        }
        .encode();
        update(&file, &old).unwrap();
    }
}

#[test]
fn a_downloaded_file_follows_a_version_of_the_same_size() {
    let mut rig = Rig::new();
    for closed in [false, true] {
        let name = if closed { "closed.txt" } else { "open.txt" };
        let node = u128::from(closed);
        rig.archive(rig.item(node, name, 1));
        assert!(!rig.on_disk(name));
        assert_eq!(rig.read(name), content(1));
        assert!(rig.on_disk(name));
        let next = rig.item(node, name, 2);
        if closed {
            rig.archive_while_closed(next);
        } else {
            rig.archive(next);
        }
        assert!(rig.root.waiting.is_empty(), "{name}");
        assert_eq!(local_state(&rig.path(name)), Some((true, true)));
        assert!(!rig.on_disk(name), "the old content is gone");
        assert_eq!(rig.read(name), content(2));
        // Nothing left to do: the downloaded file is not given back again.
        reconcile(&mut rig.root, true);
        assert!(rig.on_disk(name) && rig.root.waiting.is_empty());
    }
}

#[test]
fn a_file_open_in_a_program_is_replaced_once_it_is_closed() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    rig.read("a.txt");
    let open = std::fs::File::open(rig.path("a.txt")).unwrap();
    rig.archive(rig.item(1, "a.txt", 2));
    catch_up(&mut rig.root);
    assert_eq!(rig.root.waiting.len(), 1);
    assert_eq!(rig.named("a.txt"), Some(version(1)), "still the old one");
    assert_eq!(rig.read("a.txt"), content(1));
    drop(open);
    // Renamed meanwhile in File Explorer: it waits for the archive to know.
    std::fs::rename(rig.path("a.txt"), rig.path("b.txt")).unwrap();
    catch_up(&mut rig.root);
    assert_eq!(rig.root.waiting.len(), 1);
    assert!(!rig.path("a.txt").exists(), "not created again");
    rig.archive(rig.item(1, "b.txt", 2));
    catch_up(&mut rig.root);
    assert!(rig.root.waiting.is_empty());
    assert_eq!(rig.read("b.txt"), content(2));
}

#[test]
fn a_file_changed_here_is_left_alone() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    rig.read("a.txt");
    let mine = vec![b'z'; SIZE];
    std::fs::write(rig.path("a.txt"), &mine).unwrap();
    assert_eq!(local_state(&rig.path("a.txt")), Some((true, false)));
    let item = rig.item(1, "a.txt", 2);
    assert!(replace(rig.root.vault, &item, &rig.path("a.txt")).is_err());
    rig.archive(item);
    catch_up(&mut rig.root);
    reconcile(&mut rig.root, true);
    catch_up(&mut rig.root);
    assert_eq!(rig.read("a.txt"), mine);
    assert_eq!(local_state(&rig.path("a.txt")), Some((true, false)));
    assert!(rig.root.waiting.is_empty(), "not read at every look");
}

#[test]
fn a_file_uploaded_from_the_folder_becomes_its_version_without_a_download() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    rig.read("a.txt");
    // Saved over the placeholder, and a new file: both uploaded as version 2.
    std::fs::write(rig.path("a.txt"), content(2)).unwrap();
    std::fs::write(rig.path("new.txt"), content(2)).unwrap();
    rig.archive(rig.item(1, "a.txt", 2));
    rig.archive(rig.item(2, "new.txt", 2));
    catch_up(&mut rig.root);
    for name in ["a.txt", "new.txt"] {
        assert_eq!(local_state(&rig.path(name)), Some((true, true)), "{name}");
        assert_eq!(rig.named(name), Some(version(2)));
        assert!(rig.on_disk(name));
    }
}

#[test]
fn the_files_of_an_earlier_gramvault_are_compared_once() {
    let mut rig = Rig::new();
    for (node, name) in ["same.txt", "old.txt", "online.txt"].iter().enumerate() {
        let item = rig.item(node as u128, name, 1);
        rig.archive(item.clone());
        if *name != "online.txt" {
            rig.read(name);
        }
        rig.forget_version(&item);
    }
    rig.root
        .snapshot
        .items
        .extend([rig.item(1, "old.txt", 2)].map(|item| (item.id, item)));
    reconcile(&mut rig.root, true);
    assert_eq!(rig.root.waiting.len(), 2, "read later, not while starting");
    catch_up(&mut rig.root);
    assert!(rig.root.waiting.is_empty());
    assert_eq!(rig.named("same.txt"), Some(version(1)));
    assert!(rig.on_disk("same.txt"), "kept, not downloaded again");
    assert_eq!(rig.named("old.txt"), Some(version(2)));
    assert_eq!(rig.read("old.txt"), content(2));
    assert_eq!(rig.named("online.txt"), Some(version(1)));
    assert!(!rig.on_disk("online.txt"), "never downloaded to compare it");
}

#[test]
fn a_file_kept_on_this_device_stays_so_with_the_new_version() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    rig.read("a.txt");
    pin(
        &open_for_sync(&rig.path("a.txt"), false).unwrap(),
        CF_PIN_STATE_PINNED,
    )
    .unwrap();
    rig.archive(rig.item(1, "a.txt", 2));
    assert!(rig.root.waiting.is_empty());
    assert_eq!(rig.known("a.txt").pin, CF_PIN_STATE_PINNED);
    assert!(!rig.on_disk("a.txt"));
    let marked = Marked::of(&rig.root.folder).keep;
    assert_eq!(marked, BTreeSet::from([rig.path("a.txt")]));
    let identity = to_keep(&rig.path("a.txt")).unwrap().unwrap();
    assert!(fill(&rig.path("a.txt"), &identity).unwrap());
    assert!(rig.on_disk("a.txt"));
    assert_eq!(rig.read("a.txt"), content(2));
}

/// As the menu of File Explorer does.
pub fn mark(path: &Path, state: CF_PIN_STATE) {
    pin(&hold_to_mark(path).unwrap(), state).unwrap();
}

fn ask_free(path: &Path) {
    mark(path, CF_PIN_STATE_UNPINNED);
}

fn asked(rig: &Rig) -> Vec<PathBuf> {
    Marked::of(&rig.root.folder).free.into_iter().collect()
}

#[test]
fn space_is_freed_once_and_only_of_what_the_archive_has() {
    let mut rig = Rig::new();
    let names = ["a.txt", "mine.txt", "old.txt", "open.txt"];
    for (node, name) in names.iter().enumerate() {
        rig.archive(rig.item(node as u128, name, 1));
        rig.read(name);
    }
    let vault = rig.root.vault;
    let try_free = |rig: &Rig, node: usize, n| {
        let item = rig.item(node as u128, names[node], n);
        free(vault, &item, &rig.path(names[node]))
    };
    // Nobody has asked for it.
    try_free(&rig, 0, 1).unwrap();
    assert!(rig.on_disk("a.txt"));
    for name in names {
        ask_free(&rig.path(name));
    }
    assert_eq!(asked(&rig), names.map(PathBuf::from));

    try_free(&rig, 0, 1).unwrap();
    assert!(!rig.on_disk("a.txt"));
    assert_eq!(local_state(&rig.path("a.txt")), Some((true, true)));
    // Opened again it is the same, and is not freed again by itself.
    assert_eq!(rig.read("a.txt"), content(1));
    assert!(rig.on_disk("a.txt") && asked(&rig).len() == 3);

    let mine = vec![b'z'; SIZE];
    std::fs::write(rig.path("mine.txt"), &mine).unwrap();
    assert!(try_free(&rig, 1, 1).is_err());
    assert_eq!(rig.read("mine.txt"), mine);

    // Not the version the archive has now.
    assert!(try_free(&rig, 2, 2).is_err());
    assert!(rig.on_disk("old.txt"));

    let open = std::fs::File::open(rig.path("open.txt")).unwrap();
    assert!(try_free(&rig, 3, 1).is_err());
    assert!(rig.on_disk("open.txt"));
    drop(open);
    try_free(&rig, 3, 1).unwrap();
    assert!(!rig.on_disk("open.txt"));
    // Asked of a file only online: it must not go away once opened.
    ask_free(&rig.path("open.txt"));
    try_free(&rig, 3, 1).unwrap();
    assert_eq!(
        asked(&rig),
        ["mine.txt", "old.txt"].map(PathBuf::from),
        "what could not be freed is tried again"
    );
}

#[test]
fn a_file_uploaded_from_the_folder_can_be_freed_and_a_folder_forgets_the_mark() {
    let mut rig = Rig::new();
    std::fs::write(rig.path("a.txt"), content(1)).unwrap();
    rig.archive(rig.item(1, "a.txt", 1));
    catch_up(&mut rig.root);
    // Then changed here, and uploaded as the next version.
    std::fs::write(rig.path("a.txt"), content(2)).unwrap();
    rig.archive(rig.item(1, "a.txt", 2));
    catch_up(&mut rig.root);
    assert_eq!(local_state(&rig.path("a.txt")), Some((true, true)));
    ask_free(&rig.path("a.txt"));
    let item = rig.item(1, "a.txt", 2);
    free(rig.root.vault, &item, &rig.path("a.txt")).unwrap();
    assert!(!rig.on_disk("a.txt"));
    assert_eq!(rig.read("a.txt"), content(2));

    std::fs::create_dir(rig.path("folder")).unwrap();
    adopt_folder(rig.root.vault, item.parent, &rig.path("folder")).unwrap();
    ask_free(&rig.path("folder"));
    assert_eq!(asked(&rig), [PathBuf::from("folder")]);
    forget_free(&rig.path("folder")).unwrap();
    assert!(asked(&rig).is_empty());
}

#[test]
fn a_new_file_in_a_folder_to_keep_is_to_keep_too() {
    let mut rig = Rig::new();
    std::fs::create_dir(rig.path("folder")).unwrap();
    let mut item = rig.item(1, "a.txt", 1);
    adopt_folder(rig.root.vault, item.parent, &rig.path("folder")).unwrap();
    mark(&rig.path("folder"), CF_PIN_STATE_PINNED);
    item.path = Path::new("folder").join("a.txt");
    rig.archive(item);
    let full = rig.path("folder").join("a.txt");
    assert_eq!(Marked::of(&rig.root.folder).keep, BTreeSet::from([full]));
}

#[test]
fn space_is_not_freed_without_a_catalog_saying_the_file_is_in_the_archive() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    rig.read("a.txt");
    ask_free(&rig.path("a.txt"));
    free_space(&rig.root, &Marked::of(&rig.root.folder).free);
    assert!(rig.on_disk("a.txt"));
    assert_eq!(asked(&rig).len(), 1, "tried again later");
}

#[test]
fn a_move_never_replaces_a_file_and_swapped_names_end_right() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    rig.archive(rig.item(2, "b.txt", 2));
    rig.read("a.txt");
    rig.read("b.txt");
    // The user's file sits where the archive moves a.txt.
    std::fs::write(rig.path("c.txt"), b"mine").unwrap();
    rig.archive(rig.item(1, "c.txt", 1));
    assert_eq!(rig.read("c.txt"), b"mine");
    std::fs::remove_file(rig.path("c.txt")).unwrap();
    rig.archive(rig.item(1, "a.txt", 1));
    // Swapped, first with one of them open: it follows once closed.
    let open = std::fs::File::open(rig.path("a.txt")).unwrap();
    let old = rig.root.snapshot.clone();
    for item in [rig.item(1, "b.txt", 1), rig.item(2, "a.txt", 2)] {
        rig.root.snapshot.items.insert(item.id, item);
    }
    let changes = mirror::diff(&old, &rig.root.snapshot);
    follow_changes(&mut rig.root, &changes);
    assert_eq!(rig.root.waiting.len(), 1);
    drop(open);
    catch_up(&mut rig.root);
    assert!(rig.root.waiting.is_empty());
    assert_eq!(rig.read("a.txt"), content(2));
    assert_eq!(rig.read("b.txt"), content(1));
}

#[test]
fn a_version_of_another_size_or_empty_and_a_read_only_file() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    for n in [3, 2, 3, 1] {
        rig.read("a.txt");
        let mut permissions = std::fs::metadata(rig.path("a.txt")).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(rig.path("a.txt"), permissions).unwrap();
        rig.archive(rig.item(1, "a.txt", n));
        assert!(rig.root.waiting.is_empty(), "version {n}");
        assert_eq!(rig.read("a.txt"), content(n));
        assert_eq!(local_state(&rig.path("a.txt")), Some((true, true)));
    }
    let gone = rig.root.snapshot.items.pop_first().unwrap().1;
    follow_changes(&mut rig.root, &[Change::Removed(gone)]);
    assert!(!rig.path("a.txt").exists());
}

#[test]
fn what_was_written_here_survives_a_deletion_in_the_archive() {
    let mut rig = Rig::new();
    let mut folder = rig.item(9, "docs", 1);
    (folder.kind, folder.version, folder.sha256, folder.size) =
        (NodeKind::Directory, None, None, 0);
    rig.archive(folder.clone());
    for (node, name) in ["docs/changed.txt", "docs/renamed.txt", "docs/online.txt"]
        .iter()
        .enumerate()
    {
        rig.archive(rig.item(node as u128, name, 1));
    }
    std::fs::write(rig.path("docs/changed.txt"), b"mine").unwrap();
    std::fs::write(rig.path("docs/new.txt"), b"mine too").unwrap();
    std::fs::rename(rig.path("docs/renamed.txt"), rig.path("docs/other.txt")).unwrap();
    rig.root.snapshot.items.clear();
    follow_changes(&mut rig.root, &[Change::Removed(folder)]);
    let mut left = Vec::new();
    walk(&rig.path("docs"), Path::new(""), &mut left);
    left.sort();
    assert_eq!(left, [Path::new("changed.txt"), Path::new("new.txt")]);
    assert_eq!(rig.read("docs/changed.txt"), b"mine");
}

#[test]
fn a_very_long_path_follows_the_archive() {
    let mut rig = Rig::new();
    let mut parent = PathBuf::new();
    for n in 0..3u8 {
        parent.push(format!("{n}").repeat(90));
        std::fs::create_dir(rig.root.folder.join(&parent)).unwrap();
    }
    // Uploaded from here: creating one so deep is up to Windows.
    let name = parent.join("a.txt");
    std::fs::write(rig.root.folder.join(&name), content(1)).unwrap();
    let mut item = rig.item(1, "a.txt", 1);
    item.path = name.clone();
    rig.archive(item.clone());
    catch_up(&mut rig.root);
    let full = rig.root.folder.join(&name);
    assert_eq!(local_state(&full), Some((true, true)));
    let mut next = rig.item(1, "b.txt", 2);
    next.path = parent.join("b.txt");
    rig.archive(next);
    assert!(rig.root.waiting.is_empty() && !full.exists());
    assert_eq!(
        std::fs::read(rig.root.folder.join(parent.join("b.txt"))).unwrap(),
        content(2)
    );
}

#[test]
fn a_rename_neither_uploads_nor_downloads() {
    let mut rig = Rig::new();
    for (node, name) in ["online.txt", "local.txt", "late.txt"].iter().enumerate() {
        rig.archive(rig.item(node as u128, name, 1));
    }
    rig.read("local.txt");
    rig.read("late.txt");
    for name in ["online.txt", "local.txt", "late.txt"] {
        std::fs::rename(rig.path(name), rig.path(&format!("new {name}"))).unwrap();
    }
    // Seen before the archive knows.
    assert_eq!(scan(&rig.root.folder).len(), 3);
    assert!(!rig.on_disk("new online.txt"), "not downloaded to look");
    // The archive has the new names, and a new version of the last file.
    for (node, name, n) in [
        (0, "new online.txt", 1),
        (1, "new local.txt", 1),
        (2, "new late.txt", 2),
    ] {
        let item = rig.item(node, name, n);
        let id = item.id;
        rig.root.snapshot.items.insert(id, item);
        let before = local_state(&rig.path(name));
        assert_eq!(before, Some((true, false)), "Windows drops the mark");
        let copies = rig.path("copies");
        assert!(version_command(&mut rig.root, id, Path::new(name), &copies).is_none());
        assert_eq!(local_state(&rig.path(name)), Some((true, true)));
        assert_eq!(rig.named(name), Some(version(n)));
    }
    assert!(!rig.on_disk("new online.txt"), "not downloaded");
    assert!(rig.on_disk("new local.txt"));
    assert_eq!(rig.read("new late.txt"), content(2));
}

#[test]
fn a_file_replaced_by_one_with_the_same_dates_is_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (dir.path().join("1"), dir.path().join("2"));
    std::fs::write(&one, b"abc").unwrap();
    let look = || stamp(&hold_to_look(&one).unwrap()).unwrap();
    let before = look();
    assert_eq!(look(), before);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&two, b"xyz").unwrap();
    let time = std::fs::metadata(&one).unwrap().modified().unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&two).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    std::fs::rename(&two, &one).unwrap();
    assert_ne!(look(), before);
}

#[test]
fn a_file_made_shorter_is_a_change() {
    let mut rig = Rig::new();
    rig.archive(rig.item(1, "a.txt", 1));
    rig.read("a.txt");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(rig.path("a.txt"))
        .unwrap();
    file.set_len(10).unwrap();
    drop(file);
    let item = rig.item(1, "a.txt", 2);
    let full = rig.path("a.txt");
    assert_eq!(settle(rig.root.vault, &item, &full, true), Settled::Changed);
    assert!(written_here(rig.root.vault, item.id, &full));
    let copies = rig.root.folder.parent().unwrap().join("copies");
    let command = version_command(&mut rig.root, item.id, Path::new("a.txt"), &copies);
    assert!(matches!(command, Some(Command::UploadVersion { .. })));
    assert_eq!(rig.read("a.txt"), content(1)[..10]);
}

#[test]
#[ignore = "a measure, not a check"]
fn time_to_check_many_files() {
    let mut rig = Rig::new();
    for node in 0..2000 {
        let item = rig.item(node, &format!("{node}.txt"), 1);
        rig.root.snapshot.items.insert(item.id, item);
    }
    for step in ["create", "check"] {
        let start = Instant::now();
        reconcile(&mut rig.root, true);
        println!("{step}: {:?}", start.elapsed());
    }
}
