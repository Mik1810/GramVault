use super::{navigation::*, *};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPrefix(NameKey);
impl SearchPrefix {
    pub fn new(text: &str) -> Result<Self, CatalogError> {
        if text.len() > 1024 {
            return Err(CatalogError::InvalidOptions);
        }
        Ok(Self(NameKey::for_prefix(text)))
    }
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub vault_id: VaultId,
    pub prefix: SearchPrefix,
    pub limit: PageSize,
    pub visibility: Visibility,
    pub kind: KindFilter,
}
impl SearchQuery {
    pub fn new(vault_id: VaultId, prefix: &str) -> Result<Self, CatalogError> {
        Ok(Self {
            vault_id,
            prefix: SearchPrefix::new(prefix)?,
            limit: PageSize::default(),
            visibility: Visibility::Active,
            kind: KindFilter::Any,
        })
    }
}
/// Smallest scalar sequence above every string starting with `prefix`.
/// UTF-8 BINARY order preserves scalar order; surrogate codepoints are skipped.
pub fn prefix_successor(prefix: &str) -> Option<String> {
    for (index, ch) in prefix.char_indices().rev() {
        let value = ch as u32;
        if value == 0x10ffff {
            continue;
        }
        let next = if value == 0xd7ff { 0xe000 } else { value + 1 };
        let mut upper = prefix[..index].to_owned();
        upper.push(char::from_u32(next)?);
        return Some(upper);
    }
    None
}
pub(crate) fn find(
    conn: &mut Connection,
    state: &mut NavigationState,
    query: SearchQuery,
    cursor: Option<PageCursor>,
) -> Result<CatalogPage, CatalogError> {
    let tx = conn.transaction()?;
    let (snapshot, _) = state.snapshot(&tx, query.vault_id)?;
    let scope = Scope::Search(query.clone());
    check_cursor(cursor.as_ref(), &scope, &snapshot)?;
    let mut sql = PageSql::new(query.vault_id, query.visibility, query.kind);
    sql.sql.push_str(" AND n.parent_id IS NOT NULL");
    sql.prefix(&query.prefix);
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
