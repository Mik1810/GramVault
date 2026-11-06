use super::{navigation::*, *};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildrenQuery {
    pub vault_id: VaultId,
    pub parent_id: NodeId,
    pub limit: PageSize,
    pub visibility: Visibility,
    pub kind: KindFilter,
}
impl ChildrenQuery {
    pub fn new(vault_id: VaultId, parent_id: NodeId) -> Self {
        Self {
            vault_id,
            parent_id,
            limit: PageSize::default(),
            visibility: Visibility::Active,
            kind: KindFilter::Any,
        }
    }
}
pub(crate) fn list(
    conn: &mut Connection,
    state: &mut NavigationState,
    query: ChildrenQuery,
    cursor: Option<PageCursor>,
) -> Result<CatalogPage, CatalogError> {
    let tx = conn.transaction()?;
    let (snapshot, _) = state.snapshot(&tx, query.vault_id)?;
    let scope = Scope::Children(query.clone());
    check_cursor(cursor.as_ref(), &scope, &snapshot)?;
    let parent = get_node(&tx, query.vault_id, query.parent_id)?.ok_or(CatalogError::NotFound)?;
    if parent.kind != NodeKind::Directory {
        return Err(DomainError::ParentNotDirectory { parent: parent.id }.into());
    }
    let mut sql = PageSql::new(query.vault_id, query.visibility, query.kind);
    sql.parent(query.parent_id);
    let result = execute(
        &tx,
        sql.finish(query.limit, cursor.as_ref()),
        scope,
        snapshot,
        query.limit,
    )?;
    tx.commit()?;
    Ok(result)
}
