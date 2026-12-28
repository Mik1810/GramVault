//! What "Sync now" would do: the folder of this PC against the folder of the
//! archive. The archive is the truth: a file is new when nothing is at its
//! path, modified when the size or the SHA-256 differ.
use super::{
    auto::{Fingerprint, Hold, fingerprint},
    exclude::{Exclusions, Matcher},
    state::{CachedHash, HashCache},
};
use crate::{mirror::temporary, transfers::is_link, vault::MAX_FILE_BYTES};
use gramvault_catalog::{
    outbox::PendingClaim,
    queries::{sync::SyncView, tree::TreeEntry},
};
use gramvault_domain::{
    Hash256, LogicalName, NameKey, NodeId, NodeKind, OperationId, VersionId, nodes::Revision,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, Metadata},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::UNIX_EPOCH,
};
use uuid::Uuid;

/// Where a file or folder goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentRef {
    /// A folder of the archive.
    Existing(NodeId),
    /// A folder this plan creates, by its place in `Plan::folders`.
    New(usize),
    /// A folder still on its way to the channel.
    Pending {
        node: NodeId,
        operation: OperationId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFolder {
    /// Below the synced folder, with `/`.
    pub relative: String,
    pub name: LogicalName,
    pub parent: ParentRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// `was_trashed`: the same name is in the archive's trash.
    New { was_trashed: bool },
    /// New content for the file as seen now.
    Modified { node: NodeId, revision: Revision },
    /// The archive file seen at another name in the same folder: its
    /// content is here under this one.
    Renamed { node: NodeId, revision: Revision },
    /// The same, under the same name in another folder.
    Moved { node: NodeId, revision: Revision },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub relative: String,
    pub source: PathBuf,
    pub name: LogicalName,
    pub parent: ParentRef,
    pub size: u64,
    pub change: Change,
    /// For a rename or a move: where the file was on this PC.
    pub moved_from: Option<Origin>,
}

/// What made a rename or a move evident, to be checked again when applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// Where nothing may be.
    pub path: PathBuf,
    /// The file that took its place, as it was read.
    pub fingerprint: Fingerprint,
    /// The archive folder the file was in.
    pub parent: NodeId,
}

/// By path below the synced folder, the content found both there and in the
/// archive at the last check.
pub type Seen = BTreeMap<String, (NodeId, Hash256)>;

/// Why something was left out, to show beside its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    Link,
    OnlineOnly,
    TooLarge,
    InvalidName,
    Unreadable,
    /// Two names the archive takes for one.
    NameClash,
    /// A file here where the archive has a folder, or the other way round.
    KindClash,
    /// Being changed in the archive right now.
    Busy,
}

impl Skip {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::OnlineOnly => "online_only",
            Self::TooLarge => "too_large",
            Self::InvalidName => "invalid_name",
            Self::Unreadable => "unreadable",
            Self::NameClash => "name_clash",
            Self::KindClash => "kind_clash",
            Self::Busy => "busy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub relative: String,
    pub reason: Skip,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The synced folder it was made from.
    pub source: PathBuf,
    /// What was left out to make it: stale once the folder says otherwise.
    pub exclusions: Exclusions,
    /// Parents come before their children.
    pub folders: Vec<NewFolder>,
    pub items: Vec<Item>,
    pub skipped: Vec<Skipped>,
    /// Where each archive folder used by the plan was: its parent and name.
    /// Applying checks they have not moved.
    pub known: HashMap<NodeId, (NodeId, LogicalName)>,
    /// Of those, the ones still on their way, with the operation creating
    /// each.
    pub creating: HashMap<NodeId, OperationId>,
    pub unchanged: u64,
    /// Files still with the content an earlier version was restored over
    /// (#115): left as they are, here and in the archive.
    pub held: Vec<String>,
    /// Restored versions whose file here surely changed or went away since:
    /// their holds are over.
    pub released: Vec<VersionId>,
    /// The loss of the folder's holds not made up for when it was checked.
    pub lost: Option<Uuid>,
    /// Already waiting to be uploaded.
    pub queued: u64,
    /// Temporary, hidden and system files, left out by rule.
    pub ignored: u64,
    /// Files and folders left out by the user's choice; a folder counts once.
    pub excluded: u64,
    /// Size of the files to upload.
    pub bytes: u64,
    /// What to remember: the files found equal here and in the archive, and
    /// those a rename of this plan took the place of.
    pub seen: Seen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScanError {
    #[error("the check was interrupted")]
    Cancelled,
    #[error("the folder cannot be read")]
    SourceUnreadable,
    #[error("the archive folder is no longer there")]
    TargetMissing,
    #[error("the archive folder is being changed")]
    TargetBusy,
}

/// The archive by folder and name key.
struct Archive<'a> {
    children: HashMap<(NodeId, NameKey), &'a TreeEntry>,
    pending: HashMap<(NodeId, NameKey), &'a PendingClaim>,
    edited: HashSet<NodeId>,
    trashed: HashSet<(NodeId, NameKey)>,
}

impl<'a> Archive<'a> {
    fn new(view: &'a SyncView) -> Self {
        let mut children = HashMap::new();
        for entry in &view.tree {
            if let (Some(parent), Some(name)) = (entry.node.parent_id, &entry.node.name) {
                children.insert((parent, name.key().clone()), entry);
            }
        }
        Self {
            children,
            pending: view
                .pending
                .iter()
                .filter_map(|claim| {
                    let (parent, name) = claim.place.as_ref()?;
                    Some(((*parent, name.key().clone()), claim))
                })
                .collect(),
            edited: view
                .pending
                .iter()
                .filter_map(|claim| claim.edited)
                .collect(),
            trashed: view
                .trashed
                .iter()
                .map(|(parent, name)| (*parent, name.key().clone()))
                .collect(),
        }
    }
}

struct Local {
    name: LogicalName,
    path: PathBuf,
    metadata: Metadata,
}

#[cfg(windows)]
fn attributes(metadata: &Metadata) -> u32 {
    std::os::windows::fs::MetadataExt::file_attributes(metadata)
}

/// Hidden or system, as the File Explorer folders leave alone.
fn hidden(name: &str, metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        let _ = name;
        attributes(metadata) & (0x2 | 0x4) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        name.starts_with('.')
    }
}

/// A cloud file whose content is not here (OneDrive and the like): reading it
/// would download it.
pub(super) fn online_only(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        // Offline, recall on open, recall on data access.
        attributes(metadata) & (0x1000 | 0x4_0000 | 0x40_0000) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

fn modified(metadata: &Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| u64::try_from(since.as_nanos()).ok())
        .unwrap_or(0)
}

struct Scan<'a> {
    archive: Archive<'a>,
    old: &'a HashCache,
    holds: HashMap<VersionId, &'a Hold>,
    exclude: Matcher,
    cache: HashCache,
    plan: Plan,
    cancel: &'a AtomicBool,
    seen: u64,
    progress: &'a mut dyn FnMut(u64),
    /// The archive files and folders something on this PC is at the name of,
    /// and the folders whose content was looked at.
    matched: HashSet<NodeId>,
    walked: HashSet<NodeId>,
}

struct Folder {
    path: PathBuf,
    relative: String,
    parent: ParentRef,
}

impl Scan<'_> {
    fn stop(&self) -> Result<(), ScanError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(ScanError::Cancelled);
        }
        Ok(())
    }

    fn skip(&mut self, relative: String, reason: Skip) {
        self.plan.skipped.push(Skipped { relative, reason });
    }

    /// The entries of one folder that may be synced, grouped by name key.
    fn list(&mut self, folder: &Folder) -> Result<BTreeMap<NameKey, Vec<Local>>, ()> {
        let mut entries: BTreeMap<NameKey, Vec<Local>> = BTreeMap::new();
        for entry in fs::read_dir(&folder.path).map_err(drop)? {
            let entry = entry.map_err(drop)?;
            let file_name = entry.file_name();
            let text = file_name.to_string_lossy().into_owned();
            let relative = join(&folder.relative, &text);
            let path = entry.path();
            // Before anything leaves it out: whatever is here at the name of
            // an archive file, however spelled, keeps it from being "gone".
            if let ParentRef::Existing(parent) | ParentRef::Pending { node: parent, .. } =
                folder.parent
                && let Ok(name) = LogicalName::new(text.as_str())
                && let Some(there) = self.archive.children.get(&(parent, name.key().clone()))
            {
                self.matched.insert(there.node.id);
            }
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                self.skip(relative, Skip::Unreadable);
                continue;
            };
            if temporary(&text) || hidden(&text, &metadata) {
                self.plan.ignored += 1;
                continue;
            }
            if self.exclude.excludes(&relative, metadata.is_dir()) {
                self.plan.excluded += 1;
                continue;
            }
            if is_link(&metadata) || !(metadata.is_file() || metadata.is_dir()) {
                self.skip(relative, Skip::Link);
                continue;
            }
            let Some(name) = file_name
                .to_str()
                .and_then(|name| LogicalName::new(name).ok())
            else {
                self.skip(relative, Skip::InvalidName);
                continue;
            };
            entries.entry(name.key().clone()).or_default().push(Local {
                name,
                path,
                metadata,
            });
        }
        Ok(entries)
    }

    /// The SHA-256 of a file, from the cache while size and time are those
    /// remembered, unless `fresh`. None when it cannot be read.
    fn hash(
        &mut self,
        fresh: bool,
        relative: &str,
        path: &Path,
        metadata: &Metadata,
    ) -> Result<Option<Hash256>, ScanError> {
        let size = metadata.len();
        let time = modified(metadata);
        if !fresh
            && let Some(cached) = self.old.get(relative)
            && cached.size == size
            && cached.modified == time
        {
            self.cache.insert(relative.to_owned(), *cached);
            return Ok(Some(cached.sha256));
        }
        let Ok(mut file) = fs::File::open(path) else {
            return Ok(None);
        };
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            self.stop()?;
            match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => hasher.update(&buffer[..count]),
                Err(_) => return Ok(None),
            }
        }
        let sha256 = Hash256::from_bytes(hasher.finalize().into());
        // Remembered only if the file did not change while it was read.
        if fs::symlink_metadata(path)
            .is_ok_and(|after| after.len() == size && modified(&after) == time)
        {
            self.cache.insert(
                relative.to_owned(),
                CachedHash {
                    size,
                    modified: time,
                    sha256,
                },
            );
        }
        Ok(Some(sha256))
    }

    /// The hold in force on an archive file, if any.
    fn hold(&self, entry: &TreeEntry) -> Option<&'_ Hold> {
        self.holds
            .get(&entry.version_id?)
            .copied()
            .filter(|hold| hold.node == entry.node.id)
    }

    fn file(&mut self, relative: String, local: Local, parent: ParentRef) -> Result<(), ScanError> {
        if online_only(&local.metadata) {
            self.skip(relative, Skip::OnlineOnly);
            return Ok(());
        }
        let size = local.metadata.len();
        if size > MAX_FILE_BYTES {
            self.skip(relative, Skip::TooLarge);
            return Ok(());
        }
        let key = local.name.key().clone();
        let folder = match parent {
            ParentRef::Existing(node) | ParentRef::Pending { node, .. } => Some(node),
            ParentRef::New(_) => None,
        };
        let mut change = Change::New { was_trashed: false };
        if let Some(folder) = folder {
            let place = (folder, key);
            if self.archive.pending.contains_key(&place) {
                self.plan.queued += 1;
                return Ok(());
            }
            if let Some(entry) = self.archive.children.get(&place).copied() {
                // Still here, however its name is spelled: never "gone".
                self.matched.insert(entry.node.id);
                if entry.node.kind == NodeKind::Directory {
                    self.skip(relative, Skip::KindClash);
                    return Ok(());
                }
                if self.archive.edited.contains(&entry.node.id) {
                    self.plan.queued += 1;
                    return Ok(());
                }
                let hold = self.hold(entry).cloned();
                // Another size needs no hash to differ, but a held file must be
                // readable and still for that to be sure.
                if entry.size == Some(size) || hold.is_some() {
                    let held = hold.is_some();
                    let sha256 = self.hash(held, &relative, &local.path, &local.metadata)?;
                    // A held file that changed while it was read is not
                    // surely another one: it is remembered only if it did not.
                    let Some(sha256) =
                        sha256.filter(|_| !held || self.cache.contains_key(&relative))
                    else {
                        self.skip(relative, Skip::Unreadable);
                        return Ok(());
                    };
                    if entry.sha256 != Some(sha256)
                        && hold
                            .iter()
                            .any(|hold| hold.replaced.contains(&(size, sha256)))
                    {
                        self.plan.held.push(relative);
                        return Ok(());
                    }
                    if entry.sha256 == Some(sha256) {
                        self.plan.released.extend(hold.map(|hold| hold.version));
                        self.plan.seen.insert(relative, (entry.node.id, sha256));
                        self.plan.unchanged += 1;
                        return Ok(());
                    }
                }
                self.plan.released.extend(hold.map(|hold| hold.version));
                change = Change::Modified {
                    node: entry.node.id,
                    revision: entry.node.revision,
                };
            } else {
                change = Change::New {
                    was_trashed: self.archive.trashed.contains(&place),
                };
            }
        }
        self.plan.bytes = self.plan.bytes.saturating_add(size);
        self.plan.items.push(Item {
            relative,
            source: local.path,
            name: local.name,
            parent,
            size,
            change,
            moved_from: None,
        });
        Ok(())
    }

    /// Where the files of a local folder go; None when it is left out.
    fn folder(&mut self, relative: &str, local: &Local, parent: ParentRef) -> Option<ParentRef> {
        let folder = match parent {
            ParentRef::Existing(node) | ParentRef::Pending { node, .. } => Some(node),
            ParentRef::New(_) => None,
        };
        if let Some(folder) = folder {
            let place = (folder, local.name.key().clone());
            if let Some(claim) = self.archive.pending.get(&place) {
                return match (claim.created, &claim.place) {
                    (Some((node, true)), Some((_, name))) => {
                        self.plan.known.insert(node, (folder, name.clone()));
                        self.plan.creating.insert(node, claim.operation);
                        Some(ParentRef::Pending {
                            node,
                            operation: claim.operation,
                        })
                    }
                    _ => {
                        self.skip(relative.to_owned(), Skip::Busy);
                        None
                    }
                };
            }
            if let Some(entry) = self.archive.children.get(&place).copied() {
                if entry.node.kind != NodeKind::Directory {
                    self.skip(relative.to_owned(), Skip::KindClash);
                    return None;
                }
                if self.archive.edited.contains(&entry.node.id) {
                    self.skip(relative.to_owned(), Skip::Busy);
                    return None;
                }
                let name = entry.node.name.clone()?;
                self.plan.known.insert(entry.node.id, (folder, name));
                return Some(ParentRef::Existing(entry.node.id));
            }
        }
        self.plan.folders.push(NewFolder {
            relative: relative.to_owned(),
            name: local.name.clone(),
            parent,
        });
        Some(ParentRef::New(self.plan.folders.len() - 1))
    }

    fn walk(&mut self, root: Folder) -> Result<(), ScanError> {
        let mut queue = std::collections::VecDeque::from([root]);
        // Breadth first, so that a new folder is listed after its parent.
        while let Some(folder) = queue.pop_front() {
            self.stop()?;
            let Ok(entries) = self.list(&folder) else {
                if folder.relative.is_empty() {
                    return Err(ScanError::SourceUnreadable);
                }
                self.skip(folder.relative, Skip::Unreadable);
                continue;
            };
            if let ParentRef::Existing(node) | ParentRef::Pending { node, .. } = folder.parent {
                self.walked.insert(node);
            }
            for mut group in entries.into_values() {
                if group.len() > 1 {
                    for local in group {
                        let relative = join(&folder.relative, local.name.as_str());
                        self.skip(relative, Skip::NameClash);
                    }
                    continue;
                }
                let Some(local) = group.pop() else {
                    continue;
                };
                let relative = join(&folder.relative, local.name.as_str());
                if local.metadata.is_dir() {
                    if let Some(parent) = self.folder(&relative, &local, folder.parent) {
                        queue.push_back(Folder {
                            path: local.path,
                            relative,
                            parent,
                        });
                    }
                } else {
                    self.file(relative, local, folder.parent)?;
                    self.seen += 1;
                    (self.progress)(self.seen);
                }
            }
        }
        Ok(())
    }
}

/// An archive file whose content was on this PC at `relative`, where nothing
/// is now.
struct Gone {
    relative: String,
    node: NodeId,
    parent: NodeId,
    name: NameKey,
    revision: Revision,
    sha256: Hash256,
}

/// Files of one size and content; only a single one can be told apart.
type ByContent<T> = HashMap<(u64, Hash256), (u64, T)>;

fn count<T>(by: &mut ByContent<T>, key: (u64, Hash256), value: T) {
    by.entry(key).or_insert((0, value)).0 += 1;
}

impl Scan<'_> {
    /// Which holds are over: those of the files found changed, and of those
    /// surely gone from this PC, so neither left out by the user nor below a
    /// folder that was not looked at. Only where the file was when restored.
    fn end_holds(
        &mut self,
        source: &Path,
        target: NodeId,
        view: &SyncView,
        parents: &HashMap<NodeId, &TreeEntry>,
    ) {
        let changed: HashSet<VersionId> = self.plan.released.drain(..).collect();
        for entry in &view.tree {
            let Some(hold) = self.hold(entry) else {
                continue;
            };
            let version = hold.version;
            let mut names = Vec::new();
            let mut looked_at = true;
            // How many names are below the nearest folder that is here.
            let mut matched = None;
            let mut current = entry;
            let below = loop {
                let (Some(name), Some(parent)) = (&current.node.name, current.node.parent_id)
                else {
                    break false;
                };
                names.push(name.as_str());
                if parent == target {
                    break true;
                }
                // Here, but left out: nothing below it is known to be gone.
                // Nor below one spelled otherwise here, where it is not looked
                // for.
                if self.matched.contains(&parent) {
                    looked_at &= self.walked.contains(&parent);
                    matched = matched.or(Some(names.len()));
                }
                match parents.get(&parent) {
                    Some(above) if names.len() <= view.tree.len() => current = above,
                    _ => break false,
                }
            };
            names.reverse();
            let relative = names.join("/");
            if let Some(under) = matched {
                looked_at &= !absent(&source.join(names[..names.len() - under].join("/")));
            }
            if !below || hold.path != path_in(view, parents, entry.node.id) {
                continue;
            }
            let gone = looked_at
                && !self.matched.contains(&entry.node.id)
                && !self.archive.edited.contains(&entry.node.id)
                && !self.exclude.excludes(&relative, false)
                && surely_gone(source, &relative);
            if gone || changed.contains(&version) {
                self.plan.released.push(version);
            }
        }
    }

    /// The files of the archive folder that are gone from this PC. Only one
    /// whose own content was last seen at that very path counts: a file that
    /// was never there, or differed, was not renamed from it.
    fn gone(
        &self,
        source: &Path,
        target: NodeId,
        view: &SyncView,
        seen: &Seen,
    ) -> Result<ByContent<Gone>, ScanError> {
        let mut gone = ByContent::new();
        if seen.is_empty() {
            return Ok(gone);
        }
        let mut below: HashMap<NodeId, Vec<&TreeEntry>> = HashMap::new();
        for entry in &view.tree {
            if let Some(parent) = entry.node.parent_id {
                below.entry(parent).or_default().push(entry);
            }
        }
        let mut folders = vec![(target, String::new())];
        while let Some((folder, path)) = folders.pop() {
            self.stop()?;
            for entry in below.get(&folder).into_iter().flatten() {
                let Some(name) = &entry.node.name else {
                    continue;
                };
                let relative = join(&path, name.as_str());
                if entry.node.kind == NodeKind::Directory {
                    // A folder that is here but was left out: nothing below
                    // it is known to be gone.
                    let left_out = self.matched.contains(&entry.node.id)
                        && !self.walked.contains(&entry.node.id);
                    if !left_out {
                        folders.push((entry.node.id, relative));
                    }
                    continue;
                }
                let (Some(size), Some(sha256)) = (entry.size, entry.sha256) else {
                    continue;
                };
                if seen.get(&relative) != Some(&(entry.node.id, sha256))
                    || self.matched.contains(&entry.node.id)
                    || self.archive.edited.contains(&entry.node.id)
                    // Left out by choice is not gone, even once removed here.
                    || self.exclude.excludes(&relative, false)
                {
                    continue;
                }
                // Only a file that is surely not there: one that cannot be
                // read is not gone.
                if absent(&source.join(&relative)) {
                    count(
                        &mut gone,
                        (size, sha256),
                        Gone {
                            relative,
                            node: entry.node.id,
                            parent: folder,
                            name: name.key().clone(),
                            revision: entry.node.revision,
                            sha256,
                        },
                    );
                }
            }
        }
        Ok(gone)
    }

    /// Turns a new file into a rename or a move when exactly one gone file
    /// has its content, and exactly one new file has that. Only within the
    /// folders the archive already has, and one of name and folder at a
    /// time; anything else is uploaded as new.
    fn relocate(
        &mut self,
        source: &Path,
        target: NodeId,
        view: &SyncView,
        parents: &HashMap<NodeId, &TreeEntry>,
        seen: &Seen,
    ) -> Result<(), ScanError> {
        let gone = self.gone(source, target, view, seen)?;
        if gone.is_empty() {
            return Ok(());
        }
        let sizes: HashSet<u64> = gone.keys().map(|(size, _)| *size).collect();
        let mut new: ByContent<(usize, Fingerprint)> = ByContent::new();
        for index in 0..self.plan.items.len() {
            self.stop()?;
            let item = &self.plan.items[index];
            if !sizes.contains(&item.size) || !matches!(item.change, Change::New { .. }) {
                continue;
            }
            let (relative, path, size) = (item.relative.clone(), item.source.clone(), item.size);
            let Some(before) = fingerprint(&path) else {
                continue;
            };
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            let Some(sha256) = self.hash(false, &relative, &path, &metadata)? else {
                continue;
            };
            // Changed while it was read: not known to be the same file.
            if before.0 == size && fingerprint(&path) == Some(before) {
                count(&mut new, (size, sha256), (index, before));
            }
        }
        for (content, (old_count, old)) in gone {
            self.stop()?;
            let Some(&(1, (index, seen_as))) = new.get(&content) else {
                continue;
            };
            if old_count != 1 {
                continue;
            }
            let item = &mut self.plan.items[index];
            let ParentRef::Existing(parent) = item.parent else {
                continue;
            };
            let (node, revision) = (old.node, old.revision);
            item.change = if parent == old.parent {
                Change::Renamed { node, revision }
            } else if *item.name.key() == old.name {
                Change::Moved { node, revision }
            } else {
                continue;
            };
            item.moved_from = Some(Origin {
                path: source.join(&old.relative),
                fingerprint: seen_as,
                parent: old.parent,
            });
            self.plan.bytes = self.plan.bytes.saturating_sub(item.size);
            // Remembered until applied, so that it is found again.
            self.plan
                .seen
                .insert(old.relative.clone(), (old.node, old.sha256));
            // The folders it leaves must stay where they are, like any other.
            let mut current = old.parent;
            while current != view.root && !self.plan.known.contains_key(&current) {
                let Some(entry) = parents.get(&current) else {
                    break;
                };
                let (Some(above), Some(name)) = (entry.node.parent_id, entry.node.name.clone())
                else {
                    break;
                };
                self.plan.known.insert(current, (above, name));
                current = above;
            }
        }
        Ok(())
    }
}

/// Whether nothing is at `path`; false when that cannot be told.
pub(super) fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| not_there(&error))
}

/// Windows also says "not found" of a drive or a computer that is gone, which
/// tells nothing of the file.
fn not_there(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
        && !(cfg!(windows) && matches!(error.raw_os_error(), Some(15 | 53 | 67)))
}

/// The path of `node` from the root of the archive.
pub fn path_in(
    view: &SyncView,
    entries: &HashMap<NodeId, &TreeEntry>,
    node: NodeId,
) -> Option<String> {
    let mut names = Vec::new();
    let mut current = node;
    while current != view.root {
        let entry = entries
            .get(&current)
            .filter(|_| names.len() < entries.len())?;
        names.push(entry.node.name.as_ref()?.as_str());
        current = entry.node.parent_id?;
    }
    names.reverse();
    Some(names.join("/"))
}

/// Whether a file is gone from a folder that is there. An empty folder may be
/// a disk that is not mounted.
fn surely_gone(source: &Path, relative: &str) -> bool {
    let path = source.join(relative);
    absent(&path)
        && path
            .ancestors()
            .skip(1)
            .take_while(|folder| folder.starts_with(source))
            .find(|folder| !absent(folder))
            .and_then(|folder| fs::read_dir(folder).ok())
            .is_some_and(|mut entries| entries.next().is_some())
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// Compares `source` with the archive folder `target` of `view`, but for what
/// `exclude` leaves out. `seen` is
/// what the last check found equal, to tell a renamed file from one never here;
/// `holds` the files restored in the archive since (#115).
/// Returns the plan and the hashes to remember. Blocks while it reads the
/// files; `progress` receives the number of files looked at.
#[allow(clippy::too_many_arguments)]
pub fn build(
    source: &Path,
    target: NodeId,
    view: &SyncView,
    cache: &HashCache,
    seen: &Seen,
    holds: &[Hold],
    exclude: &Exclusions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<(Plan, HashCache), ScanError> {
    let archive = Archive::new(view);
    // The target, and the folders above it, must stay where they are.
    let parents: HashMap<NodeId, &TreeEntry> = view
        .tree
        .iter()
        .map(|entry| (entry.node.id, entry))
        .collect();
    let mut plan = Plan {
        source: source.to_owned(),
        exclusions: exclude.clone(),
        ..Plan::default()
    };
    let mut current = target;
    let mut root = ParentRef::Existing(target);
    // A folder just made for this sync may still be on its way.
    if !parents.contains_key(&target)
        && let Some(claim) = view
            .pending
            .iter()
            .find(|claim| claim.created == Some((target, true)))
        && let Some((parent, name)) = &claim.place
    {
        plan.known.insert(target, (*parent, name.clone()));
        plan.creating.insert(target, claim.operation);
        root = ParentRef::Pending {
            node: target,
            operation: claim.operation,
        };
        current = *parent;
    }
    while current != view.root {
        let entry = parents
            .get(&current)
            .filter(|entry| entry.node.kind == NodeKind::Directory)
            .ok_or(ScanError::TargetMissing)?;
        if archive.edited.contains(&current) {
            return Err(ScanError::TargetBusy);
        }
        let (Some(parent), Some(name)) = (entry.node.parent_id, entry.node.name.clone()) else {
            return Err(ScanError::TargetMissing);
        };
        if plan.known.insert(current, (parent, name)).is_some() {
            return Err(ScanError::TargetMissing);
        }
        current = parent;
    }
    let mut scan = Scan {
        archive,
        old: cache,
        holds: holds.iter().map(|hold| (hold.version, hold)).collect(),
        exclude: exclude.matcher(),
        cache: HashCache::new(),
        plan,
        cancel,
        seen: 0,
        progress,
        matched: HashSet::new(),
        walked: HashSet::new(),
    };
    scan.walk(Folder {
        path: source.to_owned(),
        relative: String::new(),
        parent: root,
    })?;
    scan.end_holds(source, target, view, &parents);
    scan.relocate(source, target, view, &parents, seen)?;
    Ok((scan.plan, scan.cache))
}

#[cfg(test)]
mod tests;
