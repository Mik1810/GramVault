//! Rename, move, trash and restore (#18). Every command records an intention
//! with the expected revision; validation runs now for UI feedback and again
//! in the catalog before the event is frozen. Directory trash and restore are
//! persistent jobs whose active state is the lease on their subtree.
mod jobs;

pub use jobs::{JobProgress, JobRunner};

use crate::operations::OperationService;
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    content::ContentRef,
    downloads::DownloadChange,
    jobs::{Job, JobKind, NewJob},
    outbox::{DataPlan, Intention, OperationSnapshot, RequiredRevision},
};
use gramvault_domain::{
    BlobId, JobId, LogicalName, Node, NodeId, NodeKind, OperationId, Revision, VaultId, VersionId,
    commands::{Action, Command},
};
use gramvault_protocol::scalars::Timestamp;
use std::{path::PathBuf, time::SystemTime};

#[derive(Debug, thiserror::Error)]
pub enum OpsError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("a running job holds a lease on this part of the tree")]
    Leased { job: JobId },
    #[error("the node does not exist")]
    MissingNode,
    #[error("an earlier change to this node is not confirmed yet")]
    Unconfirmed,
    #[error("name reserved by an unconfirmed change in the folder")]
    NameReserved,
    #[error("the file changed after its versions were read")]
    VersionChanged,
    #[error("the version has the content the file already has")]
    VersionCurrent,
    #[error("the content of the version is no longer on the channel")]
    VersionUnavailable,
    #[error("more than 10000 nodes to purge at once")]
    TooMany,
}

impl From<gramvault_domain::DomainError> for OpsError {
    fn from(error: gramvault_domain::DomainError) -> Self {
        Self::Catalog(error.into())
    }
}

#[derive(Debug)]
pub enum Started {
    Operation(Box<OperationSnapshot>),
    Job(Job),
}

/// Where a restored node goes. Defaults keep its original parent and name;
/// a name collision is reported, never resolved by overwriting.
#[derive(Debug, Clone, Default)]
pub struct RestoreTarget {
    pub parent: Option<NodeId>,
    pub name: Option<LogicalName>,
}

#[derive(Clone)]
pub struct FileOps {
    catalog: CatalogHandle,
    vault: VaultId,
}

pub(crate) fn now() -> Result<Timestamp, CatalogError> {
    Timestamp::from_system_time(SystemTime::now()).ok_or(CatalogError::InvalidOptions)
}

/// Builds and submits one metadata intention. The command is validated first
/// so the caller learns about conflicts before anything is queued.
pub(crate) async fn submit(
    catalog: &CatalogHandle,
    command: Command,
    node: NodeId,
    revision: Revision,
) -> Result<OperationSnapshot, CatalogError> {
    catalog.validate(command.clone()).await?;
    let mut intention = Intention::new(command, DataPlan::None);
    intention.revisions.push(RequiredRevision {
        node_id: node,
        revision,
    });
    OperationService::new(catalog.clone())
        .submit(intention)
        .await
}

impl FileOps {
    pub fn new(catalog: CatalogHandle, vault: VaultId) -> Self {
        Self { catalog, vault }
    }

    async fn node(&self, id: NodeId) -> Result<Node, OpsError> {
        self.catalog
            .node(self.vault, id)
            .await?
            .ok_or(OpsError::MissingNode)
    }

    /// True when `ancestor` is on the parent chain of `node` (or is `node`).
    async fn within(&self, node: NodeId, ancestor: NodeId) -> Result<bool, OpsError> {
        let mut cursor = Some(node);
        for _ in 0..=4096 {
            let Some(id) = cursor else {
                return Ok(false);
            };
            if id == ancestor {
                return Ok(true);
            }
            // A job root that is not committed yet (an import) has no chain.
            cursor = match self.catalog.node(self.vault, id).await? {
                Some(node) => node.parent_id,
                None => return Ok(false),
            };
        }
        Err(CatalogError::Corrupt.into())
    }

    /// Rejects work that overlaps the subtree of an active job, including
    /// after a restart: the lease is the persisted job state.
    async fn guard(&self, nodes: &[NodeId]) -> Result<(), OpsError> {
        for job in self.catalog.active_jobs(self.vault).await? {
            for node in nodes {
                if self.within(*node, job.root).await? || self.within(job.root, *node).await? {
                    return Err(OpsError::Leased { job: job.job_id });
                }
            }
        }
        Ok(())
    }

    /// Edits wait for the channel in a queue, each checked against the
    /// confirmed catalog. Two edits of the same node, or two edits that give
    /// the same name in the same folder, would both pass that check and the
    /// later one would fail on the channel. Refuse it now instead: one
    /// unconfirmed edit per node and per name in a folder.
    async fn unconfirmed(
        &self,
        node: NodeId,
        target: Option<(NodeId, &LogicalName)>,
    ) -> Result<(), OpsError> {
        // One request for the whole queue (#27): the catalog reads every
        // pending intention and the nodes they touch in a single pass.
        for claim in self.catalog.pending_claims(self.vault).await? {
            if claim.edited == Some(node) {
                return Err(OpsError::Unconfirmed);
            }
            if let (Some((parent, name)), Some((target_parent, target_name))) =
                (claim.place, target)
                && parent == target_parent
                && name.key() == target_name.key()
            {
                return Err(OpsError::NameReserved);
            }
        }
        Ok(())
    }

    /// A new node may take `name` in `parent`: no unconfirmed edit uses it.
    pub async fn name_free(&self, parent: NodeId, name: &LogicalName) -> Result<(), OpsError> {
        self.unconfirmed(NodeId::new_random(), Some((parent, name)))
            .await
    }

    fn command(&self, action: Action) -> Command {
        Command {
            operation_id: OperationId::new_random(),
            vault_id: self.vault,
            action,
        }
    }

    /// Makes the content of an earlier `version` of `node` current again
    /// (#115): a new version that refers to the content already on the
    /// channel, so no data is sent and the history is kept. `seen` is the
    /// revision the user chose from: any change since then refuses it. The
    /// caller chooses the id of the version `added`, to hold the synced
    /// folders before the restore is queued.
    pub async fn restore_version(
        &self,
        node: NodeId,
        version: VersionId,
        seen: Revision,
        added: VersionId,
    ) -> Result<OperationSnapshot, OpsError> {
        self.unchanged(node, seen).await?;
        let content = self.version(node, version).await?;
        self.restore_content(node, content.blob_id, added, seen)
            .await
    }

    async fn version(&self, node: NodeId, version: VersionId) -> Result<ContentRef, OpsError> {
        match self
            .catalog
            .version_content(self.vault, node, version)
            .await
        {
            Err(CatalogError::NotFound) => Err(OpsError::VersionChanged),
            Err(CatalogError::Corrupt) => Err(OpsError::VersionUnavailable),
            content => Ok(content?),
        }
    }

    /// Queues the download of an earlier `version` of `node` into
    /// `destination`, with `label` in its name. False when the same one is
    /// already waiting.
    pub async fn download_version(
        &self,
        node: NodeId,
        version: VersionId,
        label: &str,
        destination: PathBuf,
        at: Timestamp,
    ) -> Result<bool, OpsError> {
        let name = self.node(node).await?.name.ok_or(OpsError::MissingNode)?;
        if !self.version(node, version).await?.usable() {
            return Err(OpsError::VersionUnavailable);
        }
        let name = LogicalName::new(crate::folders::paths::labelled(name.as_str(), label))
            .map_err(CatalogError::from)?;
        let change = DownloadChange::EnqueueVersion {
            node,
            version,
            name,
            destination,
            at,
        };
        Ok(self.catalog.change_download(self.vault, change).await? > 0)
    }

    /// Queues `content`, already on the channel, as the version `added` of
    /// `node`. A restore made again keeps both ids.
    pub async fn restore_content(
        &self,
        node: NodeId,
        content: BlobId,
        added: VersionId,
        seen: Revision,
    ) -> Result<OperationSnapshot, OpsError> {
        self.unchanged(node, seen).await?;
        self.editable(node).await?;
        if self.current_content(node).await? == Some(content) {
            return Err(OpsError::VersionCurrent);
        }
        if !self.content_usable(content).await? {
            return Err(OpsError::VersionUnavailable);
        }
        let action = Action::AddFileVersion {
            node_id: node,
            expected_revision: seen,
            version_id: added,
            blob_id: content,
        };
        Ok(submit(&self.catalog, self.command(action), node, seen).await?)
    }

    /// No job holds `node` and no edit of it waits for the channel.
    pub(crate) async fn editable(&self, node: NodeId) -> Result<(), OpsError> {
        self.guard(&[node]).await?;
        self.unconfirmed(node, None).await
    }

    async fn unchanged(&self, node: NodeId, seen: Revision) -> Result<(), OpsError> {
        if self.node(node).await?.revision != seen {
            return Err(OpsError::VersionChanged);
        }
        Ok(())
    }

    /// The content `node` has now; None when it cannot be told.
    pub(crate) async fn current_content(&self, node: NodeId) -> Result<Option<BlobId>, OpsError> {
        match self.catalog.node_content(self.vault, node).await {
            Ok(content) => Ok(Some(content.blob_id)),
            Err(CatalogError::NotFound | CatalogError::Corrupt) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Whether `content` can be used again without sending it.
    pub(crate) async fn content_usable(&self, content: BlobId) -> Result<bool, OpsError> {
        match self.catalog.blob_content(self.vault, content).await {
            Ok(content) => Ok(content.usable()),
            Err(CatalogError::NotFound | CatalogError::Corrupt) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Changes only the node's name: no data document is touched.
    pub async fn rename(
        &self,
        node: NodeId,
        name: LogicalName,
    ) -> Result<OperationSnapshot, OpsError> {
        let current = self.node(node).await?;
        self.guard(&[node]).await?;
        if let Some(parent) = current.parent_id {
            self.unconfirmed(node, Some((parent, &name))).await?;
        }
        let action = Action::Rename {
            node_id: node,
            expected_revision: current.revision,
            name,
        };
        Ok(submit(&self.catalog, self.command(action), node, current.revision).await?)
    }

    /// Changes only the parent pointer: descendants keep their rows and
    /// revisions. Cycles and the depth limit are checked over the subtree.
    pub async fn move_to(
        &self,
        node: NodeId,
        parent: NodeId,
    ) -> Result<OperationSnapshot, OpsError> {
        let current = self.node(node).await?;
        self.guard(&[node, parent]).await?;
        self.unconfirmed(node, current.name.as_ref().map(|name| (parent, name)))
            .await?;
        let action = Action::Move {
            node_id: node,
            expected_revision: current.revision,
            parent_id: parent,
        };
        Ok(submit(&self.catalog, self.command(action), node, current.revision).await?)
    }

    /// A file is trashed by one operation. A directory becomes a job that
    /// trashes its active descendants before the directory itself.
    pub async fn trash(&self, node: NodeId) -> Result<Started, OpsError> {
        let current = self.node(node).await?;
        self.guard(&[node]).await?;
        self.unconfirmed(node, None).await?;
        if current.kind == NodeKind::File {
            let action = Action::Trash {
                node_id: node,
                expected_revision: current.revision,
            };
            return Ok(Started::Operation(Box::new(
                submit(&self.catalog, self.command(action), node, current.revision).await?,
            )));
        }
        if current.trashed {
            return Err(CatalogError::from(gramvault_domain::DomainError::Conflict {
                node: Some(node),
                reason: gramvault_domain::errors::ConflictReason::TrashedNode,
            })
            .into());
        }
        let plan = self.catalog.active_subtree(self.vault, node).await?;
        let job = self
            .catalog
            .create_job(
                self.vault,
                NewJob {
                    job_id: JobId::new_random(),
                    kind: JobKind::Trash,
                    root: node,
                    source_job: None,
                    created_at: now()?,
                    items: plan,
                },
            )
            .await?;
        Ok(Started::Job(job))
    }

    /// Restores a node to its original place or to `target`. A directory
    /// restores, parents first, exactly the nodes its last trash job moved;
    /// nodes trashed earlier by other operations stay in the trash.
    pub async fn restore(&self, node: NodeId, target: RestoreTarget) -> Result<Started, OpsError> {
        let current = self.node(node).await?;
        let parent = match target.parent.or(current.parent_id) {
            Some(parent) => parent,
            None => return Err(OpsError::MissingNode),
        };
        let name = match target.name.or(current.name.clone()) {
            Some(name) => name,
            None => return Err(OpsError::MissingNode),
        };
        self.guard(&[node, parent]).await?;
        self.unconfirmed(node, Some((parent, &name))).await?;
        let action = Action::Restore {
            node_id: node,
            expected_revision: current.revision,
            parent_id: parent,
            name,
        };
        // Name collisions and trashed parents are reported here, before any job.
        self.catalog.validate(self.command(action.clone())).await?;
        let source = match current.kind {
            NodeKind::File => None,
            NodeKind::Directory => self.catalog.last_trash_job(self.vault, node).await?,
        };
        let Some(source) = source else {
            return Ok(Started::Operation(Box::new(
                submit(&self.catalog, self.command(action), node, current.revision).await?,
            )));
        };
        let mut plan: Vec<NodeId> = self
            .catalog
            .job_items(self.vault, source.job_id)
            .await?
            .into_iter()
            .filter(|item| item.state == gramvault_catalog::jobs::ItemState::Complete)
            .map(|item| item.node_id)
            .collect();
        plan.reverse(); // Trash ran children first; restore runs parents first.
        if plan.first() != Some(&node) {
            plan.retain(|id| *id != node);
            plan.insert(0, node);
        }
        let job = self
            .catalog
            .create_job(
                self.vault,
                NewJob {
                    job_id: JobId::new_random(),
                    kind: JobKind::Restore,
                    root: node,
                    source_job: Some(source.job_id),
                    created_at: now()?,
                    items: plan,
                },
            )
            .await?;
        // The root carries the chosen target; the runner adopts this operation.
        let command = Command {
            operation_id: jobs::planned_operation(job.job_id, node),
            vault_id: self.vault,
            action,
        };
        submit(&self.catalog, command, node, current.revision).await?;
        Ok(Started::Job(job))
    }

    /// Removes nodes in the trash from the archive: `roots` and everything
    /// below them, or the whole trash when `roots` is `None`. One operation
    /// per node, children before parents, each waiting for the previous one:
    /// a folder is purged only once it is empty. With `delete_remote`, data
    /// documents no other version uses are then deleted from the channel;
    /// otherwise they stay there.
    pub async fn purge(
        &self,
        roots: Option<Vec<NodeId>>,
        delete_remote: bool,
    ) -> Result<usize, OpsError> {
        let plan = self.catalog.purge_plan(self.vault, roots).await?;
        if plan.len() > MAX_PURGE {
            return Err(OpsError::TooMany);
        }
        let nodes: Vec<NodeId> = plan.iter().map(|(node, _)| *node).collect();
        self.guard(&nodes).await?;
        // One unconfirmed edit per node: a pending edit of any of them (a
        // restore, an earlier deletion) must be confirmed first.
        let planned: std::collections::HashSet<NodeId> = nodes.iter().copied().collect();
        let mut after = None;
        loop {
            let page = self
                .catalog
                .pending_operations(self.vault, after, 200)
                .await?;
            for item in &page.items {
                let op = self
                    .catalog
                    .operation(self.vault, item.operation_id)
                    .await?;
                let edited = match &op.intention.command.action {
                    Action::Rename { node_id, .. }
                    | Action::Move { node_id, .. }
                    | Action::Restore { node_id, .. }
                    | Action::Trash { node_id, .. }
                    | Action::AddFileVersion { node_id, .. }
                    | Action::Purge { node_id, .. } => Some(*node_id),
                    Action::CreateFile { .. } | Action::CreateDirectory { .. } => None,
                };
                if edited.is_some_and(|node| planned.contains(&node)) {
                    return Err(OpsError::Unconfirmed);
                }
            }
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        let mut previous = None;
        for (node, revision) in &plan {
            let command = self.command(Action::Purge {
                node_id: *node,
                expected_revision: *revision,
                delete_remote,
            });
            // Only the first can be checked now: the others become valid
            // once the nodes before them are gone.
            if previous.is_none() {
                self.catalog.validate(command.clone()).await?;
            }
            let id = command.operation_id;
            let mut intention = Intention::new(command, DataPlan::None);
            intention.revisions.push(RequiredRevision {
                node_id: *node,
                revision: *revision,
            });
            intention.dependencies.extend(previous);
            OperationService::new(self.catalog.clone())
                .submit(intention)
                .await?;
            previous = Some(id);
        }
        Ok(plan.len())
    }
}

/// Nodes one permanent deletion may cover.
const MAX_PURGE: usize = 10_000;
