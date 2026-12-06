use crate::{
    CatalogError,
    queries::{self, SqlTreeView},
};
use gramvault_domain::{
    commands::{Action, Command},
    *,
};
use gramvault_protocol::scalars::Timestamp;
use rusqlite::{Connection, TransactionBehavior, params};

/// Explicit local catalog seed. It does not initialize a Telegram vault or prove
/// remote bootstrap authority; that remains the caller's protocol responsibility.
#[derive(Debug, Clone)]
pub struct VaultSeed {
    pub vault_id: VaultId,
    pub account_id: i64,
    pub chat_id: i64,
    pub root_id: NodeId,
    pub writer_id: WriterId,
    pub genesis_hash: Hash256,
    pub policy: VaultPolicy,
    /// An encrypted archive (#90): the SHA-256 of its archive key's
    /// recipient, from its v2 bootstrap. `None` for a protocol 1 archive.
    pub recipient_sha256: Option<Hash256>,
}

impl VaultSeed {
    pub(crate) fn protocol_version(&self) -> i64 {
        if self.recipient_sha256.is_some() {
            2
        } else {
            1
        }
    }
}

pub(crate) fn create_vault(conn: &mut Connection, seed: &VaultSeed) -> Result<(), CatalogError> {
    if seed.account_id <= 0 || seed.chat_id >= 0 {
        return Err(CatalogError::InvalidOptions);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("INSERT INTO vaults(vault_id,account_id,chat_id,root_id,writer_id,protocol_version,normalization_version,max_depth,max_name_utf8_bytes,head_seq,head_hash) VALUES(?1,?2,?3,?4,?5,1,1,?6,?7,0,?8)",params![seed.vault_id.as_bytes(),seed.account_id,seed.chat_id,seed.root_id.as_bytes(),seed.writer_id.as_bytes(),seed.policy.max_depth(),seed.policy.max_name_utf8_bytes() as i64,seed.genesis_hash.as_bytes()])?;
    // An encrypted archive (#90) is written as protocol 1 first, then
    // marked: only schema 14 knows the column, older test schemas never
    // see it.
    if let Some(recipient) = &seed.recipient_sha256 {
        tx.execute(
            "UPDATE vaults SET protocol_version=?2,recipient_sha256=?3 WHERE vault_id=?1",
            params![
                seed.vault_id.as_bytes(),
                seed.protocol_version(),
                recipient.as_bytes()
            ],
        )?;
    }
    tx.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision) VALUES(?1,?2,NULL,'dir',NULL,NULL,1)",params![seed.vault_id.as_bytes(),seed.root_id.as_bytes()])?;
    tx.commit()?;
    Ok(())
}
pub(crate) fn directory(
    conn: &mut Connection,
    vault_id: VaultId,
    node_id: NodeId,
    parent_id: NodeId,
    name: &LogicalName,
) -> Result<(), CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let record = queries::vault(&tx, vault_id)?;
    let command = Command {
        operation_id: OperationId::new_random(),
        vault_id,
        action: Action::CreateDirectory {
            node_id,
            parent_id,
            name: name.clone(),
        },
    };
    gramvault_domain::commands::validate(
        &command,
        &SqlTreeView::new(&tx, vault_id),
        &record.context(),
    )?;
    tx.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision) VALUES(?1,?2,?3,'dir',?4,?5,1)",params![vault_id.as_bytes(),node_id.as_bytes(),parent_id.as_bytes(),name.as_str(),name.key().as_str()])?;
    tx.commit()?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct FileMetadata {
    pub vault_id: VaultId,
    pub node_id: NodeId,
    pub parent_id: NodeId,
    pub name: LogicalName,
    pub version_id: VersionId,
    pub blob_id: BlobId,
    pub sha256: Hash256,
    pub size: u64,
    pub created_at: Timestamp,
}
pub(crate) fn file(conn: &mut Connection, file: &FileMetadata) -> Result<(), CatalogError> {
    file_inner(conn, file, false)
}
pub(crate) fn file_inner(
    conn: &mut Connection,
    file: &FileMetadata,
    fault: bool,
) -> Result<(), CatalogError> {
    let size = i64::try_from(file.size).map_err(|_| CatalogError::InvalidOptions)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let record = queries::vault(&tx, file.vault_id)?;
    let command = Command {
        operation_id: OperationId::new_random(),
        vault_id: file.vault_id,
        action: Action::CreateFile {
            node_id: file.node_id,
            parent_id: file.parent_id,
            name: file.name.clone(),
            version_id: file.version_id,
            blob_id: file.blob_id,
        },
    };
    gramvault_domain::commands::validate(
        &command,
        &SqlTreeView::new(&tx, file.vault_id),
        &record.context(),
    )?;
    tx.execute("INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,?4) ON CONFLICT(vault_id,blob_id) DO NOTHING",params![file.vault_id.as_bytes(),file.blob_id.as_bytes(),file.sha256.as_bytes(),size])?;
    let (hash, existing_size): (Vec<u8>, i64) = tx.query_row(
        "SELECT sha256,size FROM blobs WHERE vault_id=?1 AND blob_id=?2",
        params![file.vault_id.as_bytes(), file.blob_id.as_bytes()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if hash != file.sha256.as_bytes() || existing_size != size {
        return Err(DomainError::IntegrityMismatch.into());
    }
    tx.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision,current_version_id) VALUES(?1,?2,?3,'file',?4,?5,1,?6)",params![file.vault_id.as_bytes(),file.node_id.as_bytes(),file.parent_id.as_bytes(),file.name.as_str(),file.name.key().as_str(),file.version_id.as_bytes()])?;
    if fault {
        return Err(CatalogError::Corrupt);
    }
    tx.execute("INSERT INTO versions(vault_id,version_id,node_id,blob_id,created_at) VALUES(?1,?2,?3,?4,?5)",params![file.vault_id.as_bytes(),file.version_id.as_bytes(),file.node_id.as_bytes(),file.blob_id.as_bytes(),file.created_at.as_str()])?;
    tx.commit()?;
    Ok(())
}
