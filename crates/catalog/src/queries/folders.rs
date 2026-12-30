//! What a listing says about folders beyond their row.
use super::*;
use std::collections::HashSet;

/// The active folders right inside `parent` with one of `names`, by name.
pub(crate) fn named(
    conn: &Connection,
    vault: VaultId,
    parent: NodeId,
    names: &[LogicalName],
) -> Result<Vec<Node>, CatalogError> {
    let mut keys: Vec<_> = names.iter().map(LogicalName::key).collect();
    keys.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    keys.dedup_by(|a, b| a.as_str() == b.as_str());
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {NODE_COLUMNS} FROM nodes INDEXED BY ix_nodes_children \
         WHERE vault_id=?1 AND parent_id=?2 AND name_key=?3 AND deleted_at IS NULL AND kind='dir'"
    ))?;
    let mut found = Vec::new();
    for key in keys {
        let mut rows = stmt.query(params![vault.as_bytes(), parent.as_bytes(), key.as_str()])?;
        while let Some(row) = rows.next()? {
            found.push(decode(row)?);
        }
    }
    Ok(found)
}

/// Those of `folders` with nothing inside, not even a folder; what is in the
/// trash does not count. One step in the index for each.
pub(crate) fn empty(
    conn: &Connection,
    vault: VaultId,
    folders: impl IntoIterator<Item = NodeId>,
) -> Result<HashSet<NodeId>, CatalogError> {
    let mut inside = conn.prepare_cached(
        "SELECT 1 FROM nodes INDEXED BY ix_nodes_children \
         WHERE vault_id=?1 AND parent_id=?2 AND deleted_at IS NULL LIMIT 1",
    )?;
    let mut empty = HashSet::new();
    for folder in folders {
        if !inside.exists(params![vault.as_bytes(), folder.as_bytes()])? {
            empty.insert(folder);
        }
    }
    Ok(empty)
}
