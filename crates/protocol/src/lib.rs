//! GramVault remote protocol v1: strict wire format for control documents.
//!
//! This crate only validates and produces bytes. It never talks to Telegram,
//! never touches SQLite and never decides chain/replay outcomes: that is the
//! reducer's job (GV-11). Every parser keeps the exact original bytes and the
//! SHA-256 computed over them; hashes are never computed over re-serialized
//! values.

pub mod caption;
pub mod checkpoint;
pub mod domain;
mod error;
pub mod hashing;
pub mod limits;
pub mod reducer;
pub mod scalars;
mod strict;
pub mod wire;

pub use error::ProtocolError;
pub use hashing::{Hash256, Sha256Stream, sha256};

/// Envelope/semantics version written in bootstrap, events and checkpoint root.
pub const PROTOCOL_VERSION: u64 = 1;
/// Name equivalence version declared by bootstrap and checkpoint root.
pub const NORMALIZATION_VERSION: u64 = 1;
/// Checkpoint root/record format version.
pub const CHECKPOINT_VERSION: u64 = 1;
