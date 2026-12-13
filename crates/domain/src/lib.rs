//! Storage-independent identities, name policy and mutation preconditions.
//! Validation reads a consistent catalog snapshot; it never performs I/O or commits.
pub mod commands;
pub mod errors;
pub mod ids;
pub mod names;
pub mod nodes;
pub mod search_key;

pub use errors::DomainError;
pub use ids::{
    BlobId, CheckpointId, EventId, Hash256, JobId, NodeId, OperationId, VaultId, VersionId,
    WriterId,
};
pub use names::{ExportPath, LogicalName, NameKey};
pub use nodes::{Node, NodeKind, Revision, TreeView, VaultPolicy};
