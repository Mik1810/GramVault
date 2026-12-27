//! SQLite metadata catalog. User payload files stay on Telegram/on disk.
#![forbid(unsafe_code)]
pub mod actor;
pub mod apply;
pub mod checkpoint;
pub mod checks;
mod connection;
pub mod content;
pub mod downloads;
mod error;
pub mod export;
pub mod fsck;
pub mod history;
pub mod jobs;
pub mod left_out;
pub mod migrations;
pub mod outbox;
pub mod publish;
pub mod queries;
mod reader;
mod seal;
pub mod transactions;

pub use actor::{Catalog, CatalogHandle, CatalogOptions};
pub use error::CatalogError;
pub use queries::{CatalogInfo, CheckpointInfo, SqlTreeView, VaultRecord};
pub use reader::{CatalogReader, PendingUpload};
pub use transactions::{FileMetadata, VaultSeed};

#[cfg(test)]
mod tests;
