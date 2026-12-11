use super::{navigation::*, *};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPrefix {
    folded: String,
    legacy: NameKey,
}
impl SearchPrefix {
    pub fn new(text: &str) -> Result<Self, CatalogError> {
        if text.len() > 1024 {
            return Err(CatalogError::InvalidOptions);
        }
        Ok(Self {
            folded: gramvault_domain::search_key::fold(text),
            legacy: NameKey::for_prefix(text),
        })
    }
    pub fn as_str(&self) -> &str {
        &self.folded
    }

    pub(super) fn for_order(&self, order: SearchOrder) -> &str {
        match order {
            SearchOrder::Legacy => self.legacy.as_str(),
            SearchOrder::Folded => self.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchOrder {
    Legacy,
    Folded,
}

impl SearchOrder {
    pub(super) fn column(self) -> &'static str {
        match self {
            Self::Legacy => "n.name_key",
            Self::Folded => "n.search_key",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub vault_id: VaultId,
    pub prefix: SearchPrefix,
    pub limit: PageSize,
    pub visibility: Visibility,
    pub kind: KindFilter,
    /// Also finds names that contain the text after their start. These come
    /// after every name that starts with it, each group in name order, and
    /// [CatalogPage::inside_from] marks where they begin.
    pub inside: bool,
}
impl SearchQuery {
    pub fn new(vault_id: VaultId, prefix: &str) -> Result<Self, CatalogError> {
        Ok(Self {
            vault_id,
            prefix: SearchPrefix::new(prefix)?,
            limit: PageSize::default(),
            visibility: Visibility::Active,
            kind: KindFilter::Any,
            inside: false,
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
    // A read-only viewer may open an older catalog before the writer migrates
    // it. Read the version in the same snapshot used to validate the cursor.
    let version = tx.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
    let order = if version >= 17 {
        SearchOrder::Folded
    } else {
        SearchOrder::Legacy
    };
    let scope = Scope::Search(query.clone(), order);
    check_cursor(cursor.as_ref(), &scope, &snapshot)?;
    let text = query.prefix.for_order(order);
    let page = |inside: bool, limit: PageSize, after: Option<&PageCursor>| {
        let mut sql = PageSql::new(query.vault_id, query.visibility, query.kind);
        if inside {
            sql.inside(text, order);
        } else {
            sql.prefix(text, order);
        }
        execute_sorted(
            &tx,
            sql.finish_search(limit, after, order),
            scope.clone(),
            snapshot.clone(),
            limit,
            SortKey::Name,
        )
    };
    // Names that start with the text, then names that contain it further on:
    // two ranges of the same key order. The cursor records which one it walks.
    let inside = query.inside && !text.is_empty();
    let result = if let Some(after) = cursor.as_ref().filter(|c| c.files) {
        let after = (!after.starts_files()).then_some(after);
        inside_page(page(true, query.limit, after)?)
    } else {
        let mut first = page(false, query.limit, cursor.as_ref())?;
        if inside && first.next.is_none() {
            let room = usize::from(query.limit.get()) - first.items.len();
            if room == 0 {
                if !page(true, PageSize::new(1)?, None)?.items.is_empty() {
                    let last = first.items.last().ok_or(CatalogError::Corrupt)?.node.id;
                    first.next = Some(PageCursor::files_start(
                        scope.clone(),
                        snapshot.clone(),
                        last,
                    ));
                }
            } else {
                let room = PageSize::new(u16::try_from(room).map_err(|_| CatalogError::Corrupt)?)?;
                let rest = inside_page(page(true, room, None)?);
                if !rest.items.is_empty() {
                    first.inside_from = Some(first.items.len());
                }
                first.items.extend(rest.items);
                first.next = rest.next;
            }
        }
        first
    };
    tx.commit()?;
    Ok(result)
}

/// Marks a page of names that contain the text after their start.
fn inside_page(mut page: CatalogPage) -> CatalogPage {
    if !page.items.is_empty() {
        page.inside_from = Some(0);
    }
    if let Some(next) = page.next.as_mut() {
        next.files = true;
    }
    page
}
