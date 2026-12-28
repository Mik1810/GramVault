//! What a folder holds, for the window: the files below it at any depth and
//! the bytes of their current versions. Trashed entries and earlier versions
//! are left out, so the space taken on the channel can be larger.
use super::*;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderSize {
    pub node_id: NodeId,
    pub files: u64,
    pub bytes: u64,
}

/// The sizes read before the time was up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSizes {
    pub sizes: Vec<FolderSize>,
    /// How many of the folders asked for, from the first, were read: at
    /// least one.
    pub read: usize,
}

// Both steps read only an index: the folders by ix_nodes_children_dirs, the
// sizes by ix_nodes_children_size (schema 11). UNION, not UNION ALL, so a
// damaged catalog with a loop of folders still ends.
pub(super) const SQL: &str = "WITH RECURSIVE below(id) AS (\
     SELECT ?2 UNION \
     SELECT n.node_id FROM below CROSS JOIN nodes n INDEXED BY ix_nodes_children_dirs \
      WHERE n.vault_id=?1 AND n.parent_id=below.id AND n.deleted_at IS NULL AND n.kind='dir') \
    SELECT count(*),COALESCE(sum(n.sort_size),0) FROM below CROSS JOIN nodes n INDEXED BY ix_nodes_children_size \
     WHERE n.vault_id=?1 AND n.parent_id=below.id AND n.deleted_at IS NULL AND n.kind='file'";

/// The sizes of `folders`, in the same order; one that is no longer an
/// active folder is left out. No folder is started once `time` is over:
/// folders one inside the other read the same files again and again.
pub(crate) fn sizes(
    conn: &Connection,
    vault: VaultId,
    folders: &[NodeId],
    time: Duration,
) -> Result<FolderSizes, CatalogError> {
    let start = Instant::now();
    let mut active = conn.prepare_cached(
        "SELECT 1 FROM nodes WHERE vault_id=?1 AND node_id=?2 AND kind='dir' AND deleted_at IS NULL",
    )?;
    let mut size = conn.prepare_cached(SQL)?;
    let mut sizes = Vec::with_capacity(folders.len());
    let mut read = 0;
    for &node_id in folders {
        if read > 0 && start.elapsed() >= time {
            break;
        }
        read += 1;
        let key = params![vault.as_bytes(), node_id.as_bytes()];
        if !active.exists(key)? {
            continue;
        }
        let (files, bytes): (i64, i64) = size.query_row(key, |r| Ok((r.get(0)?, r.get(1)?)))?;
        sizes.push(FolderSize {
            node_id,
            files: u64::try_from(files).map_err(|_| CatalogError::Corrupt)?,
            bytes: u64::try_from(bytes).map_err(|_| CatalogError::Corrupt)?,
        });
    }
    Ok(FolderSizes { sizes, read })
}
