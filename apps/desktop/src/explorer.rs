//! The archives as folders in File Explorer (#52), Windows only: one Cloud
//! Files sync root per archive under `%USERPROFILE%\GramVault`, grouped under
//! one GramVault entry, with placeholders that follow the catalog and are
//! filled from Telegram when opened. Phase 1 is read-only: renames and
//! deletions made in File Explorer are refused. What to show and what to
//! download comes from `gramvault_app::mirror`; this module only speaks to
//! Windows. See docs/EXPLORER_INTEGRATION.md.
use gramvault_app::folders::paths::NameMapper;
use gramvault_app::mirror::{
    self, Change, HydrationError, HydrationEvent, Hydrations, Item, Snapshot,
};
use gramvault_catalog::CatalogReader;
use gramvault_domain::{NodeId, NodeKind, VaultId};
use std::collections::HashMap;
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
    while !stop.load(Ordering::Relaxed) {
        match mirror::archives(&data_root, account) {
            Ok(archives) => {
                // Folder names: valid for Windows and unique among archives.
                let mut names = NameMapper::new();
                for archive in &archives {
                    let name = names.assign(&(), &archive.name);
                    match roots.get_mut(&archive.vault) {
                        Some(root) => refresh(root),
                        None => match open_root(&base.join(&name), &sid, archive) {
                            Ok(root) => {
                                roots.insert(archive.vault, root);
                            }
                            Err(error) => eprintln!("gramvault explorer: {name}: {error}"),
                        },
                    }
                }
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
        }
    }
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
    let root = Root {
        vault: archive.vault,
        catalog: archive.catalog.clone(),
        folder: folder.to_owned(),
        key,
        head,
        snapshot,
    };
    reconcile(&root);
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
    if changes.iter().any(|change| apply(root, change).is_err()) {
        reconcile(root);
    }
}

fn apply(root: &Root, change: &Change) -> std::io::Result<()> {
    match change {
        Change::Removed(item) => remove(&root.folder.join(&item.path), item.kind),
        Change::Moved { from, item } => {
            std::fs::rename(root.folder.join(from), root.folder.join(&item.path))
        }
        Change::Added(item) => create(root, item),
        Change::Updated(item) => {
            remove(&root.folder.join(&item.path), item.kind)?;
            create(root, item)
        }
    }
}

fn remove(path: &Path, kind: NodeKind) -> std::io::Result<()> {
    let result = match kind {
        NodeKind::Directory => std::fs::remove_dir_all(path),
        NodeKind::File => std::fs::remove_file(path),
    };
    match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn is_placeholder(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
        .unwrap_or(false)
}

/// Makes the folder match the catalog without trusting what happened while
/// the app was closed: creates missing placeholders, replaces those of
/// another size, removes placeholders the catalog no longer has. A file the
/// user put there (not a placeholder) is never touched.
fn reconcile(root: &Root) {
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
        if !expected.contains_key(relative) && is_placeholder(&full) {
            let _ = if full.is_dir() {
                std::fs::remove_dir(&full)
            } else {
                std::fs::remove_file(&full)
            };
        }
    }
    let mut items: Vec<&Item> = root.snapshot.items.values().collect();
    items.sort_by_key(|item| item.path.components().count());
    for item in items {
        let full = root.folder.join(&item.path);
        match std::fs::symlink_metadata(&full) {
            Err(_) => {
                let _ = create(root, item);
            }
            Ok(metadata)
                if item.kind == NodeKind::File
                    && metadata.len() != item.size
                    && is_placeholder(&full) =>
            {
                let _ = std::fs::remove_file(&full).and_then(|()| create(root, item));
            }
            Ok(_) => {}
        }
    }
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

/// Placeholder identity: archive and node, so a callback knows what to fetch.
fn identity(vault: VaultId, node: NodeId) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(vault.as_uuid().as_bytes());
    bytes[16..].copy_from_slice(node.as_bytes());
    bytes
}

fn create(root: &Root, item: &Item) -> std::io::Result<()> {
    let parent = root
        .folder
        .join(item.path.parent().unwrap_or(Path::new("")));
    let name: Vec<u16> = item
        .path
        .file_name()
        .map(|name| {
            name.to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect()
        })
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    let identity = identity(root.vault, item.id);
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
    vault: VaultId,
    node: NodeId,
}
unsafe impl Send for Fetch {}

fn decode_identity(info: &CF_CALLBACK_INFO) -> Option<(VaultId, NodeId)> {
    if info.FileIdentity.is_null() || info.FileIdentityLength != 32 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(info.FileIdentity as *const u8, 32) };
    let vault = VaultId::from_uuid(uuid::Uuid::from_slice(&bytes[..16]).ok()?).ok()?;
    let node = NodeId::from_uuid(uuid::Uuid::from_slice(&bytes[16..]).ok()?).ok()?;
    Some((vault, node))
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
    let Some((vault, node)) = decode_identity(info) else {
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
        vault,
        node,
    };
    std::thread::spawn(move || serve(fetch));
}

/// Asks the driver for the file and hands it to Windows, reporting progress
/// meanwhile so the request is not cancelled.
fn serve(fetch: Fetch) {
    let Some(events) = HYDRATIONS.lock().ok().and_then(|queue| {
        queue
            .as_ref()
            .map(|queue| queue.request(fetch.vault, fetch.node))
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

/// The verified file, whole, in chunks; stops at the first refusal.
fn transfer(fetch: Fetch, path: &Path) {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        fail(
            fetch.connection,
            fetch.transfer,
            fetch.offset,
            fetch.length,
            STATUS_CLOUD_FILE_UNSUCCESSFUL,
        );
        return;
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
                    return;
                }
            }
        }
        if filled == 0 {
            return;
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
            return;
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

unsafe extern "system" fn on_delete(
    info: *const CF_CALLBACK_INFO,
    _params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = unsafe { &*info };
    let status = if ours(info) {
        STATUS_SUCCESS
    } else {
        STATUS_CLOUD_FILE_ACCESS_DENIED
    };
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
    _params: *const CF_CALLBACK_PARAMETERS,
) {
    let info = unsafe { &*info };
    let status = if ours(info) {
        STATUS_SUCCESS
    } else {
        STATUS_CLOUD_FILE_ACCESS_DENIED
    };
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
    fn the_identity_round_trips_archive_and_node() {
        let vault = VaultId::from_uuid(uuid::Uuid::from_u128(7)).unwrap();
        let node = NodeId::from_uuid(uuid::Uuid::from_u128(9)).unwrap();
        let bytes = identity(vault, node);
        let info = CF_CALLBACK_INFO {
            FileIdentity: bytes.as_ptr() as *const c_void,
            FileIdentityLength: 32,
            ..Default::default()
        };
        assert_eq!(decode_identity(&info), Some((vault, node)));
    }
}
