//! Portable restore reference (#21): a small JSON file, free of credentials
//! and session data, naming the vault identity and the newest complete
//! checkpoint root. It lets a restore start by direct lookup even when a
//! wide history scan is incomplete. It is a starting point, not authority:
//! the root and its parts are fully validated by `restore`.
use super::history::RecoveryError;
use gramvault_catalog::{CatalogError, CatalogHandle};
use gramvault_domain::{CheckpointId, Hash256, NodeId, VaultId, WriterId};
use gramvault_protocol::scalars::{ChatId, RemoteLocator};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};

pub const REFERENCE_FORMAT: &str = "gramvault-restore-reference";
pub const REFERENCE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreReference {
    pub format: String,
    pub version: u32,
    pub vault_id: VaultId,
    pub chat_id: i64,
    pub root_node_id: NodeId,
    pub writer_id: WriterId,
    pub genesis_hash: Hash256,
    pub checkpoint_id: CheckpointId,
    pub checkpoint_root_message_id: i64,
    /// Head covered by the checkpoint; a newer head may exist remotely.
    pub checkpoint_seq: u64,
    pub checkpoint_head_hash: Hash256,
}

impl RestoreReference {
    pub fn root(&self) -> Result<RemoteLocator, RecoveryError> {
        Ok(RemoteLocator {
            chat_id: ChatId::new(self.chat_id).ok_or(CatalogError::InvalidOptions)?,
            message_id: gramvault_protocol::scalars::MessageId::new(
                self.checkpoint_root_message_id,
            )
            .ok_or(CatalogError::InvalidOptions)?,
        })
    }
}

/// Writes the reference of the newest complete checkpoint to a new file.
pub async fn export_reference(
    catalog: &CatalogHandle,
    vault: VaultId,
    genesis_hash: Hash256,
    out: &Path,
) -> Result<RestoreReference, RecoveryError> {
    let record = catalog.vault(vault).await?;
    let checkpoint = catalog
        .checkpoints(vault)
        .await?
        .into_iter()
        .find(|c| c.state == "complete" && c.root.is_some())
        .ok_or(CatalogError::NotFound)?;
    let reference = RestoreReference {
        format: REFERENCE_FORMAT.into(),
        version: REFERENCE_VERSION,
        vault_id: vault,
        chat_id: record.chat_id,
        root_node_id: record.root_id,
        writer_id: record.writer_id,
        genesis_hash,
        checkpoint_id: checkpoint.checkpoint_id,
        checkpoint_root_message_id: checkpoint.root.map_or(0, |m| m.get()),
        checkpoint_seq: checkpoint.seq,
        checkpoint_head_hash: checkpoint.head_hash,
    };
    let bytes = serde_json::to_vec_pretty(&reference).map_err(|_| RecoveryError::Io)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)
        .map_err(|_| RecoveryError::Io)?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| RecoveryError::Io)?;
    Ok(reference)
}

pub fn load_reference(path: &Path) -> Result<RestoreReference, RecoveryError> {
    let bytes = fs::read(path).map_err(|_| RecoveryError::Io)?;
    if bytes.len() > 64 * 1024 {
        return Err(RecoveryError::Io);
    }
    let reference: RestoreReference =
        serde_json::from_slice(&bytes).map_err(|_| RecoveryError::Io)?;
    if reference.format != REFERENCE_FORMAT || reference.version != REFERENCE_VERSION {
        return Err(RecoveryError::Io);
    }
    reference.root()?;
    Ok(reference)
}
