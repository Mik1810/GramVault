//! SQLite metadata catalog. User payload files stay on Telegram/on disk.
#![forbid(unsafe_code)]
pub mod actor;
pub mod apply;
mod connection;
mod error;
pub mod migrations;
pub mod outbox;
pub mod queries;
pub mod transactions;

pub use actor::{Catalog, CatalogHandle, CatalogOptions};
pub use error::CatalogError;
pub use queries::{CatalogInfo, CheckpointInfo, SqlTreeView, VaultRecord};
pub use transactions::{FileMetadata, VaultSeed};

#[cfg(test)]
mod tests;
