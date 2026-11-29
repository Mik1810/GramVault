//! Rename, move, trash and restore (#18). Every command records an intention
//! with the expected revision; validation runs now for UI feedback and again
//! in the catalog before the event is frozen. Directory trash and restore are
//! persistent jobs whose active state is the lease on their subtree.
mod jobs;

pub use jobs::{JobProgress, JobRunner};

use crate::operations::OperationService;
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    jobs::{Job, JobKind, NewJob},
    outbox::{DataPlan, Intention, OperationSnapshot, RequiredRevision},
};
use gramvault_domain::{
    JobId, LogicalName, Node, NodeId, NodeKind, OperationId, Revision, VaultId,
    commands::{Action, Command},
};
use gramvault_protocol::scalars::Timestamp;
use std::time::SystemTime;

#[derive(Debug, thiserror::Error)]
pub enum OpsError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(
        "un'operazione in corso (caricamento di una cartella, cestino o ripristino) sta ancora usando questa parte dell'archivio: riprova quando è finita"
    )]
    Leased { job: JobId },
    #[error("the node does not exist")]
    MissingNode,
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

    fn command(&self, action: Action) -> Command {
        Command {
            operation_id: OperationId::new_random(),
            vault_id: self.vault,
            action,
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
}
