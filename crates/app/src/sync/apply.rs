//! Queues one block of a confirmed plan (#96), and stops what is not sent
//! yet. Only what the preview showed is applied: an entry whose place in the
//! archive or file on this PC changed since is left out.
use super::{
    auto::{Fingerprint, fingerprint},
    plan::{absent, online_only},
};
use crate::{
    operations::OperationService,
    transfers::{CancelService, StagingError, UploadError, UploadService, is_link, reach::Found},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    outbox::{DataPlan, FailureCode, Intention, OperationState, PendingClaim},
};
use gramvault_domain::{
    BlobId, DomainError, Hash256, LogicalName, NodeId, NodeKind, OperationId, VaultId, VersionId,
    commands::{Action, Command},
    nodes::Revision,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Instant,
};

/// Entries and operations one block may carry.
pub const MAX_BLOCK_ENTRIES: usize = 200;
pub const MAX_WATCHED: usize = 1000;

/// An archive folder as the preview saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub node: NodeId,
    pub parent: NodeId,
    pub name: String,
    /// The operation creating it, if it was not in the archive yet.
    pub creating: Option<OperationId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    Folder,
    NewFile {
        source: PathBuf,
    },
    NewVersion {
        source: PathBuf,
        revision: Revision,
    },
    /// The file takes the entry's name, in the folder it is in.
    /// `from` and `to` are where it was and is on this PC.
    Rename {
        revision: Revision,
        from: PathBuf,
        to: PathBuf,
        fingerprint: Fingerprint,
    },
    /// The file goes to the entry's folder, with its name.
    Move {
        revision: Revision,
        old_parent: NodeId,
        from: PathBuf,
        to: PathBuf,
        fingerprint: Fingerprint,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub operation: OperationId,
    /// The folder creation this entry waits for.
    pub depends_on: Option<OperationId>,
    pub parent: NodeId,
    /// The node to create, or the file that gets new content.
    pub node: NodeId,
    pub name: String,
    /// The archive folders above that already existed.
    pub chain: Vec<Link>,
    pub content: Content,
}

/// A queued operation of this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    pub operation: OperationId,
    pub depends_on: Option<OperationId>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// The synced folder, looked at before its files are.
    #[serde(default)]
    pub source: Option<PathBuf>,
    pub entries: Vec<Entry>,
    pub watch: Vec<Watched>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reached {
    Yes,
    /// It does not answer: nothing is decided about its files.
    NotYet,
    Away,
}

impl Block {
    /// What the block reads on this PC.
    pub fn sources(&self) -> impl Iterator<Item = &Path> {
        self.entries
            .iter()
            .filter_map(|entry| match &entry.content {
                Content::Folder | Content::Rename { .. } | Content::Move { .. } => None,
                Content::NewFile { source } | Content::NewVersion { source, .. } => {
                    Some(source.as_path())
                }
            })
            .chain(self.source.as_deref())
    }

    /// Whether its files can be looked at now, without waiting for them.
    async fn reach(&self, upload: &UploadService) -> Reached {
        let Some(source) = &self.source else {
            return Reached::Yes;
        };
        match upload.look(source).await {
            None => Reached::NotYet,
            Some(Found::Away) => Reached::Away,
            Some(Found::Folder | Found::Other) => Reached::Yes,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockResult {
    /// The entries handled, in order: `None` queued, otherwise why not. The
    /// others are for the next block.
    pub handled: Vec<(OperationId, Option<String>)>,
    /// The watched operations that ended: true when confirmed.
    pub finished: Vec<(OperationId, bool)>,
    /// Of those not confirmed, the ones that failed rather than were
    /// cancelled, with the size and SHA-256 of what was staged, if it was.
    #[serde(default)]
    pub failed: Vec<(OperationId, Option<(u64, Hash256)>)>,
    /// For each upload queued, its file as it was taken.
    #[serde(default)]
    pub attempted: Vec<(OperationId, Fingerprint)>,
    /// The synced folder is not there now: what is not said above stays for
    /// another sync.
    #[serde(default)]
    pub away: bool,
}

async fn state(
    catalog: &CatalogHandle,
    vault: VaultId,
    operation: OperationId,
) -> Result<Option<OperationState>, CatalogError> {
    match catalog.operation(vault, operation).await {
        Ok(op) => Ok(Some(op.state)),
        Err(CatalogError::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

fn ended(state: OperationState) -> bool {
    matches!(
        state,
        OperationState::Complete | OperationState::Failed | OperationState::Cancelled
    )
}

/// What the queue holds, by node edited and by place taken.
struct Queue {
    edited: HashSet<NodeId>,
    places: HashSet<(NodeId, String)>,
}

impl Queue {
    fn new(claims: &[PendingClaim]) -> Self {
        Self {
            edited: claims.iter().filter_map(|claim| claim.edited).collect(),
            places: claims
                .iter()
                .filter_map(|claim| claim.place.as_ref())
                .map(|(parent, name)| (*parent, name.key().as_str().to_owned()))
                .collect(),
        }
    }
}

/// Whether the folders above an entry are still where the preview saw them.
async fn chain_holds(
    catalog: &CatalogHandle,
    vault: VaultId,
    chain: &[Link],
    queue: &Queue,
) -> Result<bool, CatalogError> {
    for link in chain {
        let holds = match catalog.node(vault, link.node).await? {
            Some(node) => {
                !node.trashed
                    && node.parent_id == Some(link.parent)
                    && node.name.as_ref().map(LogicalName::as_str) == Some(link.name.as_str())
            }
            // Not there yet: its creation must still be on the way.
            None => match link.creating {
                Some(operation) => state(catalog, vault, operation)
                    .await?
                    .is_some_and(|state| !ended(state)),
                None => false,
            },
        };
        if !holds || queue.edited.contains(&link.node) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the file on this PC can still be read for upload. Its content may
/// have changed since the preview: the newest is what a sync uploads.
fn source_holds(source: &Path) -> Result<(), &'static str> {
    crate::transfers::reach::touch(source);
    let metadata = std::fs::symlink_metadata(source).map_err(|_| "changed_on_pc")?;
    if is_link(&metadata) || !metadata.is_file() {
        return Err("changed_on_pc");
    }
    if online_only(&metadata) {
        return Err("online_only");
    }
    Ok(())
}

async fn queue_entry(
    catalog: &CatalogHandle,
    upload: &UploadService,
    vault: VaultId,
    entry: &Entry,
    queue: &mut Queue,
) -> Result<Option<&'static str>, CatalogError> {
    // A block sent twice queues nothing twice.
    if state(catalog, vault, entry.operation).await?.is_some() {
        return Ok(None);
    }
    if let Some(parent) = entry.depends_on
        && !matches!(state(catalog, vault, parent).await?, Some(state)
            if !matches!(state, OperationState::Failed | OperationState::Cancelled))
    {
        return Ok(Some("parent_failed"));
    }
    if !chain_holds(catalog, vault, &entry.chain, queue).await? {
        return Ok(Some("changed"));
    }
    let Ok(name) = LogicalName::new(entry.name.as_str()) else {
        return Ok(Some("invalid_name"));
    };
    let place = (entry.parent, name.key().as_str().to_owned());
    let (action, source) = match &entry.content {
        Content::Folder => (
            Action::CreateDirectory {
                node_id: entry.node,
                parent_id: entry.parent,
                name,
            },
            None,
        ),
        Content::NewFile { source } => {
            if let Err(reason) = source_holds(source) {
                return Ok(Some(reason));
            }
            (
                Action::CreateFile {
                    node_id: entry.node,
                    parent_id: entry.parent,
                    name,
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
                Some(source),
            )
        }
        Content::NewVersion { source, revision } => {
            if let Err(reason) = source_holds(source) {
                return Ok(Some(reason));
            }
            if queue.edited.contains(&entry.node) {
                return Ok(Some("queued"));
            }
            let same = catalog.node(vault, entry.node).await?.is_some_and(|node| {
                !node.trashed
                    && node.kind == NodeKind::File
                    && node.parent_id == Some(entry.parent)
                    && node.revision == *revision
            });
            if !same {
                return Ok(Some("changed"));
            }
            (
                Action::AddFileVersion {
                    node_id: entry.node,
                    expected_revision: *revision,
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
                Some(source),
            )
        }
        Content::Rename {
            revision,
            from,
            to,
            fingerprint: seen,
        }
        | Content::Move {
            revision,
            from,
            to,
            fingerprint: seen,
            ..
        } => {
            // Still the same evidence: nothing back at the old place, and the
            // file at the new one as it was read.
            if !absent(from) || fingerprint(to) != Some(*seen) {
                return Ok(Some("changed_on_pc"));
            }
            if queue.edited.contains(&entry.node) {
                return Ok(Some("queued"));
            }
            // The folder it is taken from: the one the preview saw.
            let (renames, taken_from) = match &entry.content {
                Content::Move { old_parent, .. } => (false, *old_parent),
                _ => (true, entry.parent),
            };
            let same = catalog.node(vault, entry.node).await?.is_some_and(|node| {
                !node.trashed
                    && node.kind == NodeKind::File
                    && node.revision == *revision
                    && node.parent_id == Some(taken_from)
                    && (renames || node.name.as_ref().map(LogicalName::key) == Some(name.key()))
            });
            if !same {
                return Ok(Some("changed"));
            }
            let action = if renames {
                Action::Rename {
                    node_id: entry.node,
                    expected_revision: *revision,
                    name,
                }
            } else {
                Action::Move {
                    node_id: entry.node,
                    expected_revision: *revision,
                    parent_id: entry.parent,
                }
            };
            (action, None)
        }
    };
    // Whether the entry takes a name in a folder.
    let takes = !matches!(entry.content, Content::NewVersion { .. });
    if takes && queue.places.contains(&place) {
        return Ok(Some("queued"));
    }
    let command = Command {
        operation_id: entry.operation,
        vault_id: vault,
        action,
    };
    // A folder still waiting cannot be checked against: the chain above it
    // was, and the channel applies the same rules.
    if entry.depends_on.is_none() {
        match catalog.validate(command.clone()).await {
            Ok(_) => {}
            Err(CatalogError::Domain(DomainError::ReadOnly { reason })) => {
                return Err(DomainError::ReadOnly { reason }.into());
            }
            Err(CatalogError::Domain(_)) => return Ok(Some("changed")),
            Err(error) => return Err(error),
        }
    }
    let data = match source {
        Some(source) => DataPlan::Upload {
            source: source.clone(),
        },
        None => DataPlan::None,
    };
    let mut intention = Intention::new(command, data);
    intention.dependencies.extend(entry.depends_on);
    let submitted = if source.is_some() {
        match upload.submit(intention).await {
            Ok(_) => Ok(None),
            Err(UploadError::Staging(StagingError::Budget | StagingError::Full)) => {
                Ok(Some("no_space"))
            }
            Err(UploadError::Staging(StagingError::Io)) => Ok(Some("in_use")),
            Err(UploadError::Staging(_)) => Ok(Some("changed_on_pc")),
            Err(UploadError::Catalog(error)) => Err(error),
            Err(UploadError::Remote(_) | UploadError::Worker) => Ok(Some("unreadable")),
        }
    } else {
        OperationService::new(catalog.clone())
            .submit(intention)
            .await
            .map(|_| None)
    };
    if matches!(submitted, Ok(None)) {
        if takes {
            queue.places.insert(place);
        }
        if !matches!(entry.content, Content::Folder | Content::NewFile { .. }) {
            queue.edited.insert(entry.node);
        }
    }
    submitted
}

/// Queues the entries of `block` until `deadline`, at least one, and reports
/// which watched operations ended.
pub async fn apply(
    catalog: &CatalogHandle,
    upload: &UploadService,
    vault: VaultId,
    block: &Block,
    deadline: Instant,
) -> Result<BlockResult, CatalogError> {
    // A lost fork makes the archive read-only: what is queued stays for the
    // realignment, and the run must not wait for it.
    if let Some(reason) = catalog.vault(vault).await?.read_only {
        return Err(DomainError::ReadOnly { reason }.into());
    }
    let mut result = BlockResult::default();
    let mut reached = None;
    for watched in &block.watch {
        match state(catalog, vault, watched.operation).await? {
            Some(state) if ended(state) => {
                if state == OperationState::Failed {
                    let failed = catalog.operation(vault, watched.operation).await?;
                    // Not the file's fault when its folder is not there.
                    if matches!(
                        failed.failure,
                        Some(FailureCode::SourceUnreadable | FailureCode::SourceChanged)
                    ) {
                        if reached.is_none() {
                            reached = Some(block.reach(upload).await);
                        }
                        if reached != Some(Reached::Yes) {
                            continue;
                        }
                    }
                    let staged = failed
                        .transfer
                        .and_then(|transfer| Some((transfer.size?, transfer.sha256?)));
                    result.failed.push((watched.operation, staged));
                }
                result
                    .finished
                    .push((watched.operation, state == OperationState::Complete));
            }
            None => result.finished.push((watched.operation, false)),
            Some(_) => {}
        }
    }
    let reads = |entry: &Entry| !matches!(entry.content, Content::Folder);
    if reached.is_none() && block.entries.iter().any(reads) {
        reached = Some(block.reach(upload).await);
    }
    result.away = reached == Some(Reached::Away);
    if block.entries.is_empty() || reached.is_some_and(|reached| reached != Reached::Yes) {
        return Ok(result);
    }
    let mut queue = Queue::new(&catalog.pending_claims(vault).await?);
    for entry in &block.entries {
        let taken = match &entry.content {
            Content::NewFile { source } | Content::NewVersion { source, .. } => fingerprint(source),
            _ => None,
        };
        let reason = queue_entry(catalog, upload, vault, entry, &mut queue).await?;
        // The folder may have gone since it was looked at.
        if matches!(reason, Some("changed_on_pc" | "in_use" | "unreadable")) {
            let reached = block.reach(upload).await;
            if reached != Reached::Yes {
                result.away = reached == Reached::Away;
                break;
            }
        }
        if reason.is_none()
            && let Some(taken) = taken
        {
            result.attempted.push((entry.operation, taken));
        }
        result
            .handled
            .push((entry.operation, reason.map(str::to_owned)));
        if Instant::now() >= deadline {
            break;
        }
    }
    Ok(result)
}

/// What each unfinished operation waits for.
async fn dependencies(
    catalog: &CatalogHandle,
    vault: VaultId,
) -> Result<HashMap<OperationId, Vec<OperationId>>, CatalogError> {
    let mut waiting = HashMap::new();
    let mut after = None;
    loop {
        let page = catalog.pending_operations(vault, after, 1000).await?;
        for item in &page.items {
            let op = catalog.operation(vault, item.operation_id).await?;
            waiting.insert(item.operation_id, op.intention.dependencies);
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(waiting),
        }
    }
}

/// "Stop": cancels what is not being sent yet. `operations` are in queue
/// order; they are taken from the last, so files go before their folder, and
/// a folder something still waits for stays, whichever run queued it.
pub async fn stop(
    catalog: &CatalogHandle,
    cancel: &CancelService,
    vault: VaultId,
    operations: &[Watched],
) -> Result<u64, CatalogError> {
    let waiting = dependencies(catalog, vault).await?;
    let mut needed: HashMap<OperationId, u64> = HashMap::new();
    for dependency in waiting.values().flatten() {
        *needed.entry(*dependency).or_default() += 1;
    }
    let mut cancelled = 0;
    for watched in operations.iter().rev() {
        let current = state(catalog, vault, watched.operation).await?;
        let unsent = matches!(
            current,
            Some(OperationState::Queued | OperationState::Preparing)
        );
        if !unsent
            || needed
                .get(&watched.operation)
                .is_some_and(|count| *count > 0)
        {
            continue;
        }
        cancel.cancel(watched.operation).await?;
        cancelled += 1;
        for dependency in waiting.get(&watched.operation).into_iter().flatten() {
            if let Some(count) = needed.get_mut(dependency) {
                *count -= 1;
            }
        }
    }
    Ok(cancelled)
}

/// Whether a failed or cancelled new version may be queued again: the file
/// is as it was then and nothing else is changing it. Otherwise newer content
/// would be replaced by older.
pub async fn version_may_be_retried(
    catalog: &CatalogHandle,
    vault: VaultId,
    node: NodeId,
    expected: Revision,
) -> Result<bool, CatalogError> {
    let same = catalog
        .node(vault, node)
        .await?
        .is_some_and(|node| !node.trashed && node.revision == expected);
    Ok(same
        && !catalog
            .pending_claims(vault)
            .await?
            .iter()
            .any(|claim| claim.edited == Some(node)))
}
