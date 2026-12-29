use gramvault_catalog::{
    CatalogError, CatalogReader,
    queries::{
        KindFilter, NodeEntry, PageCursor, RemoteAvailability, SortKey, Visibility,
        children::ChildrenQuery, order::FileOrder, search::SearchQuery,
    },
};
use gramvault_domain::{
    LogicalName, Node, NodeId, NodeKind, OperationId, VaultId, VersionId, search_key,
};
use gramvault_platform::paths::AppPaths;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    // Preserve the full signed SQLite account ID across JavaScript IPC.
    pub account: String,
    pub vault: VaultId,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewRequest {
    pub source: Source,
    pub folder: Option<NodeId>,
    pub prefix: Option<String>,
    pub cursor: Option<OperationId>,
    /// Lists every trashed node of the vault instead of a folder.
    #[serde(default)]
    pub trash: bool,
    /// Order of the files in a folder: "name" (default), "type", "size" or
    /// "uploaded". Folders always come first.
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub descending: bool,
    /// Folders at the top of the archive listed before all the others, by
    /// name, whatever the order. The same for every page.
    #[serde(default)]
    pub first: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderRequest {
    pub source: Source,
    pub parent: NodeId,
    pub cursor: Option<OperationId>,
    /// As in [ViewRequest].
    #[serde(default)]
    pub first: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SizesRequest {
    pub source: Source,
    pub folders: Vec<NodeId>,
}

/// A folder with everything below it: current versions only, no trash.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSize {
    pub id: NodeId,
    pub bytes: String,
    pub files: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct FolderSizes {
    pub sizes: Vec<FolderSize>,
    /// How many of the folders asked for were read; the window asks again
    /// for the rest.
    pub read: usize,
}

/// The most folders one request may ask for, and the time after which it
/// answers with those read so far: other reads wait meanwhile.
const SIZES_AT_ONCE: usize = 200;
/// Names a request can put before the others.
const FIRST_FOLDERS: usize = 8;
const SIZES_TIME: std::time::Duration = std::time::Duration::from_millis(40);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: NodeId,
    pub parent_id: Option<NodeId>,
    pub name: String,
    pub kind: &'static str,
    pub revision: String,
    pub bytes: Option<String>,
    pub version_id: Option<VersionId>,
    pub availability: Option<&'static str>,
    /// When the current version was uploaded (files only), RFC 3339 UTC.
    pub uploaded_at: Option<String>,
    /// In search results, the part of the name that matches the search, as
    /// UTF-16 offsets `[start, end)` for the window.
    pub highlight: Option<[usize; 2]>,
    /// Folders only: nothing inside, not even a folder.
    pub empty: Option<bool>,
}

/// The UTF-16 range of `name` where the folded search text first occurs.
fn highlight(name: &str, folded: &str) -> Option<[usize; 2]> {
    let range = search_key::find(name, folded)?;
    let start = name[..range.start].encode_utf16().count();
    Some([start, start + name[range].encode_utf16().count()])
}

impl Entry {
    fn node(node: Node) -> Self {
        Self {
            id: node.id,
            parent_id: node.parent_id,
            // Only the root has no name: the window shows it in the user's
            // language.
            name: node
                .name
                .map_or_else(String::new, |name| name.as_str().to_owned()),
            kind: match node.kind {
                NodeKind::Directory => "folder",
                NodeKind::File => "file",
            },
            revision: node.revision.get().to_string(),
            bytes: None,
            version_id: None,
            availability: None,
            uploaded_at: None,
            highlight: None,
            empty: None,
        }
    }

    fn item(item: NodeEntry) -> Self {
        let mut entry = Self::node(item.node);
        entry.bytes = item.size.map(|size| size.to_string());
        entry.version_id = item.current_version_id;
        entry.uploaded_at = item.uploaded_at;
        entry.availability = item.availability.map(|status| match status {
            RemoteAvailability::Available => "available",
            RemoteAvailability::Unknown => "unknown",
            RemoteAvailability::Inaccessible => "inaccessible",
            RemoteAvailability::Missing => "missing",
        });
        entry
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub path: Vec<Entry>,
    pub entries: Vec<Entry>,
    pub next: Option<OperationId>,
    /// Entries in the folder, on its first page when there are more pages.
    pub total: Option<u64>,
    /// In search results, the first entry of this page whose name contains
    /// the text after its start; the entries before it start with the text.
    pub inside_from: Option<usize>,
    /// New files still uploading into this folder, shown above the list
    /// until the channel confirms them (first page of a folder only).
    pub uploading: Vec<Uploading>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Uploading {
    pub id: NodeId,
    pub name: String,
    pub bytes: Option<String>,
    /// The row of this page it goes before; None: at the end of the page.
    pub before: Option<NodeId>,
}

/// The uploads that belong on this page of a folder, and where: after the
/// files of the pages before (`after`), and before the end of this page's
/// files unless it is the last page.
fn place_uploads(
    uploads: Vec<gramvault_catalog::PendingUpload>,
    sort: SortKey,
    descending: bool,
    after: Option<&FileOrder>,
    files: &[(NodeId, FileOrder)],
    more: bool,
) -> Vec<Uploading> {
    let mut placed = Vec::new();
    for upload in uploads {
        let Ok(name) = gramvault_domain::LogicalName::new(&upload.name) else {
            continue;
        };
        let order = FileOrder::of_upload(sort, &name, upload.size, upload.node_id);
        if after.is_some_and(|end| !order.comes_after(end, descending)) {
            continue;
        }
        let before = files
            .iter()
            .find(|(_, file)| file.comes_after(&order, descending))
            .map(|(id, _)| *id);
        // Past the last file of a page with more after it: a later page.
        if before.is_none() && more {
            continue;
        }
        placed.push((
            order,
            Uploading {
                id: upload.node_id,
                name: upload.name,
                bytes: upload.size.map(|size| size.to_string()),
                before,
            },
        ));
    }
    // Several before the same row keep the listing's order among them.
    placed.sort_by(|(left, _), (right, _)| {
        if descending {
            right.cmp(left)
        } else {
            left.cmp(right)
        }
    });
    placed.into_iter().map(|(_, upload)| upload).collect()
}

/// At most this many uploads are listed with their names.
const UPLOADING_SHOWN: usize = 50;

#[derive(Debug, Serialize)]
pub struct FolderPage {
    pub entries: Vec<Entry>,
    pub next: Option<OperationId>,
}

pub struct Browser {
    root: PathBuf,
    sources: Vec<(Source, PathBuf)>,
    open: Option<OpenVault>,
    sidebar: Option<OpenVault>,
    /// For the folder sizes: a late request for an archive no longer shown
    /// must not reset the cursors of the other two.
    sizes: Option<OpenVault>,
    /// A realignment rebuilds and replaces the catalog of this vault
    /// (STORAGE-03): it is not kept open meanwhile.
    held: Option<VaultId>,
}

struct OpenVault {
    source: Source,
    reader: CatalogReader,
    root: NodeId,
    cursors: Cursors,
    /// For each next-page token of a folder: where the files of the pages
    /// before it end, so an upload is placed on one page only.
    page_ends: VecDeque<(OperationId, Option<FileOrder>)>,
}

#[derive(Default)]
struct Cursors(VecDeque<(OperationId, PageCursor)>);

impl Cursors {
    fn read(&self, token: Option<OperationId>) -> Result<Option<PageCursor>, CatalogError> {
        token
            .map(|token| {
                self.0
                    .iter()
                    .find(|(id, _)| *id == token)
                    .map(|(_, cursor)| cursor.clone())
                    .ok_or(CatalogError::StaleCursor)
            })
            .transpose()
    }

    fn remember(&mut self, cursor: Option<PageCursor>, capacity: usize) -> Option<OperationId> {
        let cursor = cursor?;
        let id = OperationId::new_random();
        if self.0.len() == capacity {
            self.0.pop_front();
        }
        self.0.push_back((id, cursor));
        Some(id)
    }
}

fn directories(path: &Path) -> Result<Vec<fs::DirEntry>, CatalogError> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut directories = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            directories.push(entry);
        }
    }
    Ok(directories)
}

impl Browser {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            sources: Vec::new(),
            open: None,
            sidebar: None,
            sizes: None,
            held: None,
        }
    }

    /// STORAGE-03: while a realignment rebuilds and replaces the catalog of
    /// `vault`, the window lets it go (Windows renames no open file) and
    /// reads of it answer busy; `None` when the realignment is over.
    pub fn hold(&mut self, vault: Option<VaultId>) {
        self.held = vault;
        if let Some(vault) = vault {
            for slot in [&mut self.open, &mut self.sidebar, &mut self.sizes] {
                if slot.as_ref().is_some_and(|open| open.source.vault == vault) {
                    *slot = None;
                }
            }
        }
    }

    /// The versions of a file (#115), in one short read; busy while the
    /// catalog is being rebuilt.
    #[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
    pub fn file_versions(
        &mut self,
        account: i64,
        vault: VaultId,
        node: NodeId,
    ) -> Result<gramvault_catalog::content::FileVersions, CatalogError> {
        if self.held == Some(vault) {
            return Err(CatalogError::Busy);
        }
        let paths = AppPaths::for_vault(&self.root, account, vault.as_uuid())
            .map_err(|_| CatalogError::InvalidOptions)?;
        CatalogReader::open(&paths.catalog.join("catalog.sqlite3"))?.file_versions(vault, node)
    }

    /// What a synced folder is compared with (#96), in one short read; busy
    /// while the catalog is being rebuilt.
    #[cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
    pub fn sync_view(
        &mut self,
        account: i64,
        vault: VaultId,
    ) -> Result<gramvault_catalog::queries::sync::SyncView, CatalogError> {
        if self.held == Some(vault) {
            return Err(CatalogError::Busy);
        }
        let paths = AppPaths::for_vault(&self.root, account, vault.as_uuid())
            .map_err(|_| CatalogError::InvalidOptions)?;
        let reader = CatalogReader::open(&paths.catalog.join("catalog.sqlite3"))?;
        if let Some(reason) = reader.vault(vault)?.read_only {
            return Err(gramvault_domain::DomainError::ReadOnly { reason }.into());
        }
        reader.sync_view(vault)
    }

    pub fn sources(&mut self) -> Result<Vec<Source>, CatalogError> {
        if !self.root.is_absolute() {
            return Err(CatalogError::InvalidOptions);
        }
        let mut sources = Vec::new();
        for account in directories(&self.root.join("accounts"))? {
            let name = account.file_name();
            let Some(id) = name.to_str().and_then(|name| name.parse::<i64>().ok()) else {
                continue;
            };
            if id <= 0 || name != id.to_string().as_str() {
                continue;
            }
            for vault in directories(&account.path().join("vaults"))? {
                let Some(vault_id) = vault
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse::<VaultId>().ok())
                else {
                    continue;
                };
                let paths = AppPaths::for_vault(&self.root, id, vault_id.as_uuid())
                    .map_err(|_| CatalogError::InvalidOptions)?;
                let path = paths.catalog.join("catalog.sqlite3");
                match fs::symlink_metadata(&path) {
                    Ok(metadata) if metadata.is_file() => sources.push((
                        Source {
                            account: id.to_string(),
                            vault: vault_id,
                        },
                        path,
                    )),
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        sources.sort_by(|(left, _), (right, _)| {
            (&left.account, left.vault).cmp(&(&right.account, right.vault))
        });
        let result = sources.iter().map(|(source, _)| source.clone()).collect();
        self.sources = sources;
        self.open = None;
        self.sidebar = None;
        self.sizes = None;
        Ok(result)
    }

    fn open_source<'a>(
        sources: &[(Source, PathBuf)],
        slot: &'a mut Option<OpenVault>,
        source: &Source,
        held: Option<VaultId>,
    ) -> Result<&'a mut OpenVault, CatalogError> {
        if held == Some(source.vault) {
            *slot = None;
            return Err(CatalogError::Busy);
        }
        if slot.as_ref().is_none_or(|open| &open.source != source) {
            let (_, path) = sources
                .iter()
                .find(|(known, _)| known == source)
                .ok_or(CatalogError::NotFound)?;
            let reader = CatalogReader::open(path)?;
            let vault = reader.vault(source.vault)?;
            if vault.account_id.to_string() != source.account {
                return Err(CatalogError::Corrupt);
            }
            *slot = Some(OpenVault {
                source: source.clone(),
                reader,
                root: vault.root_id,
                cursors: Cursors::default(),
                page_ends: VecDeque::new(),
            });
        }
        slot.as_mut().ok_or(CatalogError::NotFound)
    }

    pub fn folders(&mut self, request: FolderRequest) -> Result<FolderPage, CatalogError> {
        let open = Self::open_source(&self.sources, &mut self.sidebar, &request.source, self.held)?;
        let cursor = open.cursors.read(request.cursor)?;
        let path = active_path(open, request.parent)?;
        let page = open.reader.children(
            ChildrenQuery {
                kind: KindFilter::Directories,
                ..ChildrenQuery::new(open.source.vault, request.parent)
            },
            cursor,
        )?;
        if path.snapshot != page.snapshot {
            return Err(CatalogError::StaleCursor);
        }
        let mut items = page.items;
        let first = put_first(open, request.parent, &request.first, &mut items)?;
        let mut entries: Vec<Entry> = first
            .into_iter()
            .filter(|_| request.cursor.is_none())
            .chain(items.into_iter().map(|item| item.node))
            .map(Entry::node)
            .collect();
        mark_empty(open, [&mut entries])?;
        Ok(FolderPage {
            entries,
            next: open.cursors.remember(page.next, 128),
        })
    }

    /// The sizes of folders already listed.
    pub fn folder_sizes(&mut self, request: SizesRequest) -> Result<FolderSizes, CatalogError> {
        if request.folders.len() > SIZES_AT_ONCE {
            return Err(CatalogError::InvalidOptions);
        }
        let open = Self::open_source(&self.sources, &mut self.sizes, &request.source, self.held)?;
        let found = open
            .reader
            .folder_sizes(open.source.vault, &request.folders, SIZES_TIME)?;
        Ok(FolderSizes {
            sizes: found
                .sizes
                .into_iter()
                .map(|size| FolderSize {
                    id: size.node_id,
                    bytes: size.bytes.to_string(),
                    files: size.files,
                })
                .collect(),
            read: found.read,
        })
    }

    pub fn view(&mut self, request: ViewRequest) -> Result<View, CatalogError> {
        let open = Self::open_source(&self.sources, &mut self.open, &request.source, self.held)?;
        let folder = if request.trash {
            open.root
        } else {
            request.folder.unwrap_or(open.root)
        };
        let cursor = open.cursors.read(request.cursor)?;
        let path = active_path(open, folder)?;
        let prefix = request
            .prefix
            .as_deref()
            .filter(|prefix| !prefix.is_empty());
        // Searches list the names that start with the text, then the names
        // that contain it further on.
        let sort = match request.sort.as_deref() {
            None | Some("name") => SortKey::Name,
            Some("type") => SortKey::Type,
            Some("size") => SortKey::Size,
            Some("uploaded") => SortKey::Uploaded,
            Some(_) => return Err(CatalogError::InvalidOptions),
        };
        let mut page = match prefix {
            // An empty prefix matches every name: the whole trash, paged.
            _ if request.trash => open.reader.search(
                SearchQuery {
                    visibility: Visibility::Trashed,
                    inside: true,
                    ..SearchQuery::new(open.source.vault, prefix.unwrap_or(""))?
                },
                cursor,
            )?,
            Some(prefix) => open.reader.search(
                SearchQuery {
                    inside: true,
                    ..SearchQuery::new(open.source.vault, prefix)?
                },
                cursor,
            )?,
            None => open.reader.children(
                ChildrenQuery {
                    sort,
                    descending: request.descending,
                    ..ChildrenQuery::new(open.source.vault, folder)
                },
                cursor,
            )?,
        };
        if path.snapshot != page.snapshot {
            return Err(CatalogError::StaleCursor);
        }
        // New files still uploading, each on the page and before the row
        // where the confirmed file will be: it never moves when confirmed.
        let listing = !request.trash && prefix.is_none();
        let first = if listing {
            put_first(open, folder, &request.first, &mut page.items)?
        } else {
            Vec::new()
        };
        let uploading = if listing {
            let after = match request.cursor {
                None => None,
                Some(token) => open
                    .page_ends
                    .iter()
                    .find(|(id, _)| *id == token)
                    .and_then(|(_, end)| end.clone()),
            };
            let files: Vec<(NodeId, FileOrder)> = page
                .items
                .iter()
                .filter_map(|item| {
                    FileOrder::of_entry(sort, item).map(|order| (item.node.id, order))
                })
                .collect();
            let page_end = files.last().map(|(_, order)| order.clone());
            let uploads =
                open.reader
                    .pending_uploads(open.source.vault, folder, UPLOADING_SHOWN)?;
            let placed = place_uploads(
                uploads,
                sort,
                request.descending,
                after.as_ref(),
                &files,
                page.next.is_some(),
            );
            Some((placed, page_end.or(after)))
        } else {
            None
        };
        let next = open.cursors.remember(page.next, 16);
        if let (Some(token), Some((_, end))) = (next, uploading.as_ref()) {
            if open.page_ends.len() == 16 {
                open.page_ends.pop_front();
            }
            open.page_ends.push_back((token, end.clone()));
        }
        // The first page of a folder longer than one page says how many
        // entries the folder holds, so the status bar never counts only
        // the rows loaded so far.
        let total =
            if !request.trash && prefix.is_none() && request.cursor.is_none() && next.is_some() {
                Some(open.reader.child_count(open.source.vault, folder)?)
            } else {
                None
            };
        let folded = prefix.map(search_key::fold);
        let first = first
            .into_iter()
            .filter(|_| request.cursor.is_none())
            .map(Entry::node);
        let mut entries: Vec<Entry> = first
            .chain(page.items.into_iter().map(|item| {
                let mut entry = Entry::item(item);
                if let Some(text) = &folded {
                    entry.highlight = highlight(&entry.name, text);
                }
                entry
            }))
            .collect();
        let mut path: Vec<Entry> = path.nodes.into_iter().map(Entry::node).collect();
        mark_empty(open, [&mut path, &mut entries])?;
        let uploading = uploading.map(|(placed, _)| placed).unwrap_or_default();
        Ok(View {
            path,
            entries,
            next,
            total,
            inside_from: page.inside_from,
            uploading,
        })
    }
}

/// Takes the folders called `names` out of a page of the top of the archive:
/// they come before its first page, whichever page they would be in.
fn put_first(
    open: &OpenVault,
    folder: NodeId,
    names: &[String],
    items: &mut Vec<NodeEntry>,
) -> Result<Vec<Node>, CatalogError> {
    if folder != open.root || names.is_empty() {
        return Ok(Vec::new());
    }
    if names.len() > FIRST_FOLDERS {
        return Err(CatalogError::InvalidOptions);
    }
    let names = names
        .iter()
        .map(|name| LogicalName::new(name.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let first = open
        .reader
        .folders_named(open.source.vault, folder, &names)?;
    items.retain(|item| first.iter().all(|node| node.id != item.node.id));
    Ok(first)
}

/// Says which of the folders listed have nothing inside.
fn mark_empty<const N: usize>(
    open: &OpenVault,
    lists: [&mut Vec<Entry>; N],
) -> Result<(), CatalogError> {
    for list in lists {
        let folders = list.iter().filter(|entry| entry.kind == "folder");
        let empty = open
            .reader
            .empty_folders(open.source.vault, folders.map(|entry| entry.id))?;
        for entry in list.iter_mut().filter(|entry| entry.kind == "folder") {
            entry.empty = Some(empty.contains(&entry.id));
        }
    }
    Ok(())
}

fn active_path(
    open: &mut OpenVault,
    folder: NodeId,
) -> Result<gramvault_catalog::queries::ancestors::Breadcrumb, CatalogError> {
    let path = open.reader.breadcrumb(open.source.vault, folder)?;
    if path
        .nodes
        .iter()
        .any(|node| node.trashed || node.kind != NodeKind::Directory)
    {
        return Err(CatalogError::NotFound);
    }
    Ok(path)
}

#[cfg(test)]
mod tests;
