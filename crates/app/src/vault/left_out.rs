//! STORAGE-03, phase 3: the changes of this PC that a realignment left out,
//! listed for the window and made again on request as new operations,
//! checked against the catalog as it is now.
//!
//! A rename or a move of a node that a left-out change created is folded into
//! that creation (the folder or file is made again with its last name and
//! place). A folder made again gets a new node; the files left out below it
//! go into the new one, queued after it like a folder import. A name taken
//! in the meantime gets a number, never a replacement. What cannot be made
//! again (the node is gone, the source file is no longer on this PC, the
//! folder is in the trash) stays in the list with its reason; a change the
//! other PC also touched starts unselected.
use super::{LiveVault, VaultError, precondition_cause};
use crate::operations::OperationService;
use crate::usecases::{FileOps, OpsError};
use gramvault_catalog::{
    CatalogError,
    left_out::LeftOutEntry,
    outbox::{DataPlan, Intention},
};
use gramvault_domain::{
    LogicalName, NodeId, NodeKind, OperationId,
    commands::{Action, Command},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, SystemTime},
};

/// The list stays a week after the realignment, then goes.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Numbered names tried for a name taken in the meantime: «foto (2).png».
const MAX_NUMBER: u32 = 99;

/// One change left out, read again from its intention.
#[derive(Debug, Clone)]
pub(crate) struct Change {
    pub entry: LeftOutEntry,
    pub action: Action,
    pub source: Option<PathBuf>,
    /// Later changes folded into this one (a rename or a move of the node it
    /// creates); they go with it.
    pub folded: Vec<OperationId>,
}

/// What the window may do with a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Ready,
    /// The other PC changed the node too: offered, but unselected at first.
    Changed,
    Blocked(&'static str),
}

/// The changes in their order, with renames and moves of nodes they create
/// folded in. An intention that does not parse is kept as «not repeatable».
pub(crate) fn fold(entries: Vec<LeftOutEntry>) -> Vec<Change> {
    let mut changes: Vec<Change> = Vec::new();
    let mut created: HashMap<NodeId, usize> = HashMap::new();
    for entry in entries {
        let Ok(intention) = serde_json::from_str::<Intention>(&entry.payload_json) else {
            changes.push(Change {
                action: Action::Purge {
                    node_id: NodeId::new_random(),
                    expected_revision: gramvault_domain::Revision::ONE,
                    delete_remote: false,
                },
                source: None,
                folded: Vec::new(),
                entry,
            });
            continue;
        };
        let source = match intention.data {
            DataPlan::Upload { source } => Some(source),
            DataPlan::None => None,
        };
        let action = intention.command.action;
        let folded_into = match &action {
            Action::Rename { node_id, .. } | Action::Move { node_id, .. } => {
                created.get(node_id).copied()
            }
            _ => None,
        };
        if let Some(index) = folded_into {
            let target = &mut changes[index];
            match (&mut target.action, &action) {
                (
                    Action::CreateDirectory { name, .. } | Action::CreateFile { name, .. },
                    Action::Rename { name: new, .. },
                ) => *name = new.clone(),
                (
                    Action::CreateDirectory { parent_id, .. }
                    | Action::CreateFile { parent_id, .. },
                    Action::Move { parent_id: new, .. },
                ) => *parent_id = *new,
                _ => {}
            }
            target.folded.push(entry.operation_id);
            continue;
        }
        if let Action::CreateDirectory { node_id, .. } | Action::CreateFile { node_id, .. } =
            &action
        {
            created.insert(*node_id, changes.len());
        }
        changes.push(Change {
            entry,
            action,
            source,
            folded: Vec::new(),
        });
    }
    changes
}

/// The window's name of a kind.
fn kind(action: &Action) -> &'static str {
    match action {
        Action::CreateDirectory { .. } => "folder",
        Action::CreateFile { .. } => "upload",
        Action::AddFileVersion { .. } => "version",
        Action::Rename { .. } => "rename",
        Action::Move { .. } => "move",
        Action::Trash { .. } => "trash",
        Action::Restore { .. } => "restore",
        Action::Purge { .. } => "other",
    }
}

/// `name` with a number before its extension; 1 is the name itself.
pub(crate) fn numbered(name: &LogicalName, number: u32, file: bool) -> Option<LogicalName> {
    if number <= 1 {
        return Some(name.clone());
    }
    let text = name.as_str();
    let numbered = match text.rsplit_once('.') {
        Some((stem, extension)) if file && !stem.is_empty() => {
            format!("{stem} ({number}).{extension}")
        }
        _ => format!("{text} ({number})"),
    };
    LogicalName::new(&numbered).ok()
}

/// Stable code of why a change could not be made again, for the window.
fn reason(error: &VaultError) -> &'static str {
    match error {
        VaultError::Catalog(CatalogError::Domain(error))
        | VaultError::Ops(OpsError::Catalog(CatalogError::Domain(error))) => {
            precondition_cause(error)
        }
        VaultError::Ops(OpsError::NameReserved) => "name_taken",
        VaultError::Ops(OpsError::Unconfirmed) => "unconfirmed",
        VaultError::Ops(OpsError::Leased { .. }) => "leased",
        VaultError::Ops(OpsError::MissingNode)
        | VaultError::Catalog(CatalogError::NotFound)
        | VaultError::Ops(OpsError::Catalog(CatalogError::NotFound)) => "missing",
        VaultError::SourceMissing => "source_missing",
        VaultError::Staging(crate::transfers::StagingError::Budget) => "no_space",
        VaultError::Staging(_) => "in_use",
        _ => "failed",
    }
}

fn upload_error(error: crate::transfers::UploadError) -> VaultError {
    use crate::transfers::UploadError;
    match error {
        UploadError::Staging(error) => error.into(),
        UploadError::Catalog(error) => error.into(),
        UploadError::Remote(error) => VaultError::Remote(error),
        UploadError::Worker => VaultError::Io,
    }
}

fn source_present(source: Option<&PathBuf>) -> bool {
    source.is_some_and(|source| {
        std::fs::symlink_metadata(source)
            .is_ok_and(|metadata| !crate::transfers::is_link(&metadata) && metadata.is_file())
    })
}

impl LiveVault {
    async fn changes(&self) -> Result<Vec<Change>, VaultError> {
        let before = gramvault_protocol::scalars::Timestamp::from_system_time(
            SystemTime::now()
                .checked_sub(KEPT_FOR)
                .ok_or(VaultError::Io)?,
        )
        .ok_or(VaultError::Io)?;
        let list = self
            .handle()
            .list_left_out(self.vault(), before.as_str().to_owned())
            .await?;
        for operation in &list.applied {
            // Its event is on the branch set aside: never expected.
            tracing::warn!(event = "left_out_already_applied", operation = %operation.as_uuid());
        }
        Ok(fold(list.entries))
    }

    /// True when `node` or one of its folders is in the trash.
    async fn in_trash(&self, node: NodeId) -> Result<bool, VaultError> {
        let mut cursor = Some(node);
        for _ in 0..=4096 {
            let Some(id) = cursor else {
                return Ok(false);
            };
            match self.handle().node(self.vault(), id).await? {
                Some(node) if node.trashed => return Ok(true),
                Some(node) => cursor = node.parent_id,
                None => return Ok(false),
            }
        }
        Err(CatalogError::Corrupt.into())
    }

    /// Why a new node cannot go below `parent`, if it cannot.
    async fn place(
        &self,
        parent: NodeId,
        created: &HashSet<NodeId>,
    ) -> Result<Option<&'static str>, VaultError> {
        if created.contains(&parent) {
            return Ok(None);
        }
        Ok(match self.handle().node(self.vault(), parent).await? {
            None => Some("missing"),
            Some(node) if node.kind != NodeKind::Directory => Some("not_folder"),
            Some(_) if self.in_trash(parent).await? => Some("in_trash"),
            Some(_) => None,
        })
    }

    async fn state(&self, change: &Change, created: &HashSet<NodeId>) -> Result<State, VaultError> {
        use State::{Blocked, Changed, Ready};
        let placed = |reason: Option<&'static str>| reason.map_or(Ready, Blocked);
        let node_id = match &change.action {
            Action::CreateDirectory { parent_id, .. } => {
                return Ok(placed(self.place(*parent_id, created).await?));
            }
            Action::CreateFile { parent_id, .. } => {
                if !source_present(change.source.as_ref()) {
                    return Ok(Blocked("source_missing"));
                }
                return Ok(placed(self.place(*parent_id, created).await?));
            }
            Action::Purge { .. } => return Ok(Blocked("not_repeatable")),
            Action::AddFileVersion { node_id, .. }
            | Action::Rename { node_id, .. }
            | Action::Move { node_id, .. }
            | Action::Trash { node_id, .. }
            | Action::Restore { node_id, .. } => *node_id,
        };
        // A change to a node made again here waits for the next block.
        if created.contains(&node_id) {
            return Ok(Blocked("not_yet"));
        }
        let Some(node) = self.handle().node(self.vault(), node_id).await? else {
            return Ok(Blocked("missing"));
        };
        let in_trash = self.in_trash(node_id).await?;
        let (expected, blocked) = match &change.action {
            Action::AddFileVersion {
                expected_revision, ..
            } => (
                *expected_revision,
                if in_trash {
                    Some("in_trash")
                } else if !source_present(change.source.as_ref()) {
                    Some("source_missing")
                } else {
                    None
                },
            ),
            Action::Rename {
                expected_revision,
                name,
                ..
            } => (
                *expected_revision,
                if in_trash {
                    Some("in_trash")
                } else if node.name.as_ref().is_some_and(|current| current == name) {
                    Some("already")
                } else {
                    None
                },
            ),
            Action::Move {
                expected_revision,
                parent_id,
                ..
            } => (
                *expected_revision,
                if in_trash {
                    Some("in_trash")
                } else if node.parent_id == Some(*parent_id) {
                    Some("already")
                } else if created.contains(parent_id) {
                    Some("not_yet")
                } else {
                    self.place(*parent_id, created).await?
                },
            ),
            Action::Trash {
                expected_revision, ..
            } => (*expected_revision, in_trash.then_some("already")),
            Action::Restore {
                expected_revision, ..
            } => (*expected_revision, (!node.trashed).then_some("already")),
            _ => return Ok(Blocked("not_repeatable")),
        };
        Ok(match blocked {
            Some(reason) => Blocked(reason),
            None if node.revision != expected => Changed,
            None => Ready,
        })
    }

    /// The name of a node now, if it has one.
    async fn node_name(&self, node: NodeId) -> Result<Option<String>, VaultError> {
        Ok(self
            .handle()
            .node(self.vault(), node)
            .await?
            .and_then(|node| node.name)
            .map(|name| name.as_str().to_owned()))
    }

    /// The changes left out, for the window: oldest first, each with what it
    /// would do and whether it can be made again. Local read.
    pub async fn left_out(&self) -> Result<Value, VaultError> {
        let changes = self.changes().await?;
        let created = created_nodes(&changes);
        let folders: HashMap<NodeId, OperationId> = changes
            .iter()
            .filter_map(|change| match &change.action {
                Action::CreateDirectory { node_id, .. } => {
                    Some((*node_id, change.entry.operation_id))
                }
                _ => None,
            })
            .collect();
        let mut entries = Vec::with_capacity(changes.len());
        for change in &changes {
            let state = self.state(change, &created).await?;
            let (name, to, folder) = match &change.action {
                Action::CreateDirectory {
                    name, parent_id, ..
                }
                | Action::CreateFile {
                    name, parent_id, ..
                } => (
                    Some(name.as_str().to_owned()),
                    None,
                    folders.get(parent_id).copied(),
                ),
                Action::Rename { node_id, name, .. } => (
                    self.node_name(*node_id).await?,
                    Some(name.as_str().to_owned()),
                    None,
                ),
                Action::Move {
                    node_id, parent_id, ..
                } => (
                    self.node_name(*node_id).await?,
                    match changes.iter().find_map(|other| match &other.action {
                        Action::CreateDirectory { node_id, name, .. } if node_id == parent_id => {
                            Some(name.as_str().to_owned())
                        }
                        _ => None,
                    }) {
                        Some(name) => Some(name),
                        None if *parent_id == self.seed.root_id => Some(String::new()),
                        None => self.node_name(*parent_id).await?,
                    },
                    None,
                ),
                Action::AddFileVersion { node_id, .. }
                | Action::Trash { node_id, .. }
                | Action::Restore { node_id, .. } => (self.node_name(*node_id).await?, None, None),
                Action::Purge { .. } => (None, None, None),
            };
            let (state, reason) = match state {
                State::Ready => ("ready", None),
                State::Changed => ("changed", None),
                State::Blocked(reason) => ("blocked", Some(reason)),
            };
            entries.push(json!({
                "operation": change.entry.operation_id.as_uuid(),
                "kind": kind(&change.action),
                "name": name,
                "to": to,
                "folder": folder.map(|id| id.as_uuid()),
                "state": state,
                "reason": reason,
                "left_at": change.entry.left_at,
            }));
        }
        Ok(json!({ "vault_id": self.vault().as_uuid(), "entries": entries }))
    }

    /// Makes again the chosen changes left out, in their order, as new
    /// operations; each one made again leaves the list, one that cannot be
    /// made stays with its reason. Queued only, like the other edits.
    pub async fn apply_left_out(&self, chosen: &[OperationId]) -> Result<Value, VaultError> {
        let chosen: HashSet<OperationId> = chosen.iter().copied().collect();
        let changes = self.changes().await?;
        let created = created_nodes(&changes);
        // Folders made again here: the old node, the new one and its operation.
        let mut made: HashMap<NodeId, (NodeId, OperationId)> = HashMap::new();
        let (mut done, mut failed, mut applied) = (Vec::new(), Vec::new(), 0_u64);
        for change in &changes {
            let id = change.entry.operation_id;
            if !chosen.contains(&id) {
                continue;
            }
            let outcome = match self.state(change, &created).await? {
                State::Blocked(reason) => Err(reason),
                State::Ready | State::Changed => self
                    .make_again(change, &mut made)
                    .await
                    .map_err(|error| reason(&error)),
            };
            match outcome {
                Ok(()) => {
                    applied += 1;
                    done.push(id);
                    done.extend(change.folded.iter().copied());
                }
                Err(reason) => failed.push(json!({ "operation": id.as_uuid(), "reason": reason })),
            }
        }
        self.handle().remove_left_out(self.vault(), done).await?;
        Ok(json!({
            "queued": true,
            "applied": applied,
            "failed": failed,
            "pending": self.pending_operations().await?,
        }))
    }

    async fn make_again(
        &self,
        change: &Change,
        made: &mut HashMap<NodeId, (NodeId, OperationId)>,
    ) -> Result<(), VaultError> {
        match &change.action {
            Action::CreateDirectory {
                node_id,
                parent_id,
                name,
            } => {
                let (node, operation) = self.create_again(*parent_id, name, None, made).await?;
                made.insert(*node_id, (node, operation));
                Ok(())
            }
            Action::CreateFile {
                parent_id, name, ..
            } => {
                let source = change.source.clone().ok_or(VaultError::SourceMissing)?;
                self.create_again(*parent_id, name, Some(source), made)
                    .await
                    .map(drop)
            }
            Action::AddFileVersion { node_id, .. } => {
                let source = change.source.as_deref().ok_or(VaultError::SourceMissing)?;
                self.upload_version(*node_id, source).await.map(drop)
            }
            Action::Rename { node_id, name, .. } => {
                let file = self
                    .handle()
                    .node(self.vault(), *node_id)
                    .await?
                    .is_some_and(|node| node.kind == NodeKind::File);
                let ops = FileOps::new(self.handle(), self.vault());
                for number in 1..=MAX_NUMBER {
                    let Some(name) = numbered(name, number, file) else {
                        break;
                    };
                    match ops.rename(*node_id, name).await.map_err(VaultError::from) {
                        Err(error) if reason(&error) == "name_taken" => continue,
                        other => return other.map(drop),
                    }
                }
                Err(OpsError::NameReserved.into())
            }
            Action::Move {
                node_id, parent_id, ..
            } => self.move_node(*node_id, *parent_id).await.map(drop),
            Action::Trash { node_id, .. } => self.trash(*node_id).await.map(drop),
            Action::Restore { node_id, .. } => self.restore_node(*node_id).await.map(drop),
            Action::Purge { .. } => Err(CatalogError::InvalidTransition.into()),
        }
    }

    /// A folder (no `source`) or a file made again below `parent`, or below
    /// the folder made again in its place. Below a folder made here the name
    /// is free and the new node waits for that folder, as in a folder import;
    /// elsewhere a taken name gets a number.
    async fn create_again(
        &self,
        parent: NodeId,
        name: &LogicalName,
        source: Option<PathBuf>,
        made: &HashMap<NodeId, (NodeId, OperationId)>,
    ) -> Result<(NodeId, OperationId), VaultError> {
        let file = source.is_some();
        let command = |parent_id: NodeId, name: LogicalName| {
            let node_id = NodeId::new_random();
            let action = if file {
                Action::CreateFile {
                    node_id,
                    parent_id,
                    name,
                    version_id: gramvault_domain::VersionId::new_random(),
                    blob_id: gramvault_domain::BlobId::new_random(),
                }
            } else {
                Action::CreateDirectory {
                    node_id,
                    parent_id,
                    name,
                }
            };
            (
                node_id,
                Command {
                    operation_id: OperationId::new_random(),
                    vault_id: self.vault(),
                    action,
                },
            )
        };
        let (node, command, dependency) = match made.get(&parent) {
            Some((new_parent, operation)) => {
                let (node, command) = command(*new_parent, name.clone());
                (node, command, Some(*operation))
            }
            None => {
                let ops = FileOps::new(self.handle(), self.vault());
                let mut free = None;
                for number in 1..=MAX_NUMBER {
                    let Some(name) = numbered(name, number, file) else {
                        break;
                    };
                    let (node, command) = command(parent, name.clone());
                    let checked = match ops.name_free(parent, &name).await {
                        Ok(()) => self
                            .handle()
                            .validate(command.clone())
                            .await
                            .map(drop)
                            .map_err(VaultError::from),
                        Err(error) => Err(error.into()),
                    };
                    match checked {
                        Ok(()) => {
                            free = Some((node, command));
                            break;
                        }
                        Err(error) if reason(&error) == "name_taken" => continue,
                        Err(error) => return Err(error),
                    }
                }
                let (node, command) = free.ok_or(OpsError::NameReserved)?;
                (node, command, None)
            }
        };
        let operation = command.operation_id;
        let mut intention = Intention::new(
            command,
            match source {
                Some(source) => DataPlan::Upload { source },
                None => DataPlan::None,
            },
        );
        intention.dependencies.extend(dependency);
        if file {
            self.uploads()?
                .submit(intention)
                .await
                .map_err(upload_error)?;
        } else {
            OperationService::new(self.handle())
                .submit(intention)
                .await?;
        }
        Ok((node, operation))
    }
}

/// Nodes that changes in the list create.
fn created_nodes(changes: &[Change]) -> HashSet<NodeId> {
    changes
        .iter()
        .filter_map(|change| match &change.action {
            Action::CreateDirectory { node_id, .. } | Action::CreateFile { node_id, .. } => {
                Some(*node_id)
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
