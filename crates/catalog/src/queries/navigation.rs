use super::{ancestors::Breadcrumb, *};
use rusqlite::types::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSize(u16);
impl PageSize {
    pub fn new(value: u16) -> Result<Self, CatalogError> {
        if !(1..=1000).contains(&value) {
            return Err(CatalogError::InvalidOptions);
        }
        Ok(Self(value))
    }
    pub fn get(self) -> u16 {
        self.0
    }
}
impl Default for PageSize {
    fn default() -> Self {
        Self(200)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Active,
    Trashed,
    All,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KindFilter {
    Any,
    Files,
    Directories,
}
/// How the files of a folder are ordered; folders always come first, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    /// By extension, then name (index ix_nodes_children_type).
    Type,
    /// By size of the current version, then name.
    Size,
    /// By upload time of the current version, then name.
    Uploaded,
}
impl SortKey {
    /// The SQL value sorted on before the name, if any.
    fn expression(self) -> Option<&'static str> {
        match self {
            Self::Name => None,
            Self::Type => Some("gv_extension(n.name_key)"),
            // Copies on the node row kept by triggers (schema 11), so the
            // order walks ix_nodes_children_size / _uploaded.
            Self::Size => Some("n.sort_size"),
            Self::Uploaded => Some("n.sort_uploaded"),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteAvailability {
    Available,
    Unknown,
    Inaccessible,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeEntry {
    pub node: Node,
    pub current_version_id: Option<VersionId>,
    pub blob_id: Option<BlobId>,
    pub sha256: Option<Hash256>,
    pub size: Option<u64>,
    pub availability: Option<RemoteAvailability>,
    /// When the current version was uploaded (files only).
    pub uploaded_at: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationSnapshot {
    epoch: OperationId,
    generation: i64,
    head_seq: u64,
    head_hash: Hash256,
}
impl NavigationSnapshot {
    pub fn generation(&self) -> i64 {
        self.generation
    }
    pub fn head_seq(&self) -> u64 {
        self.head_seq
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Scope {
    Children(children::ChildrenQuery),
    Search(search::SearchQuery, search::SearchOrder),
}
/// Opaque, process-local cursor. Query scope, BINARY name/id order and snapshot
/// cannot be edited by callers; it is deliberately not a persisted wire token.
#[derive(Debug, Clone)]
pub struct PageCursor {
    pub(super) scope: Scope,
    pub(super) snapshot: NavigationSnapshot,
    pub(super) key: String,
    pub(super) id: NodeId,
    /// Folder listings show folders first, and a search inside names shows
    /// the names that start with the text first: true once that first range
    /// is over and the cursor walks the second one.
    pub(super) files: bool,
    /// The last row's sort value for folded search, type, size or date.
    pub(super) value: Value,
}
impl PageCursor {
    /// The cursor that starts the files of a folder listing.
    pub(super) fn files_start(scope: Scope, snapshot: NavigationSnapshot, id: NodeId) -> Self {
        Self {
            scope,
            snapshot,
            key: String::new(),
            id,
            files: true,
            value: Value::Null,
        }
    }
    /// True for the cursor made by `files_start`: real name keys are never empty.
    pub(super) fn starts_files(&self) -> bool {
        self.files && self.key.is_empty()
    }
}
#[derive(Debug, Clone)]
pub struct CatalogPage {
    pub items: Vec<NodeEntry>,
    pub next: Option<PageCursor>,
    pub snapshot: NavigationSnapshot,
    /// In a search inside names: the first item whose name contains the text
    /// after its start, when the page has one. Every later item does too.
    pub inside_from: Option<usize>,
}
pub(crate) struct NavigationState {
    epoch: OperationId,
    breadcrumbs: VecDeque<((VaultId, NodeId), Breadcrumb)>,
}
impl NavigationState {
    pub fn new() -> Self {
        Self {
            epoch: OperationId::new_random(),
            breadcrumbs: VecDeque::new(),
        }
    }
    pub(super) fn snapshot(
        &mut self,
        conn: &Connection,
        vault: VaultId,
    ) -> Result<(NavigationSnapshot, VaultRecord), CatalogError> {
        let generation: i64 = conn.query_row(
            "SELECT generation FROM catalog_generation WHERE singleton=1",
            [],
            |r| r.get(0),
        )?;
        if generation < 0 {
            return Err(CatalogError::Corrupt);
        }
        let record = super::vault(conn, vault)?;
        let snapshot = NavigationSnapshot {
            epoch: self.epoch,
            generation,
            head_seq: record.head_seq,
            head_hash: record.head_hash,
        };
        // All catalog writes relevant to names, ancestors, size or remote status
        // bump the persisted generation, including writes on other connections.
        self.breadcrumbs
            .retain(|(_, b)| b.snapshot.epoch == self.epoch && b.snapshot.generation == generation);
        Ok((snapshot, record))
    }
    pub(super) fn cached(
        &mut self,
        key: (VaultId, NodeId),
        snapshot: &NavigationSnapshot,
    ) -> Option<Breadcrumb> {
        let index = self
            .breadcrumbs
            .iter()
            .position(|(k, b)| *k == key && &b.snapshot == snapshot)?;
        let item = self.breadcrumbs.remove(index)?;
        let result = item.1.clone();
        self.breadcrumbs.push_back(item);
        Some(result)
    }
    pub(super) fn cache(&mut self, key: (VaultId, NodeId), value: Breadcrumb) {
        if self.breadcrumbs.len() == 128 {
            self.breadcrumbs.pop_front();
        }
        self.breadcrumbs.push_back((key, value));
    }
}

// Join exactly the current version and its blob. The correlated aggregate
// prevents multiple Telegram copies from duplicating a node in a page: the
// best whole copy counts, and for a file in parts (#87) the worst part.
const PROJECTION: &str = "SELECT n.node_id,n.parent_id,n.kind,n.name,n.name_key,n.revision,n.deleted_at IS NOT NULL,n.vault_id,v.version_id,b.blob_id,b.sha256,b.size,COALESCE((SELECT max(CASE r.availability WHEN 'available' THEN 4 WHEN 'unknown' THEN 3 WHEN 'inaccessible' THEN 2 ELSE 1 END) FROM remote_objects r WHERE r.vault_id=b.vault_id AND r.blob_id=b.blob_id),(SELECT min(CASE q.availability WHEN 'available' THEN 4 WHEN 'unknown' THEN 3 WHEN 'inaccessible' THEN 2 ELSE 1 END) FROM blob_parts q WHERE q.vault_id=b.vault_id AND q.blob_id=b.blob_id),3),v.created_at FROM nodes n LEFT JOIN versions v ON v.vault_id=n.vault_id AND v.node_id=n.node_id AND v.version_id=n.current_version_id LEFT JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id WHERE n.vault_id=?";

pub(super) struct PageSql {
    pub sql: String,
    pub values: Vec<Value>,
}
impl PageSql {
    pub fn new(vault: VaultId, visibility: Visibility, kind: KindFilter) -> Self {
        let mut q = Self {
            sql: PROJECTION.into(),
            values: vec![Value::Blob(vault.into_bytes().to_vec())],
        };
        q.sql.push_str(match visibility {
            Visibility::Active => " AND n.deleted_at IS NULL",
            Visibility::Trashed => " AND n.deleted_at IS NOT NULL",
            Visibility::All => "",
        });
        q.sql.push_str(match kind {
            KindFilter::Any => "",
            KindFilter::Files => " AND n.kind='file'",
            KindFilter::Directories => " AND n.kind='dir'",
        });
        q
    }
    pub fn parent(&mut self, parent: NodeId) {
        self.sql.push_str(" AND n.parent_id=?");
        self.values.push(Value::Blob(parent.into_bytes().to_vec()));
    }
    pub fn prefix(&mut self, prefix: &str, order: search::SearchOrder) {
        self.sql.push_str(" AND n.parent_id IS NOT NULL");
        if !prefix.is_empty() {
            let column = order.column();
            self.sql.push_str(&format!(" AND {column}>=?"));
            self.values.push(prefix.to_owned().into());
            if let Some(upper) = search::prefix_successor(prefix) {
                self.sql.push_str(&format!(" AND {column}<?"));
                self.values.push(upper.into());
            }
        }
    }
    /// Names that contain `text` after their first character: the ones that
    /// start with it are the [Self::prefix] range. `instr` matches literally,
    /// so `%` and `_` are ordinary characters, and it cannot use the index:
    /// the ordered walk stops once the page is full.
    pub fn inside(&mut self, text: &str, order: search::SearchOrder) {
        let column = order.column();
        self.sql.push_str(&format!(
            " AND n.parent_id IS NOT NULL AND instr({column},?)>1"
        ));
        self.values.push(text.to_owned().into());
    }
    pub fn finish_search(
        self,
        limit: PageSize,
        cursor: Option<&PageCursor>,
        order: search::SearchOrder,
    ) -> Self {
        let leading_column = (order == search::SearchOrder::Folded).then(|| order.column());
        self.finish_ordered(limit, cursor, leading_column, false)
    }
    /// Orders by `sort` (then name and id, all in the same direction) and
    /// continues after `cursor`.
    pub fn finish_sorted(
        self,
        limit: PageSize,
        cursor: Option<&PageCursor>,
        sort: SortKey,
        descending: bool,
    ) -> Self {
        self.finish_ordered(limit, cursor, sort.expression(), descending)
    }

    fn finish_ordered(
        mut self,
        limit: PageSize,
        cursor: Option<&PageCursor>,
        leading_column: Option<&str>,
        descending: bool,
    ) -> Self {
        let (op, dir) = if descending {
            ("<", " DESC")
        } else {
            (">", "")
        };
        if let Some(c) = cursor {
            // name_key is declared COLLATE BINARY in the schema. Keep the left
            // row-value operands as bare columns: wrapping them in COLLATE here
            // prevents SQLite from using the name/id range as an index seek.
            match leading_column {
                Some(expression) => {
                    self.sql.push_str(&format!(
                        " AND ({expression},n.name_key,n.node_id){op}(?,?,?)"
                    ));
                    self.values.push(c.value.clone());
                }
                None => self
                    .sql
                    .push_str(&format!(" AND (n.name_key,n.node_id){op}(?,?)")),
            }
            self.values.push(c.key.clone().into());
            self.values.push(Value::Blob(c.id.into_bytes().to_vec()));
        }
        let first = leading_column
            .map(|expression| format!("{expression}{dir},"))
            .unwrap_or_default();
        self.sql.push_str(&format!(
            " ORDER BY {first}n.name_key COLLATE BINARY{dir},n.node_id{dir} LIMIT ?"
        ));
        self.values.push((i64::from(limit.get()) + 1).into());
        self
    }
}
pub(super) fn check_cursor(
    cursor: Option<&PageCursor>,
    scope: &Scope,
    snapshot: &NavigationSnapshot,
) -> Result<(), CatalogError> {
    if let Some(c) = cursor {
        if &c.scope != scope {
            return Err(CatalogError::InvalidCursor);
        }
        if &c.snapshot != snapshot {
            return Err(CatalogError::StaleCursor);
        }
    }
    Ok(())
}
pub(super) fn execute_sorted(
    conn: &Connection,
    q: PageSql,
    scope: Scope,
    snapshot: NavigationSnapshot,
    limit: PageSize,
    sort: SortKey,
) -> Result<CatalogPage, CatalogError> {
    let mut stmt = conn.prepare_cached(&q.sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(q.values))?;
    let mut items = Vec::with_capacity(usize::from(limit.get()) + 1);
    while let Some(row) = rows.next()? {
        let node = super::decode(row)?;
        let current_version_id = row
            .get::<_, Option<Vec<u8>>>(8)?
            .map(|b| VersionId::from_bytes(bytes16(b)?).map_err(CatalogError::from))
            .transpose()?;
        let blob_id = row
            .get::<_, Option<Vec<u8>>>(9)?
            .map(|b| BlobId::from_bytes(bytes16(b)?).map_err(CatalogError::from))
            .transpose()?;
        let sha256 = row
            .get::<_, Option<Vec<u8>>>(10)?
            .map(|b| {
                Ok::<_, CatalogError>(Hash256::from_bytes(
                    b.try_into().map_err(|_| CatalogError::Corrupt)?,
                ))
            })
            .transpose()?;
        let size = row
            .get::<_, Option<i64>>(11)?
            .map(|s| u64::try_from(s).map_err(|_| CatalogError::Corrupt))
            .transpose()?;
        let availability = if node.kind == NodeKind::File {
            if current_version_id.is_none()
                || blob_id.is_none()
                || sha256.is_none()
                || size.is_none()
            {
                return Err(CatalogError::Corrupt);
            }
            Some(match row.get::<_, i64>(12)? {
                4 => RemoteAvailability::Available,
                3 => RemoteAvailability::Unknown,
                2 => RemoteAvailability::Inaccessible,
                1 => RemoteAvailability::Missing,
                _ => return Err(CatalogError::Corrupt),
            })
        } else {
            None
        };
        let uploaded_at: Option<String> = row.get(13)?;
        items.push(NodeEntry {
            node,
            current_version_id,
            blob_id,
            sha256,
            size,
            availability,
            uploaded_at,
        });
    }
    let next = if items.len() > usize::from(limit.get()) {
        items.pop();
        let last = items.last().ok_or(CatalogError::Corrupt)?;
        let name = last.node.name.as_ref().ok_or(CatalogError::Corrupt)?;
        let key = name.key().as_str().to_owned();
        let value = match sort {
            SortKey::Name if matches!(scope, Scope::Search(_, search::SearchOrder::Folded)) => {
                Value::Text(gramvault_domain::search_key::fold(name.as_str()))
            }
            SortKey::Name => Value::Null,
            SortKey::Type => Value::Text(crate::connection::extension(&key).to_owned()),
            SortKey::Size => last
                .size
                .map_or(Value::Null, |size| Value::Integer(size as i64)),
            SortKey::Uploaded => last.uploaded_at.clone().map_or(Value::Null, Value::Text),
        };
        Some(PageCursor {
            scope,
            snapshot: snapshot.clone(),
            key,
            id: last.node.id,
            files: false,
            value,
        })
    } else {
        None
    };
    Ok(CatalogPage {
        items,
        next,
        snapshot,
        inside_from: None,
    })
}
