use gramvault_catalog::{
    CatalogError, CatalogReader,
    queries::{
        NodeEntry, PageCursor, RemoteAvailability, SortKey, Visibility, children::ChildrenQuery,
        search::SearchQuery,
    },
};
use gramvault_domain::{Node, NodeId, NodeKind, OperationId, VaultId, VersionId};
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
}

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
pub struct View {
    pub path: Vec<Entry>,
    pub entries: Vec<Entry>,
    pub next: Option<OperationId>,
    /// Entries in the folder, on its first page when there are more pages.
    pub total: Option<u64>,
}

pub struct Browser {
    root: PathBuf,
    sources: Vec<(Source, PathBuf)>,
    open: Option<OpenVault>,
}

struct OpenVault {
    source: Source,
    reader: CatalogReader,
    root: NodeId,
    cursors: VecDeque<(OperationId, PageCursor)>,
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
        }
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
        Ok(result)
    }

    pub fn view(&mut self, request: ViewRequest) -> Result<View, CatalogError> {
        if self
            .open
            .as_ref()
            .is_none_or(|open| open.source != request.source)
        {
            let (_, path) = self
                .sources
                .iter()
                .find(|(source, _)| *source == request.source)
                .ok_or(CatalogError::NotFound)?;
            let reader = CatalogReader::open(path)?;
            let vault = reader.vault(request.source.vault)?;
            if vault.account_id.to_string() != request.source.account {
                return Err(CatalogError::Corrupt);
            }
            self.open = Some(OpenVault {
                source: request.source.clone(),
                reader,
                root: vault.root_id,
                cursors: VecDeque::new(),
            });
        }
        let open = self.open.as_mut().ok_or(CatalogError::NotFound)?;
        let folder = if request.trash {
            open.root
        } else {
            request.folder.unwrap_or(open.root)
        };
        let cursor = request
            .cursor
            .map(|token| {
                open.cursors
                    .iter()
                    .find(|(id, _)| *id == token)
                    .map(|(_, cursor)| cursor.clone())
                    .ok_or(CatalogError::StaleCursor)
            })
            .transpose()?;
        let path = open.reader.breadcrumb(open.source.vault, folder)?;
        if path
            .nodes
            .iter()
            .any(|node| node.trashed || node.kind != NodeKind::Directory)
        {
            return Err(CatalogError::NotFound);
        }
        let prefix = request
            .prefix
            .as_deref()
            .filter(|prefix| !prefix.is_empty());
        let page = match prefix {
            // An empty prefix matches every name: the whole trash, paged.
            _ if request.trash => open.reader.search(
                SearchQuery {
                    visibility: Visibility::Trashed,
                    ..SearchQuery::new(open.source.vault, prefix.unwrap_or(""))?
                },
                cursor,
            )?,
            Some(prefix) => open
                .reader
                .search(SearchQuery::new(open.source.vault, prefix)?, cursor)?,
            None => open.reader.children(
                ChildrenQuery {
                    sort: match request.sort.as_deref() {
                        None | Some("name") => SortKey::Name,
                        Some("type") => SortKey::Type,
                        Some("size") => SortKey::Size,
                        Some("uploaded") => SortKey::Uploaded,
                        Some(_) => return Err(CatalogError::InvalidOptions),
                    },
                    descending: request.descending,
                    ..ChildrenQuery::new(open.source.vault, folder)
                },
                cursor,
            )?,
        };
        if path.snapshot != page.snapshot {
            return Err(CatalogError::StaleCursor);
        }
        let next = page.next.map(|cursor| {
            const MAX_CURSORS: usize = 16;
            let id = OperationId::new_random();
            if open.cursors.len() == MAX_CURSORS {
                open.cursors.pop_front();
            }
            open.cursors.push_back((id, cursor));
            id
        });
        // The first page of a folder longer than one page says how many
        // entries the folder holds, so the status bar never counts only
        // the rows loaded so far.
        let total =
            if !request.trash && prefix.is_none() && request.cursor.is_none() && next.is_some() {
                Some(open.reader.child_count(open.source.vault, folder)?)
            } else {
                None
            };
        Ok(View {
            path: path.nodes.into_iter().map(Entry::node).collect(),
            entries: page.items.into_iter().map(Entry::item).collect(),
            next,
            total,
        })
    }
}

#[cfg(test)]
mod tests;
