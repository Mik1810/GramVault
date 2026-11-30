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
    let page = |kind: KindFilter, limit: PageSize, after: Option<&PageCursor>| {
        let mut sql = PageSql::new(query.vault_id, query.visibility, kind);
        sql.parent(query.parent_id);
        execute(
            &tx,
            sql.finish(limit, after),
            scope.clone(),
            snapshot.clone(),
            limit,
        )
    };
    if query.kind != KindFilter::Any {
        let result = page(query.kind, query.limit, cursor.as_ref())?;
        tx.commit()?;
        return Ok(result);
    }
    // Folders first, then files, each by name as in Windows Explorer. Two
    // ranges of the same name index: the cursor records which one it walks.
    let result = if cursor.as_ref().is_some_and(|c| c.files) {
        files_page(page(KindFilter::Files, query.limit, cursor.as_ref())?)
    } else {
        let mut folders = page(KindFilter::Directories, query.limit, cursor.as_ref())?;
        if folders.next.is_none() {
            let room = usize::from(query.limit.get()) - folders.items.len();
            let one = PageSize::new(1)?;
            if room == 0 && !page(KindFilter::Files, one, None)?.items.is_empty() {
                // Exactly one page of folders: the next page starts the files.
                folders.next = Some(PageCursor {
                    scope: scope.clone(),
                    snapshot: snapshot.clone(),
                    key: String::new(),
                    id: query.parent_id,
                    files: true,
                });
            } else if room > 0 {
                let room = PageSize::new(u16::try_from(room).map_err(|_| CatalogError::Corrupt)?)?;
                let files = files_page(page(KindFilter::Files, room, None)?);
                folders.items.extend(files.items);
                folders.next = files.next;
            }
        }
        folders
    };
    tx.commit()?;
    Ok(result)
}

/// Marks the cursor of a files page so the next page continues the files.
fn files_page(mut page: CatalogPage) -> CatalogPage {
    if let Some(next) = page.next.as_mut() {
        next.files = true;
    }
    page
}
