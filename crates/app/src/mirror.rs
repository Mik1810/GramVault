//! The archives as folders outside the app (#52): which archives the
//! signed-in account has, the local path of every folder and file, and what
//! changed between two looks at an archive. Platform-neutral: the Windows
//! adapter turns it into Cloud Files placeholders; another one could serve
//! Linux. Reads catalogs read-only, so it works for every local archive, not
//! only the one open in the window.
use crate::{
    folders::paths::NameMapper,
    transfers::disk::{Lost, Stop, Work},
};
use gramvault_catalog::{CatalogError, CatalogReader, queries::tree::TreeEntry};
use gramvault_domain::{Hash256, NodeId, NodeKind, VaultId, VersionId};
use gramvault_platform::paths::AppPaths;
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
};

mod edits;
mod local;
pub use edits::{Decision, EditQueue, LocalEdit, decide};
pub use local::{
    Found, Upload, Watch, clean_upload_copies, hydration_folder, same_content, temporary,
    upload_copies,
};

/// One local archive of the signed-in account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    pub vault: VaultId,
    pub chat_id: i64,
    pub catalog: PathBuf,
    /// The channel title, as last seen from Telegram, or a fallback.
    pub name: String,
}

const NAMES: &str = "mirror-names.json";

fn names_path(data_root: &Path, account: i64) -> PathBuf {
    data_root
        .join("accounts")
        .join(account.to_string())
        .join(NAMES)
}

fn saved_names(data_root: &Path, account: i64) -> HashMap<i64, String> {
    fs::read(names_path(data_root, account))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<HashMap<String, String>>(&bytes).ok())
        .map(|names| {
            names
                .into_iter()
                .filter_map(|(chat, title)| Some((chat.parse().ok()?, title)))
                .collect()
        })
        .unwrap_or_default()
}

/// Keeps the channel titles seen from Telegram, so a folder keeps its name
/// offline. Titles of channels that are not archives are harmless.
pub fn remember_names(data_root: &Path, account: i64, titles: &[(i64, String)]) -> io::Result<()> {
    let mut names = saved_names(data_root, account);
    let mut changed = false;
    for (chat, title) in titles {
        let title = title.trim();
        if !title.is_empty() && names.get(chat).map(String::as_str) != Some(title) {
            names.insert(*chat, title.to_owned());
            changed = true;
        }
    }
    if !changed {
        return Ok(());
    }
    let path = names_path(data_root, account);
    let text: BTreeMap<String, &String> = names
        .iter()
        .map(|(chat, title)| (chat.to_string(), title))
        .collect();
    let bytes = serde_json::to_vec_pretty(&text).map_err(io::Error::other)?;
    let partial = path.with_extension("json.part");
    fs::write(&partial, bytes)?;
    fs::rename(partial, path)
}

/// The archives with a local catalog for `account`, sorted by name.
pub fn archives(data_root: &Path, account: i64) -> Result<Vec<Archive>, CatalogError> {
    let vaults = data_root
        .join("accounts")
        .join(account.to_string())
        .join("vaults");
    let entries = match fs::read_dir(&vaults) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let names = saved_names(data_root, account);
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(vault) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<VaultId>().ok())
        else {
            continue;
        };
        let paths = AppPaths::for_vault(data_root, account, vault.as_uuid())
            .map_err(|_| CatalogError::InvalidOptions)?;
        let catalog = paths.catalog.join("catalog.sqlite3");
        if !catalog.is_file() {
            continue;
        }
        // An archive whose catalog cannot be read stays out rather than
        // hiding the others.
        let Ok(record) = CatalogReader::open(&catalog).and_then(|reader| reader.vault(vault))
        else {
            continue;
        };
        let name = names.get(&record.chat_id).cloned().unwrap_or_else(|| {
            let id = vault.as_uuid().simple().to_string();
            format!("Archive {}", &id[..8])
        });
        found.push(Archive {
            vault,
            chat_id: record.chat_id,
            catalog,
            name,
        });
    }
    found.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.vault.cmp(&b.vault))
    });
    Ok(found)
}

/// A folder or file of an archive, with its path below the archive folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: NodeId,
    pub parent: NodeId,
    pub kind: NodeKind,
    /// The name in the archive; `path` ends with it, made valid for Windows.
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub version: Option<VersionId>,
    /// Files only: the content's SHA-256, to recognise a copy already there.
    pub sha256: Option<Hash256>,
    pub uploaded_at: Option<String>,
}

/// One look at an archive's active tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The archive's root folder, the parent of the top-level items.
    pub root: Option<NodeId>,
    pub items: BTreeMap<NodeId, Item>,
}

impl Snapshot {
    /// The folder at `path` below the archive folder: the root for an empty
    /// path, None when no folder of the archive is there.
    pub fn folder_at(&self, path: &Path) -> Option<NodeId> {
        if path.as_os_str().is_empty() {
            return self.root;
        }
        self.items
            .values()
            .find(|item| item.kind == NodeKind::Directory && edits::same_path(&item.path, path))
            .map(|item| item.id)
    }
}

impl Snapshot {
    pub fn read(reader: &CatalogReader, vault: VaultId) -> Result<Self, CatalogError> {
        let root = reader.vault(vault)?.root_id;
        Ok(Self::from_tree(root, reader.tree(vault)?))
    }

    /// Paths are assigned from the root down, siblings in a fixed order
    /// (folders first, then by name and id), so the same tree always gives
    /// the same paths. Nodes not reachable from the root are left out.
    pub fn from_tree(root: NodeId, tree: Vec<TreeEntry>) -> Self {
        let mut children: HashMap<NodeId, Vec<TreeEntry>> = HashMap::new();
        for entry in tree {
            if let (Some(parent), Some(_)) = (entry.node.parent_id, entry.node.name.as_ref()) {
                children.entry(parent).or_default().push(entry);
            }
        }
        let mut items = BTreeMap::new();
        let mut mapper = NameMapper::new();
        let mut pending = vec![(root, PathBuf::new())];
        while let Some((parent, base)) = pending.pop() {
            let Some(mut entries) = children.remove(&parent) else {
                continue;
            };
            entries.sort_by(|a, b| {
                let key = |e: &TreeEntry| {
                    (
                        e.node.kind != NodeKind::Directory,
                        e.node.name.as_ref().map(|n| n.key().as_str().to_owned()),
                        e.node.id,
                    )
                };
                key(a).cmp(&key(b))
            });
            for entry in entries {
                let name = entry
                    .node
                    .name
                    .as_ref()
                    .map(|n| n.as_str().to_owned())
                    .unwrap_or_default();
                let path = base.join(mapper.assign(&parent, &name));
                if entry.node.kind == NodeKind::Directory {
                    pending.push((entry.node.id, path.clone()));
                }
                items.insert(
                    entry.node.id,
                    Item {
                        id: entry.node.id,
                        parent,
                        kind: entry.node.kind,
                        name,
                        path,
                        size: entry.size.unwrap_or(0),
                        version: entry.version_id,
                        sha256: entry.sha256,
                        uploaded_at: entry.uploaded_at,
                    },
                );
            }
        }
        Self {
            root: Some(root),
            items,
        }
    }
}

/// What a folder copy must do to follow the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A new folder or file: create its placeholder.
    Added(Item),
    /// Gone from the archive (trashed or purged): delete it.
    Removed(Item),
    /// Renamed or moved; a folder's contents follow it and are not listed.
    Moved { from: PathBuf, item: Item },
    /// Same place, new content: replace the placeholder.
    Updated(Item),
}

/// The changes from `old` to `new`: removals deepest first, then moves,
/// then additions parents first, then content updates.
pub fn diff(old: &Snapshot, new: &Snapshot) -> Vec<Change> {
    let depth = |path: &Path| path.components().count();
    let mut removed: Vec<&Item> = old
        .items
        .values()
        .filter(|item| !new.items.contains_key(&item.id))
        .collect();
    removed.sort_by_key(|item| std::cmp::Reverse(depth(&item.path)));
    // A removed folder takes its contents: only the topmost is listed.
    let removed_ids: std::collections::HashSet<NodeId> =
        removed.iter().map(|item| item.id).collect();
    let mut changes: Vec<Change> = removed
        .into_iter()
        .filter(|item| !removed_ids.contains(&item.parent))
        .map(|item| Change::Removed(item.clone()))
        .collect();

    let mut moved: Vec<(&Item, &Item)> = new
        .items
        .values()
        .filter_map(|item| old.items.get(&item.id).map(|before| (before, item)))
        .filter(|(before, item)| before.path != item.path)
        .collect();
    let moved_ids: std::collections::HashSet<NodeId> =
        moved.iter().map(|(_, item)| item.id).collect();
    // Shallowest first, so a folder moves before anything inside it that also
    // changed on its own.
    moved.sort_by_key(|(_, item)| depth(&item.path));
    for (before, item) in &moved {
        let follows_parent = before.parent == item.parent
            && before.name == item.name
            && moved_ids.contains(&item.parent);
        if !follows_parent {
            changes.push(Change::Moved {
                from: before.path.clone(),
                item: (*item).clone(),
            });
        }
    }

    let mut added: Vec<&Item> = new
        .items
        .values()
        .filter(|item| !old.items.contains_key(&item.id))
        .collect();
    added.sort_by_key(|item| depth(&item.path));
    changes.extend(added.into_iter().map(|item| Change::Added(item.clone())));

    for item in new.items.values() {
        if let Some(before) = old.items.get(&item.id)
            && item.kind == NodeKind::File
            && (before.version != item.version || before.size != item.size)
        {
            changes.push(Change::Updated(item.clone()));
        }
    }
    changes
}

/// What happens to a request for a file's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HydrationEvent {
    /// Still downloading; sent at every check, so the adapter can keep the
    /// system waiting.
    Progress {
        downloaded: u64,
        total: u64,
    },
    /// The verified file, size and SHA-256 matching the catalog. The adapter
    /// owns it and deletes it after use.
    Ready(PathBuf),
    Failed(HydrationError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HydrationError {
    #[error("not signed in to Telegram")]
    SignedOut,
    #[error("the archive is not on this PC")]
    NoArchive,
    #[error("the file is not in the archive")]
    NotFound,
    #[error("no accessible copy of this file is known")]
    NoCopy,
    #[error("access to the archive channel was denied")]
    Denied,
    #[error("Telegram is unreachable")]
    Offline,
    #[error("every copy failed verification")]
    Corrupt,
    #[error("the file could not be prepared on this PC")]
    Io,
}

/// A request for the content of one file of one archive.
pub struct HydrationRequest {
    pub vault: VaultId,
    pub node: NodeId,
    /// The version asked for; None for the current one.
    pub version: Option<VersionId>,
    events: std::sync::mpsc::Sender<HydrationEvent>,
}

impl HydrationRequest {
    /// False once the adapter stopped listening.
    pub fn answer(&self, event: HydrationEvent) -> bool {
        self.events.send(event).is_ok()
    }
}

/// Requests from the adapter (File Explorer callbacks, any thread) to the
/// driver, which owns the Telegram session and serves them in its loop.
#[derive(Clone, Default)]
pub struct Hydrations(std::sync::Arc<std::sync::Mutex<Vec<HydrationRequest>>>);

impl Hydrations {
    /// Queues a request; its events arrive on the returned receiver. Dropping
    /// the receiver cancels the request.
    pub fn request(
        &self,
        vault: VaultId,
        node: NodeId,
        version: Option<VersionId>,
    ) -> std::sync::mpsc::Receiver<HydrationEvent> {
        let (events, receiver) = std::sync::mpsc::channel();
        if let Ok(mut queue) = self.0.lock() {
            queue.push(HydrationRequest {
                vault,
                node,
                version,
                events,
            });
        }
        receiver
    }

    pub fn take(&self) -> Vec<HydrationRequest> {
        self.0
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }
}

/// A request being served by the driver.
pub(crate) struct Hydration {
    request: HydrationRequest,
    content: Option<gramvault_catalog::content::ContentRef>,
    key: Option<std::sync::Arc<gramvault_protocol::crypto::ArchiveKey>>,
    copy: usize,
    file: Option<i32>,
    staging: Option<PathBuf>,
    failure: HydrationError,
    /// A file in parts (#87): the part being fetched and the file rebuilt
    /// from the parts already appended.
    part: usize,
    assembly: Option<PathBuf>,
    /// What was fetched being checked and put together, beside the commands
    /// (#137).
    work: Option<Work<Checked>>,
    /// The progress last told, which is told again meanwhile.
    shown: (u64, u64),
}

type Checked = Result<bool, crate::transfers::StagingError>;

/// Why a downloaded file was refused: its bytes, or this PC, as with a full
/// disk.
fn refusal(checked: &Result<Checked, Lost>) -> HydrationError {
    use crate::transfers::StagingError;
    match checked {
        Ok(Err(StagingError::Io | StagingError::Budget | StagingError::Full)) => HydrationError::Io,
        _ => HydrationError::Corrupt,
    }
}

impl Hydration {
    pub(crate) fn new(request: HydrationRequest) -> Self {
        Self {
            request,
            content: None,
            key: None,
            copy: 0,
            file: None,
            staging: None,
            failure: HydrationError::NoCopy,
            part: 0,
            assembly: None,
            work: None,
            shown: (0, 0),
        }
    }

    /// False once the adapter stopped listening: the request is dropped.
    fn send(&self, event: HydrationEvent) -> bool {
        self.request.answer(event)
    }

    fn finish(&mut self, event: HydrationEvent) -> bool {
        if !matches!(event, HydrationEvent::Ready(_)) {
            self.clear();
        }
        if let Err(std::sync::mpsc::SendError(HydrationEvent::Ready(path))) =
            self.request.events.send(event)
        {
            let _ = fs::remove_file(path);
        }
        true
    }

    fn clear(&mut self) {
        // One going on deletes them itself.
        self.work = None;
        for path in [self.staging.take(), self.assembly.take()]
            .into_iter()
            .flatten()
        {
            let _ = fs::remove_file(path);
        }
    }

    /// Tells how far it is; false once the adapter stopped listening.
    fn progress(&mut self, downloaded: u64, total: u64) -> bool {
        self.shown = (downloaded, total);
        self.send(HydrationEvent::Progress { downloaded, total })
    }

    /// Checks what was fetched on a thread of its own; `files` are deleted
    /// if the request is abandoned meanwhile.
    fn start(
        &mut self,
        files: Vec<PathBuf>,
        check: impl FnOnce(&Stop) -> Checked + Send + 'static,
    ) {
        self.work = Some(Work::start(None, move |stop| {
            let checked = check(stop);
            if stop.is_set() {
                for path in files {
                    let _ = fs::remove_file(path);
                }
            }
            checked
        }));
    }

    /// Takes the outcome of a check. True when the request is over.
    fn settled(
        &mut self,
        content: &gramvault_catalog::content::ContentRef,
        checked: Result<Checked, Lost>,
    ) -> bool {
        let sound = matches!(checked, Ok(Ok(true)));
        if content.parts.is_empty() {
            let Some(staging) = self.staging.take() else {
                return true;
            };
            self.file = None;
            let clear = staging.with_extension("clear.part");
            if sound {
                let ready = if content.stored.is_some() {
                    let _ = fs::remove_file(&staging);
                    clear
                } else {
                    staging
                };
                return self.finish(HydrationEvent::Ready(ready));
            }
            let _ = fs::remove_file(&staging);
            let _ = fs::remove_file(&clear);
            self.failure = refusal(&checked);
            if self.failure == HydrationError::Io {
                return self.finish(HydrationEvent::Failed(self.failure));
            }
            // This copy's bytes differ: try the next one.
            self.copy += 1;
            return false;
        }
        if !sound {
            return self.finish(HydrationEvent::Failed(refusal(&checked)));
        }
        if self.part < content.parts.len() {
            if let Some(staging) = self.staging.take() {
                let _ = fs::remove_file(staging);
            }
            self.file = None;
            self.part += 1;
            return false;
        }
        match self.assembly.take() {
            Some(assembly) => self.finish(HydrationEvent::Ready(assembly)),
            None => true,
        }
    }

    /// A file in parts (#87): each part is fetched through TDLib, checked
    /// against its SHA-256 and appended; the rebuilt file is verified whole
    /// before it is handed to File Explorer. Some when nothing more is to be
    /// done now, true if the request is over; None once a check started.
    async fn advance_parts(
        &mut self,
        live: &mut crate::live_session::LiveSession,
        folder: &Path,
        content: &gramvault_catalog::content::ContentRef,
    ) -> Option<bool> {
        use crate::{remote::RemoteError, transfers::MirrorStep};
        use gramvault_catalog::queries::RemoteAvailability;
        let assembly = self
            .assembly
            .get_or_insert_with(|| folder.join(format!("{}.parts", uuid::Uuid::new_v4())))
            .clone();
        // A part known to be missing or refused: nothing is downloaded.
        for part in &content.parts {
            match part.availability {
                RemoteAvailability::Missing => {
                    return Some(self.finish(HydrationEvent::Failed(HydrationError::NoCopy)));
                }
                RemoteAvailability::Inaccessible => {
                    return Some(self.finish(HydrationEvent::Failed(HydrationError::Denied)));
                }
                _ => {}
            }
        }
        if let Some(part) = content.parts.get(self.part) {
            let bytes = part.stored.map_or(part.size, |stored| stored.0);
            let file = match self.file {
                Some(file) => file,
                None => match crate::transfers::mirror_file(live, part.locator, bytes).await {
                    Ok(file) => *self.file.insert(file),
                    Err(error) => {
                        return Some(self.finish(HydrationEvent::Failed(match error {
                            RemoteError::Missing => HydrationError::NoCopy,
                            RemoteError::Denied => HydrationError::Denied,
                            _ => HydrationError::Offline,
                        })));
                    }
                },
            };
            let staging = self
                .staging
                .get_or_insert_with(|| folder.join(format!("{}.part", uuid::Uuid::new_v4())))
                .clone();
            let offset = part.offset(&content.parts);
            match crate::transfers::mirror_step(live, file, bytes, &staging).await {
                Ok(MirrorStep::Running { downloaded }) => {
                    if !self.progress(offset + downloaded.min(part.size), content.size) {
                        crate::transfers::stop_mirror(live, file).await;
                        self.clear();
                        return Some(true);
                    }
                    return Some(false);
                }
                Ok(MirrorStep::Done) => {
                    let (from, to, size, hash) =
                        (staging.clone(), assembly.clone(), part.size, part.sha256);
                    let stored = part.stored;
                    let key = self.key.clone();
                    self.start(vec![staging, assembly], move |stop| {
                        crate::transfers::append_part(
                            &from,
                            &to,
                            offset,
                            size,
                            hash,
                            key.as_deref().zip(stored),
                            stop,
                        )
                    });
                    return None;
                }
                Err(RemoteError::Denied) => {
                    return Some(self.finish(HydrationEvent::Failed(HydrationError::Denied)));
                }
                Err(_) => {
                    return Some(self.finish(HydrationEvent::Failed(HydrationError::Offline)));
                }
            }
        }
        let (path, size, hash) = (assembly.clone(), content.size, content.sha256);
        self.start(vec![assembly], move |stop| {
            crate::transfers::verify_until(&path, size, hash, stop).map(|_| true)
        });
        None
    }

    /// One step: true when the request is over (answered or abandoned).
    pub(crate) async fn advance(
        &mut self,
        live: &mut crate::live_session::LiveSession,
        data_root: &Path,
    ) -> bool {
        loop {
            if let Some(work) = self.work.as_mut() {
                let Some(checked) = work.result(false).await else {
                    let (downloaded, total) = self.shown;
                    if self.progress(downloaded, total) {
                        return false;
                    }
                    self.clear();
                    return true;
                };
                self.work = None;
                let Some(content) = self.content.clone() else {
                    return true;
                };
                if self.settled(&content, checked) {
                    return true;
                }
            }
            if let Some(over) = self.fetch(live, data_root).await {
                return over;
            }
        }
    }

    /// Fetches what is still missing, with the same outcomes as
    /// `advance_parts`.
    async fn fetch(
        &mut self,
        live: &mut crate::live_session::LiveSession,
        data_root: &Path,
    ) -> Option<bool> {
        use crate::{remote::RemoteError, transfers::MirrorStep};
        use gramvault_catalog::queries::RemoteAvailability;
        let Some(account) = live.session().account_id() else {
            return Some(self.finish(HydrationEvent::Failed(HydrationError::SignedOut)));
        };
        if self.content.is_none() {
            let Ok(paths) = AppPaths::for_vault(data_root, account, self.request.vault.as_uuid())
            else {
                return Some(self.finish(HydrationEvent::Failed(HydrationError::NoArchive)));
            };
            let found = CatalogReader::open(&paths.catalog.join("catalog.sqlite3"))
                .map_err(|_| HydrationError::NoArchive)
                .and_then(|reader| {
                    let (vault, node) = (self.request.vault, self.request.node);
                    let content = match self.request.version {
                        Some(version) => reader.version_content(vault, node, version),
                        None => reader.node_content(vault, node),
                    }
                    .map_err(|error| match error {
                        CatalogError::NotFound => HydrationError::NotFound,
                        _ => HydrationError::NoArchive,
                    })?;
                    let vault = reader
                        .vault(self.request.vault)
                        .map_err(|_| HydrationError::NoArchive)?;
                    if let Some(expected) = vault.recipient_sha256 {
                        let key =
                            crate::archive_key::load(&paths, self.request.vault, expected.into())
                                .map_err(|_| HydrationError::Denied)?
                                .ok_or(HydrationError::Denied)?;
                        self.key = Some(std::sync::Arc::new(key));
                    }
                    Ok(content)
                });
            match found {
                Ok(content) => self.content = Some(content),
                Err(error) => return Some(self.finish(HydrationEvent::Failed(error))),
            }
        }
        let Some(content) = self.content.clone() else {
            return Some(true);
        };
        if !content.parts.is_empty() {
            let folder = hydration_folder(data_root, account);
            if fs::create_dir_all(&folder).is_err() {
                return Some(self.finish(HydrationEvent::Failed(HydrationError::Io)));
            }
            return self.advance_parts(live, &folder, &content).await;
        }
        while let Some(copy) = content.copies.get(self.copy) {
            if matches!(
                copy.availability,
                RemoteAvailability::Missing | RemoteAvailability::Inaccessible
            ) {
                self.copy += 1;
                continue;
            }
            let bytes = content.stored.map_or(content.size, |stored| stored.0);
            let file = match self.file {
                Some(file) => file,
                None => match crate::transfers::mirror_file(live, copy.locator, bytes).await {
                    Ok(file) => *self.file.insert(file),
                    Err(RemoteError::Missing) => {
                        self.failure = HydrationError::NoCopy;
                        self.copy += 1;
                        continue;
                    }
                    Err(RemoteError::Denied) => {
                        self.failure = HydrationError::Denied;
                        self.copy += 1;
                        continue;
                    }
                    Err(_) => {
                        return Some(self.finish(HydrationEvent::Failed(HydrationError::Offline)));
                    }
                },
            };
            let staging = match &self.staging {
                Some(path) => path.clone(),
                None => {
                    let folder = hydration_folder(data_root, account);
                    if fs::create_dir_all(&folder).is_err() {
                        return Some(self.finish(HydrationEvent::Failed(HydrationError::Io)));
                    }
                    self.staging
                        .insert(folder.join(format!("{}.part", uuid::Uuid::new_v4())))
                        .clone()
                }
            };
            match crate::transfers::mirror_step(live, file, bytes, &staging).await {
                Ok(MirrorStep::Running { downloaded }) => {
                    if !self.progress(downloaded.min(content.size), content.size) {
                        crate::transfers::stop_mirror(live, file).await;
                        self.clear();
                        return Some(true);
                    }
                    return Some(false);
                }
                Ok(MirrorStep::Done) => {
                    let (path, size, hash) = (staging.clone(), content.size, content.sha256);
                    let clear = staging.with_extension("clear.part");
                    let stored = content.stored;
                    let key = self.key.clone();
                    self.start(vec![staging, clear.clone()], move |stop| {
                        match key.as_deref().zip(stored) {
                            Some(sealed) => crate::transfers::append_part(
                                &path,
                                &clear,
                                0,
                                size,
                                hash,
                                Some(sealed),
                                stop,
                            ),
                            None => crate::transfers::verify_until(&path, size, hash, stop)
                                .map(|_| true),
                        }
                    });
                    return None;
                }
                Err(RemoteError::Denied) => {
                    self.failure = HydrationError::Denied;
                    self.file = None;
                    self.copy += 1;
                }
                Err(_) => {
                    return Some(self.finish(HydrationEvent::Failed(HydrationError::Offline)));
                }
            }
        }
        let failure = self.failure;
        Some(self.finish(HydrationEvent::Failed(failure)))
    }
}

#[cfg(test)]
pub(crate) mod tests;
