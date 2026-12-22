//! What "Sync now" would do: the folder of this PC against the folder of the
//! archive. The archive is the truth: a file is new when nothing is at its
//! path, modified when the size or the SHA-256 differ.
use super::state::{CachedHash, HashCache};
use crate::{mirror::temporary, transfers::is_link, vault::MAX_FILE_BYTES};
use gramvault_catalog::{
    outbox::PendingClaim,
    queries::{sync::SyncView, tree::TreeEntry},
};
use gramvault_domain::{
    Hash256, LogicalName, NameKey, NodeId, NodeKind, OperationId, nodes::Revision,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub relative: String,
    pub source: PathBuf,
    pub name: LogicalName,
    pub parent: ParentRef,
    pub size: u64,
    pub change: Change,
}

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
    /// Already waiting to be uploaded.
    pub queued: u64,
    /// Temporary, hidden and system files, left out by rule.
    pub ignored: u64,
    /// Size of the files in `items`.
    pub bytes: u64,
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
    cache: HashCache,
    plan: Plan,
    cancel: &'a AtomicBool,
    seen: u64,
    progress: &'a mut dyn FnMut(u64),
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
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                self.skip(relative, Skip::Unreadable);
                continue;
            };
            if temporary(&text) || hidden(&text, &metadata) {
                self.plan.ignored += 1;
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
    /// remembered. None when it cannot be read.
    fn hash(&mut self, relative: &str, local: &Local) -> Result<Option<Hash256>, ScanError> {
        let size = local.metadata.len();
        let time = modified(&local.metadata);
        if let Some(cached) = self.old.get(relative)
            && cached.size == size
            && cached.modified == time
        {
            self.cache.insert(relative.to_owned(), *cached);
            return Ok(Some(cached.sha256));
        }
        let Ok(mut file) = fs::File::open(&local.path) else {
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
        if fs::symlink_metadata(&local.path)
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
                if entry.node.kind == NodeKind::Directory {
                    self.skip(relative, Skip::KindClash);
                    return Ok(());
                }
                if self.archive.edited.contains(&entry.node.id) {
                    self.plan.queued += 1;
                    return Ok(());
                }
                // Another size needs no hash to differ.
                if entry.size == Some(size) {
                    let Some(sha256) = self.hash(&relative, &local)? else {
                        self.skip(relative, Skip::Unreadable);
                        return Ok(());
                    };
                    if entry.sha256 == Some(sha256) {
                        self.plan.unchanged += 1;
                        return Ok(());
                    }
                }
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

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// Compares `source` with the archive folder `target` of `view`. Returns the
/// plan and the hashes to remember. Blocks while it reads the files;
/// `progress` receives the number of files looked at.
pub fn build(
    source: &Path,
    target: NodeId,
    view: &SyncView,
    cache: &HashCache,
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
    let mut plan = Plan::default();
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
        cache: HashCache::new(),
        plan,
        cancel,
        seen: 0,
        progress,
    };
    scan.walk(Folder {
        path: source.to_owned(),
        relative: String::new(),
        parent: root,
    })?;
    Ok((scan.plan, scan.cache))
}

#[cfg(test)]
mod tests;
