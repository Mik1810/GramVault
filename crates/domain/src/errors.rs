use crate::{NameKey, NodeId, Revision, VaultId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameReason {
    Empty,
    Dot,
    Separator,
    Control,
    TooLong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportReason {
    EmptyPath,
    TooManyComponents,
    ReservedDevice,
    ForbiddenCharacter,
    TrailingDotOrSpace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictReason {
    InvalidSnapshot,
    ExistingNode,
    TrashedNode,
    NotTrashed,
    ActiveChildren,
    RevisionOverflow,
    /// The content to use again has no readable copy on the channel.
    ContentMissing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyReason {
    UnknownProtocol,
    EventFork,
    EventGap,
    WriterMismatch,
    InsufficientPermissions,
}

/// Stable structured errors. Display is a code, never a localized UI message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    InvalidId {
        kind: &'static str,
    },
    InvalidHash,
    InvalidRevision,
    InvalidPolicy,
    InvalidName {
        reason: NameReason,
        max_utf8_bytes: usize,
    },
    InvalidExportPath {
        component: usize,
        reason: ExportReason,
    },
    NameConflict {
        parent: NodeId,
        key: NameKey,
        existing: NodeId,
    },
    RevisionMismatch {
        node: NodeId,
        expected: Revision,
        actual: Revision,
    },
    MissingNode {
        node: NodeId,
    },
    MissingParent {
        parent: NodeId,
    },
    ParentNotDirectory {
        parent: NodeId,
    },
    ForeignVault {
        node: NodeId,
        expected: VaultId,
        actual: VaultId,
    },
    RootModification {
        root: NodeId,
    },
    Cycle {
        node: NodeId,
    },
    TooDeep {
        limit: u16,
    },
    NotFile {
        node: NodeId,
    },
    ReadOnly {
        reason: ReadOnlyReason,
    },
    RemoteUnavailable,
    CatalogUnavailable,
    SourceChanged,
    DiskBudgetExceeded {
        requested: u64,
        available: u64,
    },
    IntegrityMismatch,
    UnknownProtocol {
        version: u64,
    },
    Conflict {
        node: Option<NodeId>,
        reason: ConflictReason,
    },
}

impl DomainError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidId { .. } => "invalid_id",
            Self::InvalidHash => "invalid_hash",
            Self::InvalidRevision => "invalid_revision",
            Self::InvalidPolicy => "invalid_policy",
            Self::InvalidName { .. } => "invalid_name",
            Self::InvalidExportPath { .. } => "invalid_export_path",
            Self::NameConflict { .. } => "name_conflict",
            Self::RevisionMismatch { .. } => "revision_mismatch",
            Self::MissingNode { .. } => "missing_node",
            Self::MissingParent { .. } => "missing_parent",
            Self::ParentNotDirectory { .. } => "parent_not_directory",
            Self::ForeignVault { .. } => "foreign_vault",
            Self::RootModification { .. } => "root_modification",
            Self::Cycle { .. } => "cycle",
            Self::TooDeep { .. } => "too_deep",
            Self::NotFile { .. } => "not_file",
            Self::ReadOnly { .. } => "read_only",
            Self::RemoteUnavailable => "remote_unavailable",
            Self::CatalogUnavailable => "catalog_unavailable",
            Self::SourceChanged => "source_changed",
            Self::DiskBudgetExceeded { .. } => "disk_budget_exceeded",
            Self::IntegrityMismatch => "integrity_mismatch",
            Self::UnknownProtocol { .. } => "unknown_protocol",
            Self::Conflict { .. } => "conflict",
        }
    }
}

impl std::fmt::Display for DomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for DomainError {}
