use super::{navigation::*, *};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildrenQuery {
    pub vault_id: VaultId,
    pub parent_id: NodeId,
    pub limit: PageSize,
    pub visibility: Visibility,
    pub kind: KindFilter,
    /// Order of the files; folders always come first, by name.
    pub sort: SortKey,
    pub descending: bool,
}
impl ChildrenQuery {
    pub fn new(vault_id: VaultId, parent_id: NodeId) -> Self {
        Self {
            vault_id,
            parent_id,
            limit: PageSize::default(),
            visibility: Visibility::Active,
            kind: KindFilter::Any,
            sort: SortKey::Name,
            descending: false,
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
    // Folders have no size, type or upload time: they are ordered by name,
    // reversed only when the files are ordered by name too.
    let folder_order = (
        SortKey::Name,
        query.sort == SortKey::Name && query.descending,
    );
    let file_order = (query.sort, query.descending);
    let page = |kind: KindFilter,
                (sort, descending): (SortKey, bool),
                limit: PageSize,
                after: Option<&PageCursor>| {
        let mut sql = PageSql::new(query.vault_id, query.visibility, kind);
        sql.parent(query.parent_id);
        execute_sorted(
            &tx,
            sql.finish_sorted(limit, after, sort, descending),
            scope.clone(),
            snapshot.clone(),
            limit,
            sort,
        )
    };
    if query.kind != KindFilter::Any {
        let order = if query.kind == KindFilter::Directories {
            folder_order
        } else {
            file_order
        };
        let result = page(query.kind, order, query.limit, cursor.as_ref())?;
        tx.commit()?;
        return Ok(result);
    }
    // Folders first, then files, as in Windows Explorer. Two ranges of the
    // index: the cursor records which one it walks.
    let result = if let Some(after) = cursor.as_ref().filter(|c| c.files) {
        let after = (!after.starts_files()).then_some(after);
        files_page(page(KindFilter::Files, file_order, query.limit, after)?)
    } else {
        let mut folders = page(
            KindFilter::Directories,
            folder_order,
            query.limit,
            cursor.as_ref(),
        )?;
        if folders.next.is_none() {
            let room = usize::from(query.limit.get()) - folders.items.len();
            let one = PageSize::new(1)?;
            if room == 0
                && !page(KindFilter::Files, file_order, one, None)?
                    .items
                    .is_empty()
            {
                // Exactly one page of folders: the next page starts the files.
                folders.next = Some(PageCursor::files_start(
                    scope.clone(),
                    snapshot.clone(),
                    query.parent_id,
                ));
            } else if room > 0 {
                let room = PageSize::new(u16::try_from(room).map_err(|_| CatalogError::Corrupt)?)?;
                let files = files_page(page(KindFilter::Files, file_order, room, None)?);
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
