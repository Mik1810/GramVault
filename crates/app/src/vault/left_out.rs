//! STORAGE-03, phase 3: the changes of this PC that a realignment left out,
//! listed for the window and made again on request as new operations,
//! checked against the catalog as it is now.
//!
//! A rename or a move of a node that a left-out change created is folded into
//! that creation (the folder or file is made again with its last name and
//! place). A folder made again gets a new node; the files left out below it
//! go into the new one, queued after it like a folder import; later changes
//! of a node made here (trash, restore, new version, a move into a folder
//! made here) wait for it the same way. A name taken in the meantime gets a
//! number, never a replacement. An upload whose file is gone from this PC
//! uses the copy staged for it, when it is still there. A version restored
//! (#115) uses again the content it named, if the channel still has it. What
//! cannot be made
//! again (the node is gone, no data for the upload, the folder is in the
//! trash) stays in the list with its reason; a change the other PC also
//! touched starts unselected.
use super::{LiveVault, VaultError, precondition_cause};
use crate::operations::OperationService;
use crate::previews::has_picture;
use crate::usecases::{FileOps, OpsError};
use gramvault_catalog::{
    CatalogError,
    left_out::LeftOutEntry,
    outbox::{DataPlan, Intention, RequiredRevision},
};
use gramvault_domain::{
    BlobId, LogicalName, NodeId, NodeKind, OperationId, Revision,
    commands::{Action, Command},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// The list stays a week after the realignment, then goes.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Numbered names tried for a name taken in the meantime: "photo (2).png".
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

impl Change {
    /// The content a restored version makes current again (#115): it names
    /// content already on the channel and has no file to send.
    fn restored(&self) -> Option<BlobId> {
        match self.action {
            Action::AddFileVersion { blob_id, .. } if self.source.is_none() => Some(blob_id),
            _ => None,
        }
    }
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

/// Whether a change before `change` in the list gives `node` other content:
/// what the file has now says nothing of what `change` would do after it.
fn content_changes_before(changes: &[Change], change: &Change, node: NodeId) -> bool {
    changes
        .iter()
        .take_while(|other| other.entry.operation_id != change.entry.operation_id)
        .any(|other| {
            matches!(other.action, Action::AddFileVersion { node_id, .. } if node_id == node)
        })
}

/// The window's name of a kind.
fn kind(change: &Change) -> &'static str {
    match &change.action {
        Action::AddFileVersion { .. } if change.restored().is_some() => "restore_version",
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
        VaultError::Ops(OpsError::VersionUnavailable) => "content_missing",
        VaultError::Ops(OpsError::VersionChanged) => "changed",
        VaultError::Ops(OpsError::VersionCurrent) => "already",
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

fn regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| !crate::transfers::is_link(&metadata) && metadata.is_file())
}

/// Where the data of an upload made again comes from.
#[derive(Debug, Clone)]
enum Source {
    /// The file on this PC, as when it was uploaded.
    Original(PathBuf),
    /// The file is gone from the PC, but the copy staged for the upload left
    /// out is still there (an archive without encryption, a whole file): it
    /// is renamed for the new upload, which uses it without copying it again.
    Staged(PathBuf),
}

/// A node made again here: the new node, the last operation queued on it,
/// the revision it will have after that one, and its old folder.
#[derive(Debug, Clone, Copy)]
struct Made {
    node: NodeId,
    last: OperationId,
    revision: Revision,
    parent: NodeId,
}

/// The made nodes below `node` (by their old folders), `node` excluded.
fn made_below(made: &HashMap<NodeId, Made>, node: NodeId) -> Vec<OperationId> {
    made.iter()
        .filter(|(old, _)| **old != node)
        .filter(|(old, _)| {
            let mut cursor = made.get(old).map(|m| m.parent);
            for _ in 0..=4096 {
                match cursor {
                    Some(parent) if parent == node => return true,
                    Some(parent) => cursor = made.get(&parent).map(|m| m.parent),
                    None => return false,
                }
            }
            false
        })
        .map(|(_, m)| m.last)
        .collect()
}

impl LiveVault {
    pub(super) async fn changes(&self) -> Result<Vec<Change>, VaultError> {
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
        for operation in list.applied.iter().chain(&list.expired) {
            self.forget_staged(*operation);
        }
        Ok(fold(list.entries))
    }

    /// Removes what was staged for an operation left out that will not be
    /// made again from it: the copy, its parts, its event, its named copies.
    fn forget_staged(&self, operation: OperationId) {
        let staging = &self.paths.staging;
        let Ok(entries) = std::fs::read_dir(staging) else {
            return;
        };
        let prefix = format!("{operation}.");
        let events = [
            crate::transfers::control_name("event", &operation.to_string(), false),
            crate::transfers::control_name("event", &operation.to_string(), true),
        ];
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.starts_with(&prefix) && !events.contains(&name) {
                continue;
            }
            let path = staging.join(&name);
            let removed = match std::fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(&path),
                Ok(_) => std::fs::remove_file(&path),
                Err(error) => Err(error),
            };
            if let Err(error) = removed {
                tracing::warn!(event = "left_out_staging_kept", error = %error);
            }
        }
    }

    /// The data of an upload left out: the file on this PC, or else the copy
    /// staged for it.
    fn source(&self, change: &Change) -> Option<Source> {
        if let Some(path) = change.source.as_ref().filter(|path| regular_file(path)) {
            return Some(Source::Original(path.clone()));
        }
        let staged = self
            .paths
            .staging
            .join(format!("{}.ready", change.entry.operation_id));
        regular_file(&staged).then_some(Source::Staged(staged))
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

    /// Why the data of a new version cannot be had again, if it cannot.
    async fn version_blocked(&self, change: &Change) -> Result<Option<&'static str>, VaultError> {
        Ok(match change.restored() {
            Some(content) => {
                let ops = FileOps::new(self.handle(), self.vault());
                (!ops.content_usable(content).await?).then_some("content_missing")
            }
            None => self.source(change).is_none().then_some("source_missing"),
        })
    }

    /// True when a restored version has the content the file has now and
    /// will still have when its turn comes.
    async fn already_restored(
        &self,
        changes: &[Change],
        change: &Change,
        node: NodeId,
    ) -> Result<bool, VaultError> {
        let Some(content) = change.restored() else {
            return Ok(false);
        };
        let ops = FileOps::new(self.handle(), self.vault());
        Ok(!content_changes_before(changes, change, node)
            && ops.current_content(node).await? == Some(content)
            && !self
                .handle()
                .pending_claims(self.vault())
                .await?
                .iter()
                .any(|claim| claim.edited == Some(node)))
    }

    async fn state(
        &self,
        changes: &[Change],
        change: &Change,
        created: &HashSet<NodeId>,
    ) -> Result<State, VaultError> {
        use State::{Blocked, Changed, Ready};
        let placed = |reason: Option<&'static str>| reason.map_or(Ready, Blocked);
        let node_id = match &change.action {
            Action::CreateDirectory { parent_id, .. } => {
                return Ok(placed(self.place(*parent_id, created).await?));
            }
            Action::CreateFile { parent_id, .. } => {
                if self.source(change).is_none() {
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
        // A change to a node made again here (renames and moves are folded
        // into its creation) follows that creation: the window ticks both.
        if created.contains(&node_id) {
            return Ok(match &change.action {
                // Its version went with the file.
                Action::AddFileVersion { .. } if change.restored().is_some() => {
                    Blocked("not_repeatable")
                }
                Action::AddFileVersion { .. } => placed(self.version_blocked(change).await?),
                _ => Ready,
            });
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
                } else if self.already_restored(changes, change, node_id).await? {
                    Some("already")
                } else if change.restored().is_some()
                    && (node.revision != *expected_revision
                        || content_changes_before(changes, change, node_id))
                {
                    // The synced folders hold the content it was restored
                    // over, not what the file has now: to be chosen anew.
                    Some("changed")
                } else {
                    self.version_blocked(change).await?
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

    /// The name of a node and whether it is a folder. A node made again here
    /// is not in the catalog: its creation says both.
    async fn shown(
        &self,
        creators: &HashMap<NodeId, (OperationId, String, bool)>,
        node: NodeId,
    ) -> Result<(Option<String>, bool), VaultError> {
        if let Some((_, name, folder)) = creators.get(&node) {
            return Ok((Some(name.clone()), *folder));
        }
        let Some(node) = self.handle().node(self.vault(), node).await? else {
            return Ok((None, false));
        };
        let folder = node.kind == NodeKind::Directory;
        Ok((node.name.map(|name| name.as_str().to_owned()), folder))
    }

    /// The file whose small picture Telegram may have: the node of a change
    /// that adds no content, with the version it has now.
    async fn pictured(
        &self,
        change: &Change,
        name: Option<&str>,
    ) -> Result<Option<Value>, VaultError> {
        let (Action::Rename { node_id, .. }
        | Action::Move { node_id, .. }
        | Action::Trash { node_id, .. }
        | Action::Restore { node_id, .. }) = &change.action
        else {
            return Ok(None);
        };
        if !name.is_some_and(|name| has_picture(Path::new(name))) {
            return Ok(None);
        }
        let version = self
            .handle()
            .current_version(self.vault(), *node_id)
            .await?;
        Ok(version.map(|version| json!({ "node": node_id, "version": version })))
    }

    /// The changes left out, for the window: oldest first, each with what it
    /// would do and whether it can be made again. A change that follows the
    /// creation of its node, or moves a node into a folder made here, names
    /// that creation in `requires`. With them, the files on this PC whose
    /// picture may be shown (`local` in the list). Local read.
    pub async fn left_out(&self) -> Result<(Value, HashMap<OperationId, PathBuf>), VaultError> {
        let changes = self.changes().await?;
        let created = created_nodes(&changes);
        // Each node a change creates: that change and the node's name.
        let creators: HashMap<NodeId, (OperationId, String, bool)> = changes
            .iter()
            .filter_map(|change| match &change.action {
                Action::CreateDirectory { node_id, name, .. } => Some((
                    *node_id,
                    (change.entry.operation_id, name.as_str().to_owned(), true),
                )),
                Action::CreateFile { node_id, name, .. } => Some((
                    *node_id,
                    (change.entry.operation_id, name.as_str().to_owned(), false),
                )),
                _ => None,
            })
            .collect();
        let folder_of = |parent: &NodeId| {
            creators
                .get(parent)
                .filter(|(_, _, folder)| *folder)
                .map(|(operation, _, _)| *operation)
        };
        let mut entries = Vec::with_capacity(changes.len());
        let mut files = HashMap::new();
        for change in &changes {
            let state = self.state(&changes, change, &created).await?;
            let ((name, directory), to, folder, requires) = match &change.action {
                Action::CreateDirectory {
                    name, parent_id, ..
                }
                | Action::CreateFile {
                    name, parent_id, ..
                } => (
                    (
                        Some(name.as_str().to_owned()),
                        matches!(change.action, Action::CreateDirectory { .. }),
                    ),
                    None,
                    folder_of(parent_id),
                    None,
                ),
                Action::Rename { node_id, name, .. } => (
                    self.shown(&creators, *node_id).await?,
                    Some(name.as_str().to_owned()),
                    None,
                    None,
                ),
                Action::Move {
                    node_id, parent_id, ..
                } => (
                    self.shown(&creators, *node_id).await?,
                    match creators.get(parent_id) {
                        Some((_, name, _)) => Some(name.clone()),
                        None if *parent_id == self.seed.root_id => Some(String::new()),
                        None => self.shown(&creators, *parent_id).await?.0,
                    },
                    None,
                    folder_of(parent_id),
                ),
                Action::AddFileVersion { node_id, .. }
                | Action::Trash { node_id, .. }
                | Action::Restore { node_id, .. } => (
                    self.shown(&creators, *node_id).await?,
                    None,
                    None,
                    creators.get(node_id).map(|(operation, _, _)| *operation),
                ),
                Action::Purge { .. } => ((None, false), None, None, None),
            };
            // The staged copy has another name and may be sealed: no picture.
            let local = match self.source(change) {
                Some(Source::Original(path)) if has_picture(&path) => {
                    files.insert(change.entry.operation_id, path);
                    true
                }
                _ => false,
            };
            let picture = if directory {
                None
            } else {
                self.pictured(change, name.as_deref()).await?
            };
            let (state, reason) = match state {
                State::Ready => ("ready", None),
                State::Changed => ("changed", None),
                State::Blocked(reason) => ("blocked", Some(reason)),
            };
            entries.push(json!({
                "operation": change.entry.operation_id.as_uuid(),
                "kind": kind(change),
                "name": name,
                "to": to,
                "folder": folder.map(|id| id.as_uuid()),
                "requires": requires.map(|id| id.as_uuid()),
                "state": state,
                "reason": reason,
                "left_at": change.entry.left_at,
                "directory": directory,
                "local": local,
                "picture": picture,
            }));
        }
        let list = json!({ "vault_id": self.vault().as_uuid(), "entries": entries });
        Ok((list, files))
    }

    /// Makes again the chosen changes left out, in their order, as new
    /// operations; each one made again leaves the list, one that cannot be
    /// made stays with its reason. Queued only, like the other edits.
    pub async fn apply_left_out(&self, chosen: &[OperationId]) -> Result<Value, VaultError> {
        let chosen: HashSet<OperationId> = chosen.iter().copied().collect();
        let changes = self.changes().await?;
        let created = created_nodes(&changes);
        let mut made: HashMap<NodeId, Made> = HashMap::new();
        let (mut done, mut failed, mut applied) = (Vec::new(), Vec::new(), 0_u64);
        for change in &changes {
            let id = change.entry.operation_id;
            if !chosen.contains(&id) {
                continue;
            }
            let outcome = match self.state(&changes, change, &created).await? {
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
        for operation in &done {
            // A copy not reused (the file was still on the PC) goes now.
            self.forget_staged(*operation);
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
        made: &mut HashMap<NodeId, Made>,
    ) -> Result<(), VaultError> {
        match &change.action {
            Action::CreateDirectory {
                node_id,
                parent_id,
                name,
            } => {
                let (node, last) = self.create_again(*parent_id, name, None, made).await?;
                made.insert(
                    *node_id,
                    Made {
                        node,
                        last,
                        revision: Revision::ONE,
                        parent: *parent_id,
                    },
                );
                Ok(())
            }
            Action::CreateFile {
                node_id,
                parent_id,
                name,
                ..
            } => {
                let source = self.source(change).ok_or(VaultError::SourceMissing)?;
                let (node, last) = self
                    .create_again(*parent_id, name, Some(source), made)
                    .await?;
                made.insert(
                    *node_id,
                    Made {
                        node,
                        last,
                        revision: Revision::ONE,
                        parent: *parent_id,
                    },
                );
                Ok(())
            }
            Action::AddFileVersion {
                node_id,
                expected_revision,
                version_id,
                ..
            } => {
                // A restored version keeps its content and its id, which the
                // synced folders already hold.
                if let Some(content) = change.restored() {
                    return self
                        .restore_version_again(*node_id, content, *version_id, *expected_revision)
                        .await
                        .map(drop);
                }
                let source = Some(self.source(change).ok_or(VaultError::SourceMissing)?);
                let (node, revision, after) = match made.get(node_id) {
                    Some(m) => (m.node, m.revision, vec![m.last]),
                    None => {
                        let current = self
                            .handle()
                            .node(self.vault(), *node_id)
                            .await?
                            .filter(|current| current.kind == NodeKind::File && !current.trashed)
                            .ok_or(CatalogError::NotFound)?;
                        (*node_id, current.revision, Vec::new())
                    }
                };
                let command = self.command(Action::AddFileVersion {
                    node_id: node,
                    expected_revision: revision,
                    version_id: gramvault_domain::VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                });
                if after.is_empty() {
                    // Refused now, while the change is still in the list:
                    // queued, it would fail once an earlier edit is confirmed.
                    let ops = FileOps::new(self.handle(), self.vault());
                    ops.editable(node).await?;
                    self.handle().validate(command.clone()).await?;
                }
                let operation = self.queue(command, source, node, revision, after).await?;
                if let Some(m) = made.get_mut(node_id) {
                    m.last = operation;
                    m.revision = revision.next(node).map_err(CatalogError::from)?;
                }
                Ok(())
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
            } => match made.get(parent_id).copied() {
                // Into a folder made here: the move waits for it.
                Some(folder) => {
                    let current = self
                        .handle()
                        .node(self.vault(), *node_id)
                        .await?
                        .ok_or(CatalogError::NotFound)?;
                    let command = self.command(Action::Move {
                        node_id: *node_id,
                        expected_revision: current.revision,
                        parent_id: folder.node,
                    });
                    self.queue(command, None, *node_id, current.revision, vec![folder.last])
                        .await
                        .map(drop)
                }
                None => self.move_node(*node_id, *parent_id).await.map(drop),
            },
            Action::Trash { node_id, .. } => match made.get(node_id).copied() {
                // A node made here waits for its own last change and, for a
                // folder, for the changes to what is inside it.
                Some(m) => {
                    let mut after = made_below(made, *node_id);
                    after.push(m.last);
                    let command = self.command(Action::Trash {
                        node_id: m.node,
                        expected_revision: m.revision,
                    });
                    let operation = self.queue(command, None, m.node, m.revision, after).await?;
                    self.made_again(made, *node_id, operation, None)
                }
                None => self.trash(*node_id).await.map(drop),
            },
            Action::Restore {
                node_id,
                parent_id,
                name,
                ..
            } => match made.get(node_id).copied() {
                Some(m) => {
                    let mut after = vec![m.last];
                    let parent = match made.get(parent_id) {
                        Some(folder) => {
                            after.push(folder.last);
                            folder.node
                        }
                        None => *parent_id,
                    };
                    let command = self.command(Action::Restore {
                        node_id: m.node,
                        expected_revision: m.revision,
                        parent_id: parent,
                        name: name.clone(),
                    });
                    let operation = self.queue(command, None, m.node, m.revision, after).await?;
                    self.made_again(made, *node_id, operation, Some(*parent_id))
                }
                None => self.restore_node(*node_id).await.map(drop),
            },
            Action::Purge { .. } => Err(CatalogError::InvalidTransition.into()),
        }
    }

    /// Records a change queued on a node made here.
    fn made_again(
        &self,
        made: &mut HashMap<NodeId, Made>,
        old: NodeId,
        operation: OperationId,
        parent: Option<NodeId>,
    ) -> Result<(), VaultError> {
        if let Some(m) = made.get_mut(&old) {
            m.last = operation;
            m.revision = m.revision.next(m.node).map_err(CatalogError::from)?;
            if let Some(parent) = parent {
                m.parent = parent;
            }
        }
        Ok(())
    }

    fn command(&self, action: Action) -> Command {
        Command {
            operation_id: OperationId::new_random(),
            vault_id: self.vault(),
            action,
        }
    }

    /// Queues a change of `node`, expected at `revision`, after the
    /// operations `after`: checked again before it is sent, as any edit.
    async fn queue(
        &self,
        command: Command,
        source: Option<Source>,
        node: NodeId,
        revision: Revision,
        after: Vec<OperationId>,
    ) -> Result<OperationId, VaultError> {
        let operation = command.operation_id;
        let mut intention = Intention::new(command, DataPlan::None);
        intention.revisions.push(RequiredRevision {
            node_id: node,
            revision,
        });
        intention.dependencies.extend(after);
        intention.dependencies.sort();
        intention.dependencies.dedup();
        self.submit(intention, source).await?;
        Ok(operation)
    }

    /// Submits an intention, with its data when it uploads. A staged copy is
    /// renamed for the new operation first, and back if the queue refuses it.
    async fn submit(
        &self,
        mut intention: Intention,
        source: Option<Source>,
    ) -> Result<(), VaultError> {
        let Some(source) = source else {
            OperationService::new(self.handle())
                .submit(intention)
                .await?;
            return Ok(());
        };
        let renamed = match source {
            Source::Original(path) => {
                intention.data = DataPlan::Upload { source: path };
                None
            }
            Source::Staged(old) => {
                let new = self
                    .paths
                    .staging
                    .join(format!("{}.ready", intention.command.operation_id));
                std::fs::rename(&old, &new).map_err(|_| VaultError::Io)?;
                intention.data = DataPlan::Upload {
                    source: new.clone(),
                };
                Some((old, new))
            }
        };
        let submitted = self.uploads()?.submit(intention).await;
        if let (Err(_), Some((old, new))) = (&submitted, &renamed) {
            let _ = std::fs::rename(new, old);
        }
        submitted.map(drop).map_err(upload_error)
    }

    /// A folder (no `source`) or a file made again below `parent`, or below
    /// the folder made again in its place. Below a folder made here the name
    /// is free and the new node waits for that folder, as in a folder import;
    /// elsewhere a taken name gets a number.
    async fn create_again(
        &self,
        parent: NodeId,
        name: &LogicalName,
        source: Option<Source>,
        made: &HashMap<NodeId, Made>,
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
            (node_id, self.command(action))
        };
        let (node, command, dependency) = match made.get(&parent) {
            Some(folder) => {
                let (node, command) = command(folder.node, name.clone());
                (node, command, Some(folder.last))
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
        let mut intention = Intention::new(command, DataPlan::None);
        intention.dependencies.extend(dependency);
        self.submit(intention, source).await?;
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
