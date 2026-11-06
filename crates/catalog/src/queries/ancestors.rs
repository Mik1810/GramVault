use super::*;
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct Breadcrumb {
    /// Root first, selected node last; trashed ancestors retain their flag.
    pub nodes: Vec<Node>,
    pub snapshot: NavigationSnapshot,
}
pub(crate) fn path(
    conn: &mut Connection,
    state: &mut NavigationState,
    vault: VaultId,
    node: NodeId,
) -> Result<Breadcrumb, CatalogError> {
    let tx = conn.transaction()?;
    let (snapshot, record) = state.snapshot(&tx, vault)?;
    if let Some(cached) = state.cached((vault, node), &snapshot) {
        tx.commit()?;
        return Ok(cached);
    }
    let mut nodes = Vec::new();
    let mut visited = HashSet::new();
    let mut current = node;
    loop {
        if !visited.insert(current) || nodes.len() > usize::from(record.policy.max_depth()) {
            return Err(CatalogError::Corrupt);
        }
        let entry = get_node(&tx, vault, current)?.ok_or(if nodes.is_empty() {
            CatalogError::NotFound
        } else {
            CatalogError::Corrupt
        })?;
        if !nodes.is_empty() && entry.kind != NodeKind::Directory {
            return Err(CatalogError::Corrupt);
        }
        let parent = entry.parent_id;
        nodes.push(entry);
        match parent {
            Some(id) => current = id,
            None => {
                if current != record.root_id {
                    return Err(CatalogError::Corrupt);
                }
                break;
            }
        }
    }
    nodes.reverse();
    let result = Breadcrumb { nodes, snapshot };
    tx.commit()?;
    state.cache((vault, node), result.clone());
    Ok(result)
}
