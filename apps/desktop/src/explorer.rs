//! The archives as folders in File Explorer (#52), Windows only: one Cloud
//! Files sync root per archive under `%USERPROFILE%\GramVault`, grouped under
//! one GramVault entry, with placeholders that follow the catalog and are
//! filled from Telegram when opened. Renames, moves and deletions made in
//! File Explorer become commands for the archive open in the window (phase
//! 2); in the other archives they are refused. What to show, what to
//! download and what a change means comes from `gramvault_app::mirror`; this
//! module only speaks to Windows. See docs/EXPLORER_INTEGRATION.md.
mod keeping;
pub mod pane;
mod placeholder;

use gramvault_app::driver::Command;
use gramvault_app::folders::paths::NameMapper;
use gramvault_app::mirror::{
    self, Change, Decision, EditQueue, Found, HydrationError, HydrationEvent, Hydrations, Item,
    Snapshot, Upload, Watch,
};
use gramvault_catalog::CatalogReader;
use gramvault_domain::{NodeId, NodeKind, VaultId};
use keeping::Keeping;
use placeholder::{Identity, Settled, adopt_folder, settle};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Storage::Provider::*;
use windows::Storage::StorageFolder;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::CloudFilters::*;
use windows::Win32::Storage::FileSystem::*;
use windows::core::{HSTRING, PCWSTR, PWSTR};

const PROVIDER: &str = "GramVault";
/// Bytes handed to Windows per transfer.
const CHUNK: usize = 4 * 1024 * 1024;
/// How often the catalogs are looked at for changes.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// Progress is reported at least this often: Windows cancels a request after
/// 60 s without news.
const HEARTBEAT: Duration = Duration::from_secs(5);

/// Where FETCH_DATA callbacks, on Windows' threads, send their requests.
static HYDRATIONS: Mutex<Option<Hydrations>> = Mutex::new(None);

/// How changes made in File Explorer reach the archive (phase 2): a command
/// sent to the driver, as the window does, and the archive it can write,
/// the one open in the window. The others stay read-only.
pub struct Edits {
    /// True when the driver accepted the command.
    pub submit: Box<dyn Fn(Command) -> bool + Send + Sync>,
    /// The archive open in the window, when it can be written.
    pub open_vault: Box<dyn Fn() -> Option<VaultId> + Send + Sync>,
    /// True when the driver runs no command.
    pub idle: Box<dyn Fn() -> bool + Send + Sync>,
}

static EDITS: Mutex<Option<Arc<Edits>>> = Mutex::new(None);

/// Changes from File Explorer waiting for their burst to settle.
static QUEUE: Mutex<EditQueue> = Mutex::new(EditQueue::new());

/// Archives changed from File Explorer, and when: compared again with the
/// catalog once the driver is idle.
static EDITED: Mutex<BTreeMap<VaultId, Instant>> = Mutex::new(BTreeMap::new());

/// Least wait after a change from File Explorer before comparing again.
const RECHECK: Duration = Duration::from_secs(3);

/// The latest tree of every folder, for the callbacks: folder, archive, tree.
static TREES: Mutex<Vec<(PathBuf, VaultId, Arc<Snapshot>)>> = Mutex::new(Vec::new());

fn publish_tree(folder: &Path, vault: VaultId, snapshot: &Snapshot) {
    if let Ok(mut trees) = TREES.lock() {
        trees.retain(|(known, _, _)| known != folder);
        trees.push((folder.to_owned(), vault, Arc::new(snapshot.clone())));
    }
}

/// The File Explorer folders: on or off, and the thread that keeps them.
#[derive(Default)]
pub struct Explorer {
    running: Mutex<Option<Running>>,
}

struct Running {
    stop: Arc<AtomicBool>,
    unregister: Arc<AtomicBool>,
    /// Signalled when the thread has finished.
    done: std::sync::mpsc::Receiver<()>,
    thread: JoinHandle<()>,
}

/// Longest wait for the thread when stopping: exiting the app or turning the
/// setting off must never hang on Windows.
const STOP_WAIT: Duration = Duration::from_secs(5);

impl Explorer {
    pub fn is_on(&self) -> bool {
        self.running
            .lock()
            .map(|running| running.is_some())
            .unwrap_or(false)
    }

    /// Registers and fills a folder for every local archive of `account`,
    /// then keeps them in step with the catalogs until stopped.
    pub fn start(
        &self,
        data_root: PathBuf,
        account: i64,
        hydrations: Hydrations,
        edits: Edits,
    ) -> Result<(), String> {
        let mut running = self
            .running
            .lock()
            .map_err(|_| "explorer state poisoned".to_owned())?;
        if running.is_some() {
            return Ok(());
        }
        let base = home()?.join(PROVIDER);
        std::fs::create_dir_all(&base).map_err(|error| error.to_string())?;
        let sid = user_sid()?;
        *HYDRATIONS
            .lock()
            .map_err(|_| "explorer state poisoned".to_owned())? = Some(hydrations);
        *EDITS
            .lock()
            .map_err(|_| "explorer state poisoned".to_owned())? = Some(Arc::new(edits));
        let stop = Arc::new(AtomicBool::new(false));
        let unregister = Arc::new(AtomicBool::new(false));
        let (thread_stop, thread_unregister) = (stop.clone(), unregister.clone());
        let (finished, done) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("gramvault-explorer".into())
            .spawn(move || {
                keep(
                    data_root,
                    account,
                    base,
                    sid,
                    thread_stop,
                    thread_unregister,
                );
                let _ = finished.send(());
            })
            .map_err(|error| error.to_string())?;
        *running = Some(Running {
            stop,
            unregister,
            done,
            thread,
        });
        Ok(())
    }

    /// Stops following the catalogs. With `unregister` the folders also leave
    /// File Explorer (the setting turned off); without it (the app closing)
    /// they stay, and files already downloaded keep opening.
    pub fn stop(&self, unregister: bool) {
        let Some(running) = self
            .running
            .lock()
            .ok()
            .and_then(|mut running| running.take())
        else {
            return;
        };
        running.unregister.store(unregister, Ordering::Relaxed);
        running.stop.store(true, Ordering::Relaxed);
        // Joined only once it has finished; otherwise left behind, and the
        // process exit ends it.
        if running.done.recv_timeout(STOP_WAIT).is_ok() {
            let _ = running.thread.join();
        }
        if let Ok(mut hydrations) = HYDRATIONS.lock() {
            *hydrations = None;
        }
        if let Ok(mut edits) = EDITS.lock() {
            *edits = None;
        }
        if let Ok(mut trees) = TREES.lock() {
            trees.clear();
        }
        if let Ok(mut queue) = QUEUE.lock() {
            *queue = EditQueue::new();
        }
        if let Ok(mut edited) = EDITED.lock() {
            edited.clear();
        }
    }
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| "no user profile folder".to_owned())
}

/// The string SID of the user running the app: part of each sync root ID.
fn user_sid() -> Result<String, String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|error| error.to_string())?;
        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        let mut buffer = vec![0u8; size as usize];
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut c_void),
            size,
            &mut size,
        );
        let _ = CloseHandle(token);
        read.map_err(|error| error.to_string())?;
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).map_err(|error| error.to_string())?;
        let sid = text.to_string().map_err(|error| error.to_string());
        let _ = LocalFree(Some(HLOCAL(text.0 as *mut c_void)));
        sid
    }
}

/// GramVault is being uninstalled (the MSI runs `gramvault.exe
/// --uninstall-cleanup` as the user): the archive folders leave File Explorer
/// and the navigation pane package goes away. The files already in
/// `%USERPROFILE%\GramVault` stay: some may not be uploaded yet.
pub fn uninstall_cleanup_user() {
    let ours = user_sid().map(|sid| format!("{PROVIDER}!{sid}!"));
    if let (Ok(prefix), Ok(roots)) = (ours, StorageProviderSyncRootManager::GetCurrentSyncRoots()) {
        for info in roots {
            if let Ok(id) = info.Id()
                && id.to_string().starts_with(&prefix)
            {
                let _ = StorageProviderSyncRootManager::Unregister(&id);
            }
        }
    }
    pane::remove_package_for_uninstall();
}

fn root_id(sid: &str, vault: VaultId) -> HSTRING {
    HSTRING::from(format!("{PROVIDER}!{sid}!{}", vault.as_uuid().simple()))
}

/// One archive's folder while the app runs.
struct Root {
    vault: VaultId,
    catalog: PathBuf,
    folder: PathBuf,
    key: CF_CONNECTION_KEY,
    head: u64,
    snapshot: Snapshot,
    /// Files added or changed in the folder, waiting to settle.
    watch: Watch,
    /// Files that may not hold the archive's version yet: their content must
    /// be read, or they were open. Tried again at every look (#119).
    waiting: BTreeSet<NodeId>,
}

fn keep(
    data_root: PathBuf,
    account: i64,
    base: PathBuf,
    sid: String,
    stop: Arc<AtomicBool>,
    unregister: Arc<AtomicBool>,
) {
    let mut roots: HashMap<VaultId, Root> = HashMap::new();
    let mut keeping = Keeping::new(stop.clone());
    let copies = mirror::upload_copies(&data_root, account);
    mirror::clean_upload_copies(&copies);
    mirror::clean_upload_copies(&mirror::hydration_folder(&data_root, account));
    while !stop.load(Ordering::Relaxed) {
        match mirror::archives(&data_root, account) {
            Ok(archives) => {
                // Folder names: valid for Windows and unique among archives.
                let mut names = NameMapper::new();
                let mut to_keep = BTreeSet::new();
                for archive in &archives {
                    let name = names.assign(&(), &archive.name);
                    match roots.get_mut(&archive.vault) {
                        Some(root) => {
                            refresh(root);
                            if recheck_due(root.vault) {
                                reconcile(root, false);
                            }
                            catch_up(root);
                            let marked = Marked::of(&root.folder);
                            free_space(root, &marked.free);
                            to_keep.extend(marked.keep);
                            if writable(root.vault) {
                                upload_local(root, &copies);
                            }
                        }
                        None => match open_root(&base.join(&name), &sid, archive) {
                            Ok(root) => {
                                roots.insert(archive.vault, root);
                            }
                            Err(error) => eprintln!("gramvault explorer: {name}: {error}"),
                        },
                    }
                }
                let hydrations = HYDRATIONS.lock().ok().and_then(|queue| queue.clone());
                keeping.look(&to_keep, hydrations);
                roots.retain(|vault, root| {
                    let keep = archives.iter().any(|archive| archive.vault == *vault);
                    if !keep {
                        close_root(root, &sid, true);
                    }
                    keep
                });
            }
            Err(error) => eprintln!("gramvault explorer: archives: {error}"),
        }
        let start = Instant::now();
        while start.elapsed() < LOOK_EVERY && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
            flush_edits();
        }
    }
    keeping.close();
    // Closing the app: nothing to do, the process exit disconnects the folders
    // and they stay registered. Disconnecting by hand there could wait on
    // Windows and hold the exit. Turning the setting off: disconnect and
    // unregister.
    if unregister.load(Ordering::Relaxed) {
        for root in roots.values() {
            close_root(root, &sid, true);
        }
    }
}

fn read_snapshot(catalog: &Path, vault: VaultId) -> Result<(u64, Snapshot), String> {
    let reader = CatalogReader::open(catalog).map_err(|error| error.to_string())?;
    let head = reader
        .vault(vault)
        .map_err(|error| error.to_string())?
        .head_seq;
    Ok((
        head,
        Snapshot::read(&reader, vault).map_err(|error| error.to_string())?,
    ))
}

fn open_root(folder: &Path, sid: &str, archive: &mirror::Archive) -> Result<Root, String> {
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    register(folder, sid, archive)?;
    let callbacks = [
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_FETCH_DATA,
            Callback: Some(on_fetch),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_NOTIFY_DELETE,
            Callback: Some(on_delete),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_NOTIFY_RENAME,
            Callback: Some(on_rename),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_NONE,
            Callback: None,
        },
    ];
    let key = unsafe {
        CfConnectSyncRoot(
            &HSTRING::from(folder.as_os_str()),
            callbacks.as_ptr(),
            None,
            CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
        )
    }
    .map_err(|error| format!("connect: {error}"))?;
    let (head, snapshot) = read_snapshot(&archive.catalog, archive.vault)?;
    let mut root = Root {
        vault: archive.vault,
        catalog: archive.catalog.clone(),
        folder: folder.to_owned(),
        key,
        head,
        snapshot,
        watch: Watch::default(),
        waiting: BTreeSet::new(),
    };
    publish_tree(&root.folder, root.vault, &root.snapshot);
    reconcile(&mut root, true);
    // Caught up with the catalog: without this File Explorer shows the
    // archive folder as syncing forever.
    let _ = set_in_sync(&root.folder, true);
    unsafe {
        let _ = CfUpdateSyncProviderStatus(root.key, CF_PROVIDER_STATUS_IDLE);
    }
    Ok(root)
}

fn register(folder: &Path, sid: &str, archive: &mirror::Archive) -> Result<(), String> {
    let error = |error: windows::core::Error| format!("register: {error}");
    let info = StorageProviderSyncRootInfo::new().map_err(error)?;
    info.SetId(&root_id(sid, archive.vault)).map_err(error)?;
    let path = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(folder.as_os_str()))
        .and_then(|operation| operation.join())
        .map_err(error)?;
    info.SetPath(&path).map_err(error)?;
    info.SetDisplayNameResource(&HSTRING::from(archive.name.as_str()))
        .map_err(error)?;
    let icon = std::env::current_exe()
        .map(|exe| format!("{},0", exe.display()))
        .unwrap_or_default();
    info.SetIconResource(&HSTRING::from(icon)).map_err(error)?;
    info.SetHydrationPolicy(StorageProviderHydrationPolicy::Full)
        .map_err(error)?;
    info.SetHydrationPolicyModifier(StorageProviderHydrationPolicyModifier::None)
        .map_err(error)?;
    info.SetPopulationPolicy(StorageProviderPopulationPolicy::AlwaysFull)
        .map_err(error)?;
    info.SetInSyncPolicy(
        StorageProviderInSyncPolicy::FileCreationTime
            | StorageProviderInSyncPolicy::DirectoryCreationTime,
    )
    .map_err(error)?;
    info.SetHardlinkPolicy(StorageProviderHardlinkPolicy::None)
        .map_err(error)?;
    // Every archive listed under one GramVault entry (solution A).
    info.SetShowSiblingsAsGroup(true).map_err(error)?;
    info.SetVersion(&HSTRING::from(env!("CARGO_PKG_VERSION")))
        .map_err(error)?;
    let writer = DataWriter::new().map_err(error)?;
    writer
        .WriteString(&HSTRING::from(archive.vault.as_uuid().simple().to_string()))
        .map_err(error)?;
    info.SetContext(&writer.DetachBuffer().map_err(error)?)
        .map_err(error)?;
    StorageProviderSyncRootManager::Register(&info).map_err(error)
}

fn close_root(root: &Root, sid: &str, unregister: bool) {
    unsafe {
        let _ = CfDisconnectSyncRoot(root.key);
    }
    if unregister {
        let _ = StorageProviderSyncRootManager::Unregister(&root_id(sid, root.vault));
    }
}

/// Follows the catalog: on a new head, applies the differences; on any
/// failure, falls back to comparing the folder with the catalog.
fn refresh(root: &mut Root) {
    let Ok((head, snapshot)) = read_snapshot(&root.catalog, root.vault) else {
        return;
    };
    if head == root.head {
        return;
    }
    let changes = mirror::diff(&root.snapshot, &snapshot);
    root.snapshot = snapshot;
    root.head = head;
    publish_tree(&root.folder, root.vault, &root.snapshot);
    follow_changes(root, &changes);
}

fn follow_changes(root: &mut Root, changes: &[Change]) {
    let (mut failed, mut in_the_way) = (false, false);
    for change in changes {
        if apply(root, change).is_err() {
            // A change made in File Explorer is already on disk: applying it
            // again fails, and the comparison finds nothing to do. A move
            // still to be made found its place taken: whole folders may have
            // swapped names, and every file must be asked.
            failed = true;
            in_the_way |= matches!(change, Change::Moved { from, .. }
                if local_state(&root.folder.join(from)).is_some());
        }
    }
    if failed {
        reconcile(root, in_the_way);
    }
}

fn apply(root: &mut Root, change: &Change) -> std::io::Result<()> {
    match change {
        Change::Removed(item) => remove(root, item),
        Change::Moved { from, item } => {
            let full = root.folder.join(&item.path);
            placeholder::rename(&root.folder.join(from), &full)?;
            // A rename drops the "in sync" mark.
            match item.kind {
                NodeKind::Directory => set_in_sync(&full, true)?,
                NodeKind::File => follow(root, item),
            }
            Ok(())
        }
        Change::Added(item) => create(root.vault, &root.folder.join(&item.path), item),
        Change::Updated(item) => {
            if local_state(&root.folder.join(&item.path)).is_none() {
                return create(root.vault, &root.folder.join(&item.path), item);
            }
            follow(root, item);
            Ok(())
        }
    }
}

/// Makes the item's file hold the archive's version now or, when that is not
/// possible yet, at one of the next looks.
fn follow(root: &mut Root, item: &Item) {
    match settle(root.vault, item, &root.folder.join(&item.path), false) {
        Settled::Done | Settled::Changed => root.waiting.remove(&item.id),
        Settled::Waiting => root.waiting.insert(item.id),
    };
}

/// Longest time a look spends reading files left waiting (one more file may
/// go past it): changes from File Explorer are sent by the same thread.
const CATCH_UP: Duration = Duration::from_secs(2);

/// Tries again the files left waiting. One not found stays: a rename made in
/// File Explorer may still be on its way to the archive.
fn catch_up(root: &mut Root) {
    let start = Instant::now();
    for node in root.waiting.clone() {
        if start.elapsed() > CATCH_UP {
            return;
        }
        let settled = match root.snapshot.items.get(&node) {
            Some(item) => settle(root.vault, item, &root.folder.join(&item.path), true),
            None => Settled::Done,
        };
        if settled != Settled::Waiting {
            root.waiting.remove(&node);
        }
    }
}

/// "Free up space" in File Explorer only marks the files: removing their
/// content is left to us. One open, changed or not known yet is tried at the
/// next looks, as what does not fit in the time of one.
fn free_space(root: &Root, asked: &BTreeSet<PathBuf>) {
    if asked.is_empty() {
        return;
    }
    let Ok(reader) = CatalogReader::open(&root.catalog) else {
        return;
    };
    let start = Instant::now();
    for item in root.snapshot.items.values() {
        if !asked.contains(&item.path) {
            continue;
        }
        if start.elapsed() > CATCH_UP {
            return;
        }
        let full = root.folder.join(&item.path);
        let _ = match item.version {
            None => placeholder::forget_free(&full),
            // Of the version the file is checked against.
            Some(version) => match reader.version_content(root.vault, item.id, version) {
                Ok(content) if content.usable() => placeholder::free(root.vault, item, &full),
                // What is here may be the only copy left.
                Ok(_) => placeholder::forget_free(&full),
                Err(_) => continue,
            },
        };
    }
}

/// What the menu of File Explorer marked in a folder. Windows only marks:
/// the rest is left to us.
#[derive(Default)]
struct Marked {
    /// "Free up space": files and folders, below the archive's folder.
    free: BTreeSet<PathBuf>,
    /// "Always keep on this device": files not all here yet, in full.
    keep: BTreeSet<PathBuf>,
}

impl Marked {
    fn of(folder: &Path) -> Self {
        let mut marked = Self::default();
        marked.read(folder, Path::new(""));
        marked
    }

    /// From the folder listing, without following links to elsewhere.
    fn read(&mut self, folder: &Path, relative: &Path) {
        /// Of the reparse tags that stand for another place (winnt.h).
        const NAME_SURROGATE: u32 = 0x2000_0000;
        let mut folders = Vec::new();
        find(&folder.join(relative).join("*"), |data| {
            let Some(name) = file_name(data) else {
                return;
            };
            let has = |flag: FILE_FLAGS_AND_ATTRIBUTES| data.dwFileAttributes & flag.0 != 0;
            if has(FILE_ATTRIBUTE_REPARSE_POINT) && data.dwReserved0 & NAME_SURROGATE != 0 {
                return;
            }
            let path = relative.join(name);
            let directory = has(FILE_ATTRIBUTE_DIRECTORY);
            if directory {
                folders.push(path.clone());
            }
            if !placeholder_flags(data).0 {
                return;
            }
            if has(FILE_ATTRIBUTE_PINNED) {
                if !directory && has(FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) {
                    self.keep.insert(folder.join(path));
                }
            } else if has(FILE_ATTRIBUTE_UNPINNED) {
                self.free.insert(path);
            }
        });
        for path in folders {
            self.read(folder, &path);
        }
    }
}

/// Deletes what the archive no longer has, never what was written or added
/// here: that stays, and with it the folders around it.
fn remove(root: &Root, item: &Item) -> std::io::Result<()> {
    let full = root.folder.join(&item.path);
    if item.kind == NodeKind::File {
        return placeholder::discard(Some(item.id), &full);
    }
    if !matches!(local_state(&full), Some((true, _))) {
        return Ok(());
    }
    let mut inside = Vec::new();
    walk(&full, Path::new(""), &mut inside);
    let mut result = Ok(());
    for path in &inside {
        let path = full.join(path);
        if path.is_dir() {
            if matches!(local_state(&path), Some((true, _))) {
                let _ = std::fs::remove_dir(&path);
            }
        } else {
            result = result.and(placeholder::discard(None, &path));
        }
    }
    let _ = std::fs::remove_dir(&full);
    result
}

/// Makes the folder match the catalog without trusting what happened while
/// the app was closed: creates missing placeholders, replaces unchanged ones
/// of another version, removes unchanged ones the catalog no longer has, and
/// makes a file already holding an item's exact content (just uploaded from
/// this folder) its placeholder. A changed placeholder or another file of
/// the user's is never removed. Only `thorough` asks every placeholder in
/// sync which version it holds: slow with many files, and a file moved or
/// written since the last time is no longer in sync.
fn reconcile(root: &mut Root, thorough: bool) {
    let expected: HashMap<PathBuf, &Item> = root
        .snapshot
        .items
        .values()
        .map(|item| (item.path.clone(), item))
        .collect();
    let mut found = Vec::new();
    walk(&root.folder, Path::new(""), &mut found);
    found.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for relative in &found {
        let full = root.folder.join(relative);
        if !expected.contains_key(relative) && local_state(&full) == Some((true, true)) {
            let _ = if full.is_dir() {
                std::fs::remove_dir(&full)
            } else {
                placeholder::discard(None, &full)
            };
        }
    }
    let mut items: Vec<Item> = root.snapshot.items.values().cloned().collect();
    items.sort_by_key(|item| item.path.components().count());
    for item in &items {
        let full = root.folder.join(&item.path);
        let directory = item.kind == NodeKind::Directory;
        match std::fs::symlink_metadata(&full) {
            Err(_) => {
                let _ = create(root.vault, &full, item);
            }
            Ok(metadata) if metadata.is_dir() != directory => {}
            Ok(metadata) if !directory => {
                if thorough
                    || metadata.len() != item.size
                    || local_state(&full) != Some((true, true))
                {
                    follow(root, item);
                }
            }
            Ok(_) => {
                let _ = match local_state(&full) {
                    Some((false, _)) => adopt_folder(root.vault, item.id, &full),
                    Some((true, false)) => set_in_sync(&full, true),
                    _ => Ok(()),
                };
            }
        }
    }
}

/// Whether the entry at `path` is a placeholder and, if so, still in sync;
/// None when nothing is there. Read from the folder listing: nothing is
/// opened or downloaded.
fn local_state(path: &Path) -> Option<(bool, bool)> {
    let mut state = None;
    find(path, |data| state = Some(placeholder_flags(data)));
    state
}

fn placeholder_flags(data: &WIN32_FIND_DATAW) -> (bool, bool) {
    let state =
        unsafe { CfGetPlaceholderStateFromAttributeTag(data.dwFileAttributes, data.dwReserved0) };
    (
        state.0 & CF_PLACEHOLDER_STATE_PLACEHOLDER.0 != 0,
        state.0 & CF_PLACEHOLDER_STATE_IN_SYNC.0 != 0,
    )
}

/// A path as Windows functions take it: those longer than 260 characters need
/// a prefix, which `std` adds by itself.
fn api_path(path: &Path) -> HSTRING {
    let text = path.as_os_str();
    if text.len() < 240 || !path.is_absolute() || text.as_encoded_bytes().starts_with(br"\\") {
        return HSTRING::from(text);
    }
    let mut long = std::ffi::OsString::from(r"\\?\");
    long.push(text);
    HSTRING::from(long.as_os_str())
}

/// Calls `each` for every entry matching `pattern` (a path, or a folder
/// followed by `*`).
fn find(pattern: &Path, mut each: impl FnMut(&WIN32_FIND_DATAW)) {
    let mut data = WIN32_FIND_DATAW::default();
    let Ok(handle) = (unsafe { FindFirstFileW(&api_path(pattern), &mut data) }) else {
        return;
    };
    loop {
        each(&data);
        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindClose(handle);
    }
}

/// Every entry below the folder, with what tells the user's files from the
/// placeholders, for `Watch`.
fn scan(folder: &Path) -> Vec<Found> {
    let mut found = Vec::new();
    scan_into(folder, Path::new(""), &mut found);
    // A folder changes while anything inside does.
    let mut inside: HashMap<PathBuf, (u64, u64, bool)> = HashMap::new();
    for entry in found.iter().filter(|entry| entry.kind == NodeKind::File) {
        for ancestor in entry.path.ancestors().skip(1) {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            let slot = inside.entry(ancestor.to_owned()).or_default();
            slot.0 += entry.signature.0 + 1;
            slot.1 = slot.1.max(entry.signature.1);
            slot.2 |= entry.busy;
        }
    }
    for entry in found
        .iter_mut()
        .filter(|entry| entry.kind == NodeKind::Directory)
    {
        if let Some(&(size, time, busy)) = inside.get(&entry.path) {
            entry.signature = (size, entry.signature.1.max(time));
            entry.busy = busy;
        }
    }
    found
}

/// The name of an entry; None for the folder itself and the one above.
fn file_name(data: &WIN32_FIND_DATAW) -> Option<std::ffi::OsString> {
    use std::os::windows::ffi::OsStringExt;
    let length = data
        .cFileName
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(data.cFileName.len());
    let name = std::ffi::OsString::from_wide(&data.cFileName[..length]);
    (name != "." && name != "..").then_some(name)
}

fn scan_into(folder: &Path, relative: &Path, found: &mut Vec<Found>) {
    let mut folders = Vec::new();
    find(&folder.join(relative).join("*"), |data| {
        let Some(name) = file_name(data) else {
            return;
        };
        let path = relative.join(name);
        let directory = data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        let (placeholder, in_sync) = placeholder_flags(data);
        let hidden =
            data.dwFileAttributes & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0;
        let size = (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow);
        let time = (u64::from(data.ftLastWriteTime.dwHighDateTime) << 32)
            | u64::from(data.ftLastWriteTime.dwLowDateTime);
        // Opening a file only online to look at it would download it.
        let online =
            placeholder && data.dwFileAttributes & FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 != 0;
        let busy = !directory
            && !hidden
            && (!placeholder || !in_sync)
            && !online
            && in_use(&folder.join(&path));
        if directory {
            folders.push(path.clone());
        }
        found.push(Found {
            path,
            kind: if directory {
                NodeKind::Directory
            } else {
                NodeKind::File
            },
            placeholder,
            in_sync,
            hidden,
            busy,
            signature: (size, time),
        });
    });
    for path in folders {
        scan_into(folder, &path, found);
    }
}

/// True while another application holds the file open for writing (a copy
/// in progress, a document being edited), or it cannot be read.
fn in_use(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
        .is_err()
}

fn open_for_sync(path: &Path, directory: bool) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options
        .access_mode(FILE_WRITE_DATA.0 | FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);
    if directory {
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0);
    }
    options.open(path)
}

fn set_in_sync(path: &Path, directory: bool) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    let file = open_for_sync(path, directory)?;
    unsafe {
        CfSetInSyncState(
            HANDLE(file.as_raw_handle()),
            CF_IN_SYNC_STATE_IN_SYNC,
            CF_SET_IN_SYNC_FLAG_NONE,
            None,
        )
    }
    .map_err(std::io::Error::other)
}

/// True when File Explorer may change this archive: it is open in the
/// window and can be written.
fn writable(vault: VaultId) -> bool {
    EDITS
        .lock()
        .ok()
        .and_then(|edits| edits.clone())
        .is_some_and(|edits| (edits.open_vault)() == Some(vault))
}

/// Uploads what was added or changed in the folder once it settled: new
/// files and folders as a drop on the window, changed files as new
/// versions. A changed placeholder is uploaded from a copy (the upload
/// refuses reparse points).
fn upload_local(root: &mut Root, copies: &Path) {
    let found = scan(&root.folder);
    let uploads = root.watch.look(&root.snapshot, &found);
    if uploads.is_empty() {
        return;
    }
    let Some(edits) = EDITS.lock().ok().and_then(|edits| edits.clone()) else {
        return;
    };
    for upload in uploads {
        let commands = match upload {
            Upload::New { parent, paths } => paths
                .chunks(500)
                .map(|chunk| Command::ImportPaths {
                    paths: chunk.iter().map(|path| root.folder.join(path)).collect(),
                    parent: Some(parent),
                })
                .collect(),
            Upload::Version { node, path } => version_command(root, node, &path, copies)
                .into_iter()
                .collect::<Vec<_>>(),
        };
        for command in commands {
            if !(edits.submit)(command) {
                eprintln!("gramvault explorer: an upload from File Explorer was not accepted");
            }
        }
        if let Ok(mut edited) = EDITED.lock() {
            edited.insert(root.vault, Instant::now());
        }
    }
}

fn version_command(root: &mut Root, node: NodeId, path: &Path, copies: &Path) -> Option<Command> {
    let item = root.snapshot.items.get(&node)?.clone();
    let full = root.folder.join(path);
    // Only renamed, or the same bytes as the archive's: nothing to upload.
    match settle(root.vault, &item, &full, true) {
        Settled::Done => return None,
        Settled::Changed => {}
        // Open in a program that only reads it.
        Settled::Waiting => {
            if !placeholder::written_here(root.vault, node, &full)
                || item
                    .sha256
                    .is_some_and(|sha256| mirror::same_content(&full, item.size, sha256))
            {
                root.waiting.insert(node);
                return None;
            }
        }
    }
    let source = if local_state(&full).is_some_and(|(placeholder, _)| placeholder) {
        std::fs::create_dir_all(copies).ok()?;
        let copy = copies.join(format!("{}.upload", uuid::Uuid::new_v4().simple()));
        std::fs::copy(&full, &copy).ok()?;
        copy
    } else {
        full
    };
    Some(Command::UploadVersion { node, source })
}

fn walk(base: &Path, relative: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(base.join(relative)) else {
        return;
    };
    for entry in entries.flatten() {
        let path = relative.join(entry.file_name());
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            walk(base, &path, found);
        }
        found.push(path);
    }
}

/// Creates the item's placeholder at `full`, only online.
fn create(vault: VaultId, full: &Path, item: &Item) -> std::io::Result<()> {
    let parent = full.parent().unwrap_or(Path::new(""));
    let name: Vec<u16> = full
        .file_name()
        .map(|name| {
            name.to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect()
        })
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    let identity = Identity::of(vault, item).encode();
    let time = filetime(item.uploaded_at.as_deref());
    let directory = item.kind == NodeKind::Directory;
    let mut info = CF_PLACEHOLDER_CREATE_INFO {
        RelativeFileName: PCWSTR(name.as_ptr()),
        FsMetadata: CF_FS_METADATA {
            BasicInfo: FILE_BASIC_INFO {
                CreationTime: time,
                LastAccessTime: time,
                LastWriteTime: time,
                ChangeTime: time,
                FileAttributes: if directory {
                    FILE_ATTRIBUTE_DIRECTORY.0
                } else {
                    FILE_ATTRIBUTE_NORMAL.0
                },
            },
            FileSize: if directory { 0 } else { item.size as i64 },
        },
        FileIdentity: identity.as_ptr() as *const c_void,
        FileIdentityLength: identity.len() as u32,
        Flags: if directory {
            CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC
                | CF_PLACEHOLDER_CREATE_FLAG_DISABLE_ON_DEMAND_POPULATION
        } else {
            CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC
        },
        ..Default::default()
    };
    unsafe {
        CfCreatePlaceholders(
            &HSTRING::from(parent.as_os_str()),
            std::slice::from_mut(&mut info),
            CF_CREATE_FLAG_NONE,
            None,
        )
    }
    .map_err(std::io::Error::other)?;
    info.Result.ok().map_err(std::io::Error::other)
}

/// "2026-12-04T10:00:00Z" (fractions ignored) as a Windows FILETIME; now
/// when missing or unreadable.
fn filetime(text: Option<&str>) -> i64 {
    let parsed = text.and_then(|text| {
        let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
        let (y, m, d) = (number(0..4)?, number(5..7)?, number(8..10)?);
        let (h, min, s) = (number(11..13)?, number(14..16)?, number(17..19)?);
        // Days from the civil date (Howard Hinnant's algorithm).
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some((era * 146_097 + doe - 719_468) * 86_400 + h * 3600 + min * 60 + s)
    });
    let unix = parsed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or(0)
    });
    (unix + 11_644_473_600) * 10_000_000
}

#[derive(Clone, Copy)]
struct Fetch {
    connection: CF_CONNECTION_KEY,
    transfer: i64,
    offset: i64,
    length: i64,
    identity: Identity,
}
unsafe impl Send for Fetch {}

fn decode_identity(info: &CF_CALLBACK_INFO) -> Option<Identity> {
    if info.FileIdentity.is_null() {
        return None;
    }
    Identity::decode(unsafe {
        std::slice::from_raw_parts(
            info.FileIdentity as *const u8,
            info.FileIdentityLength as usize,
        )
    })
}

unsafe extern "system" fn on_fetch(
    info: *const CF_CALLBACK_INFO,
    params: *const CF_CALLBACK_PARAMETERS,
) {
    let (info, params) = unsafe { (&*info, &*params) };
    let (offset, length) = unsafe {
        (
            params.Anonymous.FetchData.RequiredFileOffset,
            params.Anonymous.FetchData.RequiredLength,
        )
    };
    let Some(identity) = decode_identity(info) else {
        fail(
            info.ConnectionKey,
            info.TransferKey,
            offset,
            length,
            STATUS_CLOUD_FILE_UNSUCCESSFUL,
        );
        return;
    };
    let fetch = Fetch {
        connection: info.ConnectionKey,
        transfer: info.TransferKey,
        offset,
        length,
        identity,
    };
    std::thread::spawn(move || serve(fetch));
}

/// Hands Windows a file, reporting progress meanwhile so that the request is
/// not cancelled. One being fetched to be kept here is waited for.
fn serve(fetch: Fetch) {
    loop {
        match keeping::find(&fetch.identity) {
            keeping::Found::Ready(path) => {
                if transfer(fetch, &path) {
                    let _ = std::fs::remove_file(path);
                } else {
                    keeping::give_back(fetch.identity, path);
                }
                keeping::served(&fetch.identity);
                return;
            }
            keeping::Found::Fetching((done, total)) => {
                let total = total.max(fetch.offset + fetch.length);
                let waited_for = unsafe {
                    CfReportProviderProgress(fetch.connection, fetch.transfer, total, done)
                };
                if let Err(error) = waited_for {
                    eprintln!("gramvault explorer: nobody waits for a file any more: {error}");
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            keeping::Found::Nothing => break,
        }
    }
    serve_from_driver(fetch);
    keeping::served(&fetch.identity);
}

fn serve_from_driver(fetch: Fetch) {
    let Identity {
        vault,
        node,
        content,
    } = fetch.identity;
    let version = content.map(|(version, _)| version);
    let Some(events) = HYDRATIONS.lock().ok().and_then(|queue| {
        queue
            .as_ref()
            .map(|queue| queue.request(vault, node, version))
    }) else {
        fail(
            fetch.connection,
            fetch.transfer,
            fetch.offset,
            fetch.length,
            STATUS_CLOUD_FILE_PROVIDER_NOT_RUNNING,
        );
        return;
    };
    let (mut done, mut total) = (0i64, fetch.offset + fetch.length);
    loop {
        match events.recv_timeout(HEARTBEAT) {
            Ok(HydrationEvent::Progress {
                downloaded,
                total: size,
            }) => {
                (done, total) = (downloaded as i64, size as i64);
                unsafe {
                    let _ = CfReportProviderProgress(fetch.connection, fetch.transfer, total, done);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => unsafe {
                let _ = CfReportProviderProgress(fetch.connection, fetch.transfer, total, done);
            },
            Ok(HydrationEvent::Ready(path)) => {
                transfer(fetch, &path);
                let _ = std::fs::remove_file(path);
                return;
            }
            Ok(HydrationEvent::Failed(error)) => {
                fail(
                    fetch.connection,
                    fetch.transfer,
                    fetch.offset,
                    fetch.length,
                    status(error),
                );
                return;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                fail(
                    fetch.connection,
                    fetch.transfer,
                    fetch.offset,
                    fetch.length,
                    STATUS_CLOUD_FILE_UNSUCCESSFUL,
                );
                return;
            }
        }
    }
}

fn status(error: HydrationError) -> NTSTATUS {
    match error {
        HydrationError::Offline => STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE,
        HydrationError::Denied => STATUS_CLOUD_FILE_ACCESS_DENIED,
        HydrationError::SignedOut => STATUS_CLOUD_FILE_AUTHENTICATION_FAILED,
        _ => STATUS_CLOUD_FILE_UNSUCCESSFUL,
    }
}

/// The verified file, whole, in chunks; stops at the first refusal, false.
fn transfer(fetch: Fetch, path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        fail(
            fetch.connection,
            fetch.transfer,
            fetch.offset,
            fetch.length,
            STATUS_CLOUD_FILE_UNSUCCESSFUL,
        );
        return false;
    };
    let mut buffer = vec![0u8; CHUNK];
    let mut offset = 0i64;
    loop {
        let mut filled = 0;
        while filled < CHUNK {
            match file.read(&mut buffer[filled..]) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(_) => {
                    fail(
                        fetch.connection,
                        fetch.transfer,
                        offset,
                        fetch.length,
                        STATUS_CLOUD_FILE_UNSUCCESSFUL,
                    );
                    return false;
                }
            }
        }
        if filled == 0 {
            return true;
        }
        if execute_transfer(
            fetch.connection,
            fetch.transfer,
            STATUS_SUCCESS,
            buffer.as_ptr() as *const c_void,
            offset,
            filled as i64,
        )
        .is_err()
        {
            return false;
        }
        offset += filled as i64;
    }
}

fn execute_transfer(
    connection: CF_CONNECTION_KEY,
    transfer: i64,
    status: NTSTATUS,
    buffer: *const c_void,
    offset: i64,
    length: i64,
) -> windows::core::Result<()> {
    let operation = CF_OPERATION_INFO {
        StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_TRANSFER_DATA,
        ConnectionKey: connection,
        TransferKey: transfer,
        ..Default::default()
    };
    let mut parameters = CF_OPERATION_PARAMETERS {
        ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
        ..Default::default()
    };
    parameters.Anonymous.TransferData = CF_OPERATION_PARAMETERS_0_0 {
        Flags: CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
        CompletionStatus: status,
        Buffer: buffer,
        Offset: offset,
        Length: length,
    };
    unsafe { CfExecute(&operation, &mut parameters) }
}

fn fail(connection: CF_CONNECTION_KEY, transfer: i64, offset: i64, length: i64, status: NTSTATUS) {
    let _ = execute_transfer(
        connection,
        transfer,
        status,
        std::ptr::null(),
        offset,
        length,
    );
}

/// True when the change comes from GramVault itself (following the catalog).
fn ours(info: &CF_CALLBACK_INFO) -> bool {
    !info.ProcessInfo.is_null() && unsafe { (*info.ProcessInfo).ProcessId } == std::process::id()
}

/// "C:\Users\me\GramVault\X" as Windows names it in callbacks: without the
/// drive.
fn volume_relative(folder: &Path) -> String {
    let text = folder.to_string_lossy();
    match text.as_bytes() {
        [_, b':', ..] => text[2..].to_owned(),
        _ => text.into_owned(),
    }
}

/// The folder holding `path` (as in callbacks): its archive, its latest tree
/// and the path below it.
fn locate(path: &str) -> Option<(VaultId, Arc<Snapshot>, PathBuf)> {
    let trees = TREES.lock().ok()?;
    trees.iter().find_map(|(folder, vault, snapshot)| {
        let rest = below(path, &volume_relative(folder))?;
        Some((*vault, snapshot.clone(), PathBuf::from(rest)))
    })
}

/// `path` below `base`, names compared ignoring case as Windows does.
fn below<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    let mut rest = path;
    for expected in base.chars() {
        let mut chars = rest.chars();
        let found = chars.next()?;
        if !found.to_lowercase().eq(expected.to_lowercase()) {
            return None;
        }
        rest = chars.as_str();
    }
    match rest.strip_prefix('\\') {
        Some(inner) => Some(inner),
        None if rest.is_empty() => Some(""),
        None => None,
    }
}

/// A rename or deletion in File Explorer: done in the archive open in the
/// window, refused elsewhere. `target` is where a rename goes (as in
/// callbacks); None for a deletion.
fn local_change(info: &CF_CALLBACK_INFO, target: Option<String>) -> NTSTATUS {
    if ours(info) {
        return STATUS_SUCCESS;
    }
    let source = unsafe { info.NormalizedPath.to_string() }.unwrap_or_default();
    let (
        Some((vault, snapshot, source)),
        Some(Identity {
            vault: owner, node, ..
        }),
    ) = (locate(&source), decode_identity(info))
    else {
        return STATUS_CLOUD_FILE_ACCESS_DENIED;
    };
    let writable = EDITS
        .lock()
        .ok()
        .and_then(|edits| edits.clone())
        .is_some_and(|edits| (edits.open_vault)() == Some(vault));
    if owner != vault || !writable {
        return STATUS_CLOUD_FILE_ACCESS_DENIED;
    }
    // Leaving the folder (the Recycle Bin, another place) trashes the item.
    let below = target
        .as_deref()
        .and_then(locate)
        .filter(|(known, _, _)| *known == vault)
        .map(|(_, _, path)| path);
    match mirror::decide(&snapshot, node, &source, below.as_deref()) {
        Decision::Allow => STATUS_SUCCESS,
        Decision::Refuse => STATUS_CLOUD_FILE_ACCESS_DENIED,
        Decision::Edit(edit) => match QUEUE.lock() {
            Ok(mut queue) => {
                queue.push(vault, edit, Instant::now());
                STATUS_SUCCESS
            }
            Err(_) => STATUS_CLOUD_FILE_ACCESS_DENIED,
        },
    }
}

/// Sends the changes made in File Explorer once a burst has settled, and
/// marks their archives to be compared again with the catalog: a command the
/// archive refused leaves the folder as it was.
fn flush_edits() {
    let due = QUEUE
        .lock()
        .map(|mut queue| queue.due(Instant::now()))
        .unwrap_or_default();
    if due.is_empty() {
        return;
    }
    let Some(edits) = EDITS.lock().ok().and_then(|edits| edits.clone()) else {
        return;
    };
    for (vault, command) in due {
        if (edits.open_vault)() == Some(vault) && !(edits.submit)(command) {
            eprintln!("gramvault explorer: a change from File Explorer was not accepted");
        }
        if let Ok(mut edited) = EDITED.lock() {
            edited.insert(vault, Instant::now());
        }
    }
}

/// True once an archive changed from File Explorer has nothing left in
/// flight: then the folder is compared again with the catalog.
fn recheck_due(vault: VaultId) -> bool {
    let idle = EDITS
        .lock()
        .ok()
        .and_then(|edits| edits.clone())
        .is_none_or(|edits| (edits.idle)());
    let Ok(mut edited) = EDITED.lock() else {
        return false;
    };
    let due = edited
        .get(&vault)
        .is_some_and(|since| since.elapsed() >= RECHECK && idle);
    if due {
        edited.remove(&vault);
    }
    due
}

unsafe extern "system" fn on_delete(
    info: *const CF_CALLBACK_INFO,
    _params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = unsafe { &*info };
    let status = local_change(info, None);
    let operation = CF_OPERATION_INFO {
        StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_ACK_DELETE,
        ConnectionKey: info.ConnectionKey,
        TransferKey: info.TransferKey,
        ..Default::default()
    };
    let mut parameters = CF_OPERATION_PARAMETERS {
        ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
        ..Default::default()
    };
    parameters.Anonymous.AckDelete = CF_OPERATION_PARAMETERS_0_7 {
        Flags: CF_OPERATION_ACK_DELETE_FLAG_NONE,
        CompletionStatus: status,
    };
    unsafe {
        let _ = CfExecute(&operation, &mut parameters);
    }
}

unsafe extern "system" fn on_rename(
    info: *const CF_CALLBACK_INFO,
    params: *const CF_CALLBACK_PARAMETERS,
) {
    let (info, params) = unsafe { (&*info, &*params) };
    let target = unsafe { params.Anonymous.Rename.TargetPath.to_string() }.unwrap_or_default();
    let status = local_change(info, Some(target));
    let operation = CF_OPERATION_INFO {
        StructSize: std::mem::size_of::<CF_OPERATION_INFO>() as u32,
        Type: CF_OPERATION_TYPE_ACK_RENAME,
        ConnectionKey: info.ConnectionKey,
        TransferKey: info.TransferKey,
        ..Default::default()
    };
    let mut parameters = CF_OPERATION_PARAMETERS {
        ParamSize: std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32,
        ..Default::default()
    };
    parameters.Anonymous.AckRename = CF_OPERATION_PARAMETERS_0_6 {
        Flags: CF_OPERATION_ACK_RENAME_FLAG_NONE,
        CompletionStatus: status,
    };
    unsafe {
        let _ = CfExecute(&operation, &mut parameters);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_dates_become_filetimes() {
        // 1970-01-01T00:00:00Z is 11644473600 s after 1601-01-01.
        assert_eq!(
            filetime(Some("1970-01-01T00:00:00Z")),
            11_644_473_600 * 10_000_000
        );
        assert_eq!(
            filetime(Some("2026-12-04T10:00:00.123Z")),
            (1_796_378_400 + 11_644_473_600) * 10_000_000
        );
    }

    #[test]
    fn callback_paths_are_found_below_a_folder_ignoring_case() {
        let base = volume_relative(Path::new(r"C:\Users\me\GramVault\Work"));
        assert_eq!(base, r"\Users\me\GramVault\Work");
        assert_eq!(
            below(r"\users\ME\gramvault\work\Docs\a.txt", &base),
            Some(r"Docs\a.txt")
        );
        assert_eq!(below(r"\Users\me\GramVault\Work", &base), Some(""));
        assert_eq!(below(r"\Users\me\GramVault\Workshop\a.txt", &base), None);
        assert_eq!(below(r"\$Recycle.Bin\S-1\$R1.txt", &base), None);
    }

    #[test]
    fn the_identity_round_trips_archive_node_and_version() {
        let vault = VaultId::from_uuid(uuid::Uuid::from_u128(7)).unwrap();
        let node = NodeId::from_uuid(uuid::Uuid::from_u128(9)).unwrap();
        let version = gramvault_domain::VersionId::from_uuid(uuid::Uuid::from_u128(11)).unwrap();
        // Without a version: folders, and files of GramVault 1.8 and earlier.
        for content in [None, Some((version, 5_000_000_000))] {
            let identity = Identity {
                vault,
                node,
                content,
            };
            let bytes = identity.encode();
            let info = CF_CALLBACK_INFO {
                FileIdentity: bytes.as_ptr() as *const c_void,
                FileIdentityLength: bytes.len() as u32,
                ..Default::default()
            };
            assert_eq!(decode_identity(&info), Some(identity));
        }
        assert_eq!(Identity::decode(&[1; 40]), None);
    }
}
