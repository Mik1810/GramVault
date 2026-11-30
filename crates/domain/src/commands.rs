use crate::errors::{ConflictReason, NameReason, ReadOnlyReason};
use crate::nodes::Children;
use crate::{
    BlobId, DomainError, LogicalName, Node, NodeId, NodeKind, OperationId, Revision, TreeView,
    VaultId, VaultPolicy, VersionId,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub operation_id: OperationId,
    pub vault_id: VaultId,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    CreateDirectory {
        node_id: NodeId,
        parent_id: NodeId,
        name: LogicalName,
    },
    CreateFile {
        node_id: NodeId,
        parent_id: NodeId,
        name: LogicalName,
        version_id: VersionId,
        blob_id: BlobId,
    },
    Rename {
        node_id: NodeId,
        expected_revision: Revision,
        name: LogicalName,
    },
    Move {
        node_id: NodeId,
        expected_revision: Revision,
        parent_id: NodeId,
    },
    Trash {
        node_id: NodeId,
        expected_revision: Revision,
    },
    Restore {
        node_id: NodeId,
        expected_revision: Revision,
        parent_id: NodeId,
        name: LogicalName,
    },
    AddFileVersion {
        node_id: NodeId,
        expected_revision: Revision,
        version_id: VersionId,
        blob_id: BlobId,
    },
    /// Removes a node in the trash from the archive. A folder must have no
    /// children. With `delete_remote`, content no other version uses is
    /// also deleted from the channel; otherwise it stays there.
    Purge {
        node_id: NodeId,
        expected_revision: Revision,
        #[serde(default)]
        delete_remote: bool,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct ValidationContext {
    pub vault_id: VaultId,
    pub root_id: NodeId,
    pub policy: VaultPolicy,
    pub read_only: Option<ReadOnlyReason>,
}

/// Preconditions only. The future committer must revalidate in its transaction
/// before writing; this value does not reserve a name or authorize remote writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedCommand {
    command: Command,
    resulting_revision: Revision,
}
impl ValidatedCommand {
    pub fn command(&self) -> &Command {
        &self.command
    }
    pub const fn resulting_revision(&self) -> Revision {
        self.resulting_revision
    }
}

fn conflict(node: NodeId, reason: ConflictReason) -> DomainError {
    DomainError::Conflict {
        node: Some(node),
        reason,
    }
}
fn shape(node: &Node, ctx: &ValidationContext) -> Result<(), DomainError> {
    if node.vault_id != ctx.vault_id {
        return Err(DomainError::ForeignVault {
            node: node.id,
            expected: ctx.vault_id,
            actual: node.vault_id,
        });
    }
    let valid = if node.id == ctx.root_id {
        node.parent_id.is_none()
            && node.name.is_none()
            && node.kind == NodeKind::Directory
            && !node.trashed
    } else {
        node.parent_id.is_some() && node.name.is_some()
    };
    if !valid {
        return Err(conflict(node.id, ConflictReason::InvalidSnapshot));
    }
    if let Some(name) = &node.name {
        check_name(name, ctx)?;
    }
    Ok(())
}
fn node<V: TreeView + ?Sized>(
    view: &V,
    id: NodeId,
    ctx: &ValidationContext,
) -> Result<Node, DomainError> {
    let node = view
        .node(id)?
        .ok_or(DomainError::MissingNode { node: id })?;
    if node.id != id {
        return Err(conflict(id, ConflictReason::InvalidSnapshot));
    }
    shape(&node, ctx)?;
    Ok(node)
}

/// Ascends to the designated root, rejecting cycles, files as parents, foreign
/// vaults and incomplete roots before callers mutate anything. Root depth is 0.
fn depth<V: TreeView + ?Sized>(
    view: &V,
    start: NodeId,
    ctx: &ValidationContext,
    active: bool,
    forbidden: Option<NodeId>,
) -> Result<u16, DomainError> {
    let mut current = node(view, start, ctx)?;
    let mut seen = HashSet::new();
    let mut depth = 0;
    loop {
        let cursor = current.id;
        if Some(cursor) == forbidden || !seen.insert(cursor) {
            return Err(DomainError::Cycle { node: cursor });
        }
        if active && current.trashed {
            return Err(conflict(cursor, ConflictReason::TrashedNode));
        }
        if cursor == ctx.root_id {
            return Ok(depth);
        }
        let parent_id = current
            .parent_id
            .ok_or_else(|| conflict(cursor, ConflictReason::InvalidSnapshot))?;
        let parent = view
            .node(parent_id)?
            .ok_or(DomainError::MissingParent { parent: parent_id })?;
        if parent.id != parent_id {
            return Err(conflict(parent_id, ConflictReason::InvalidSnapshot));
        }
        shape(&parent, ctx)?;
        if parent.kind != NodeKind::Directory {
            return Err(DomainError::ParentNotDirectory { parent: parent_id });
        }
        depth += 1;
        if depth > ctx.policy.max_depth() {
            return Err(DomainError::TooDeep {
                limit: ctx.policy.max_depth(),
            });
        }
        current = parent;
    }
}
fn check_name(name: &LogicalName, ctx: &ValidationContext) -> Result<(), DomainError> {
    if name.as_str().len() > ctx.policy.max_name_utf8_bytes() {
        return Err(DomainError::InvalidName {
            reason: NameReason::TooLong,
            max_utf8_bytes: ctx.policy.max_name_utf8_bytes(),
        });
    }
    Ok(())
}
fn free_name<V: TreeView + ?Sized>(
    view: &V,
    parent: NodeId,
    name: &LogicalName,
    exclude: Option<NodeId>,
    ctx: &ValidationContext,
) -> Result<(), DomainError> {
    check_name(name, ctx)?;
    if let Some(existing) = view.active_name_owner(ctx.vault_id, parent, name.key(), exclude)? {
        return Err(DomainError::NameConflict {
            parent,
            key: name.key().clone(),
            existing,
        });
    }
    Ok(())
}
fn parent_depth<V: TreeView + ?Sized>(
    view: &V,
    id: NodeId,
    ctx: &ValidationContext,
    forbidden: Option<NodeId>,
) -> Result<u16, DomainError> {
    let parent = view
        .node(id)?
        .ok_or(DomainError::MissingParent { parent: id })?;
    if parent.id != id {
        return Err(conflict(id, ConflictReason::InvalidSnapshot));
    }
    shape(&parent, ctx)?;
    if parent.kind != NodeKind::Directory {
        return Err(DomainError::ParentNotDirectory { parent: id });
    }
    depth(view, id, ctx, true, forbidden)
}

struct Frame<'a> {
    id: NodeId,
    kind: NodeKind,
    height: u16,
    children: Children<'a>,
}

/// Iterative streamed DFS: O(subtree nodes) time, O(depth) traversal memory.
/// Trashed descendants count too: moving a folder must not make their future
/// restoration structurally impossible. No stale height cache is assumed.
fn subtree_height<V: TreeView + ?Sized>(
    view: &V,
    root: &Node,
    ctx: &ValidationContext,
    remaining: u16,
) -> Result<u16, DomainError> {
    let mut stack = vec![Frame {
        id: root.id,
        kind: root.kind,
        height: 0,
        children: view.children(root.id)?,
    }];
    let mut path = HashSet::from([root.id]);
    let mut maximum = 0;
    while let Some(frame) = stack.last_mut() {
        let Some(child) = frame.children.next() else {
            let done = stack.pop().expect("frame exists");
            path.remove(&done.id);
            continue;
        };
        let child = child?;
        if !path.insert(child.id) {
            return Err(DomainError::Cycle { node: child.id });
        }
        if frame.kind != NodeKind::Directory {
            return Err(DomainError::ParentNotDirectory { parent: frame.id });
        }
        shape(&child, ctx)?;
        if child.parent_id != Some(frame.id) {
            return Err(conflict(child.id, ConflictReason::InvalidSnapshot));
        }
        let height = frame.height + 1;
        if height > remaining {
            return Err(DomainError::TooDeep {
                limit: ctx.policy.max_depth(),
            });
        }
        maximum = maximum.max(height);
        stack.push(Frame {
            id: child.id,
            kind: child.kind,
            height,
            children: view.children(child.id)?,
        });
    }
    Ok(maximum)
}
fn existing<V: TreeView + ?Sized>(
    view: &V,
    id: NodeId,
    expected: Revision,
    ctx: &ValidationContext,
    trashed: bool,
) -> Result<Node, DomainError> {
    if id == ctx.root_id {
        return Err(DomainError::RootModification { root: id });
    }
    let node = node(view, id, ctx)?;
    if node.revision != expected {
        return Err(DomainError::RevisionMismatch {
            node: id,
            expected,
            actual: node.revision,
        });
    }
    if node.trashed != trashed {
        return Err(conflict(
            id,
            if trashed {
                ConflictReason::NotTrashed
            } else {
                ConflictReason::TrashedNode
            },
        ));
    }
    depth(view, id, ctx, !trashed, None)?;
    Ok(node)
}

pub fn validate<V: TreeView + ?Sized>(
    command: &Command,
    view: &V,
    ctx: &ValidationContext,
) -> Result<ValidatedCommand, DomainError> {
    if let Some(reason) = ctx.read_only {
        return Err(DomainError::ReadOnly { reason });
    }
    if command.vault_id != ctx.vault_id {
        return Err(DomainError::ForeignVault {
            node: ctx.root_id,
            expected: ctx.vault_id,
            actual: command.vault_id,
        });
    }
    use Action::*;
    let resulting_revision = match &command.action {
        CreateDirectory {
            node_id,
            parent_id,
            name,
        }
        | CreateFile {
            node_id,
            parent_id,
            name,
            ..
        } => {
            if view.node(*node_id)?.is_some() {
                return Err(conflict(*node_id, ConflictReason::ExistingNode));
            }
            let pd = parent_depth(view, *parent_id, ctx, None)?;
            if *node_id == ctx.root_id || *node_id == *parent_id {
                return Err(DomainError::Cycle { node: *node_id });
            }
            if pd >= ctx.policy.max_depth() {
                return Err(DomainError::TooDeep {
                    limit: ctx.policy.max_depth(),
                });
            }
            free_name(view, *parent_id, name, None, ctx)?;
            Revision::ONE
        }
        Rename {
            node_id,
            expected_revision,
            name,
        } => {
            let current = existing(view, *node_id, *expected_revision, ctx, false)?;
            let parent = current
                .parent_id
                .ok_or_else(|| conflict(*node_id, ConflictReason::InvalidSnapshot))?;
            free_name(view, parent, name, Some(*node_id), ctx)?;
            current.revision.next(*node_id)?
        }
        Move {
            node_id,
            expected_revision,
            parent_id,
        }
        | Restore {
            node_id,
            expected_revision,
            parent_id,
            ..
        } => {
            let restore = matches!(&command.action, Restore { .. });
            let current = existing(view, *node_id, *expected_revision, ctx, restore)?;
            let name = match &command.action {
                Restore { name, .. } => name,
                _ => current
                    .name
                    .as_ref()
                    .ok_or_else(|| conflict(*node_id, ConflictReason::InvalidSnapshot))?,
            };
            let new_depth = parent_depth(view, *parent_id, ctx, Some(*node_id))? + 1;
            if new_depth > ctx.policy.max_depth() {
                return Err(DomainError::TooDeep {
                    limit: ctx.policy.max_depth(),
                });
            }
            subtree_height(view, &current, ctx, ctx.policy.max_depth() - new_depth)?;
            free_name(view, *parent_id, name, Some(*node_id), ctx)?;
            current.revision.next(*node_id)?
        }
        Trash {
            node_id,
            expected_revision,
        } => {
            let current = existing(view, *node_id, *expected_revision, ctx, false)?;
            for child in view.children(*node_id)? {
                let child = child?;
                shape(&child, ctx)?;
                if child.parent_id != Some(*node_id) || current.kind != NodeKind::Directory {
                    return Err(conflict(*node_id, ConflictReason::InvalidSnapshot));
                }
                if !child.trashed {
                    return Err(conflict(*node_id, ConflictReason::ActiveChildren));
                }
            }
            current.revision.next(*node_id)?
        }
        AddFileVersion {
            node_id,
            expected_revision,
            ..
        } => {
            let current = existing(view, *node_id, *expected_revision, ctx, false)?;
            if current.kind != NodeKind::File {
                return Err(DomainError::NotFile { node: *node_id });
            }
            current.revision.next(*node_id)?
        }
        Purge {
            node_id,
            expected_revision,
            ..
        } => {
            let current = existing(view, *node_id, *expected_revision, ctx, true)?;
            if view.children(*node_id)?.next().is_some() {
                return Err(conflict(*node_id, ConflictReason::ActiveChildren));
            }
            // The node leaves the catalog: the revision is only reported.
            current.revision.next(*node_id)?
        }
    };
    Ok(ValidatedCommand {
        command: command.clone(),
        resulting_revision,
    })
}
