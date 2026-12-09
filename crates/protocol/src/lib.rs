//! GramVault remote protocol: strict wire format for control documents, v1
//! and v2 (the encrypted archive of #90, see `crypto` and
//! docs/PROTOCOL_V2.md).
//!
//! This crate only validates and produces bytes. It never talks to Telegram,
//! never touches SQLite and never decides chain/replay outcomes: that is the
//! reducer's job (GV-11). Every parser keeps the exact original bytes and the
//! SHA-256 computed over them; hashes are never computed over re-serialized
//! values.

pub mod caption;
pub mod checkpoint;
pub mod crypto;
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
/// The same envelope in an encrypted archive (#90): every document but the
/// bootstrap is an age file (see `crypto` and docs/PROTOCOL_V2.md).
pub const PROTOCOL_VERSION_ENCRYPTED: u64 = 2;
/// Name equivalence version declared by bootstrap and checkpoint root.
pub const NORMALIZATION_VERSION: u64 = 1;
/// Checkpoint root/record format version.
pub const CHECKPOINT_VERSION: u64 = 1;
