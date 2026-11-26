//! Independent folder export (#19): verified bytes in a normal directory
//! tree plus a versioned manifest that can be checked without GramVault,
//! SQLite, a Telegram session or a network.
use super::paths::NameMapper;
use crate::{
    cache::{CacheError, Conflict, ExportOutcome},
    transfers::{
        CancelToken, DownloadError, DownloadService, DownloadTransport, is_link, open_regular,
        stream,
    },
};
use gramvault_catalog::{CatalogError, CatalogHandle, export::SnapshotEntry};
use gramvault_domain::{BlobId, Hash256, LogicalName, NodeId, VaultId, VersionId};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

pub const MANIFEST: &str = "gramvault-export.json";
pub const MANIFEST_FORMAT: &str = "gramvault-export";
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// No accessible remote copy is known.
    Missing,
    /// Access to the channel was denied.
    Denied,
    /// Telegram was unreachable; retry later.
    Offline,
    /// Every copy failed size/SHA-256 verification.
    HashFailed,
    /// The destination could not be written (name, path length, permission).
    WriteFailed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestEntry {
    pub kind: String,
    pub node_id: NodeId,
    pub version_id: Option<VersionId>,
    pub blob_id: Option<BlobId>,
    /// Relative path with `/` separators, as written.
    pub path: String,
    /// Logical name when the written name differs from it.
    pub original_name: Option<String>,
    pub size: Option<u64>,
    pub sha256: Option<Hash256>,
    pub outcome: Outcome,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportSummary {
    pub ok: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub renamed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub vault_id: VaultId,
    pub root_node_id: NodeId,
    pub head_seq: u64,
    pub head_hash: Hash256,
    pub entries: Vec<ManifestEntry>,
    pub summary: ExportSummary,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub root: PathBuf,
    pub manifest: PathBuf,
    pub summary: ExportSummary,
    pub complete: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("the destination is not a usable directory")]
    InvalidDestination,
    #[error("export I/O failed")]
    Io,
    #[error("the export manifest is missing or invalid")]
    Manifest,
}

impl From<io::Error> for ExportError {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}

fn plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !is_link(&m))
}

/// Creates a new directory below a verified parent; never follows a link.
fn create_child(parent: &Path, name: &str) -> io::Result<PathBuf> {
    if !plain_dir(parent) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = parent.join(name);
    fs::create_dir(&path)?;
    Ok(path)
}

fn outcome(error: &DownloadError) -> Outcome {
    match error {
        DownloadError::NoCopy => Outcome::Missing,
        DownloadError::Denied => Outcome::Denied,
        DownloadError::Offline => Outcome::Offline,
        DownloadError::Corrupt | DownloadError::Cache(CacheError::Corrupt) => Outcome::HashFailed,
        _ => Outcome::WriteFailed,
    }
}

/// Streams manifest entries into a temporary file; the final manifest is
/// published atomically, last, so a manifest always describes finished work.
struct ManifestWriter {
    file: BufWriter<tempfile::NamedTempFile>,
    first: bool,
    summary: ExportSummary,
}

impl ManifestWriter {
    fn new(dir: &Path, header: &Manifest) -> Result<Self, ExportError> {
        let temp = tempfile::Builder::new()
            .prefix(".gramvault-manifest-")
            .tempfile_in(dir)?;
        let mut file = BufWriter::new(temp);
        let head = serde_json::to_string(header).map_err(|_| ExportError::Io)?;
        // Everything before the empty entries array, then entries are streamed.
        let cut = head.find("\"entries\":[]").ok_or(ExportError::Io)? + "\"entries\":[".len();
        file.write_all(&head.as_bytes()[..cut])?;
        Ok(Self {
            file,
            first: true,
            summary: ExportSummary::default(),
        })
    }

    fn push(&mut self, entry: &ManifestEntry) -> Result<(), ExportError> {
        match entry.outcome {
            Outcome::Ok => self.summary.ok += 1,
            Outcome::Cancelled => self.summary.cancelled += 1,
            _ => self.summary.failed += 1,
        }
        if entry.original_name.is_some() {
            self.summary.renamed += 1;
        }
        if !self.first {
            self.file.write_all(b",")?;
        }
        self.first = false;
        serde_json::to_writer(&mut self.file, entry).map_err(|_| ExportError::Io)?;
        Ok(())
    }

    fn finish(mut self, target: &Path) -> Result<(ExportSummary, bool), ExportError> {
        let complete = self.summary.failed == 0 && self.summary.cancelled == 0;
        write!(
            self.file,
            "],\"summary\":{},\"complete\":{}}}",
            serde_json::to_string(&self.summary).map_err(|_| ExportError::Io)?,
            complete
        )?;
        let temp = self.file.into_inner().map_err(|_| ExportError::Io)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(target)
            .map_err(|_| ExportError::Io)?;
        Ok((self.summary, complete))
    }
}

/// Exports the active subtree of `node` (default: the whole vault) into a
/// new folder inside `destination`.
pub async fn export_folder(
    downloads: &DownloadService,
    catalog: &CatalogHandle,
    vault: VaultId,
    node: Option<NodeId>,
    destination: &Path,
    transport: &impl DownloadTransport,
    cancel: Option<&CancelToken>,
) -> Result<ExportReport, ExportError> {
    if !destination.is_absolute() || !plain_dir(destination) {
        return Err(ExportError::InvalidDestination);
    }
    let work = tempfile::tempdir()?;
    let snapshot_path = work.path().join("snapshot.jsonl");
    // The read transaction ends here, before any download or write.
    let info = catalog
        .export_snapshot(vault, node, snapshot_path.clone())
        .await?;
    let mut lines = BufReader::new(fs::File::open(&snapshot_path)?).lines();
    let read = |line: Option<io::Result<String>>| -> Result<Option<SnapshotEntry>, ExportError> {
        line.map(|l| serde_json::from_str(&l?).map_err(|_| ExportError::Io))
            .transpose()
    };
    let root = read(lines.next())?.ok_or(ExportError::Io)?;
    if !root.directory {
        // A single file is exported with `DownloadService::export_node`.
        return Err(CatalogError::InvalidOptions.into());
    }
    let mut mapper: NameMapper<Option<NodeId>> = NameMapper::new();
    let root_name = root.name.clone().unwrap_or_else(|| "GramVault".into());
    let base = mapper.assign(&None, &root_name);
    // An existing folder of the same name is never reused or merged.
    let mut chosen = None;
    for n in 0..10_000 {
        let name = if n == 0 {
            base.clone()
        } else {
            format!("{base} ({n})")
        };
        match create_child(destination, &name) {
            Ok(path) => {
                chosen = Some(path);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(ExportError::InvalidDestination),
        }
    }
    let export_root = chosen.ok_or(ExportError::InvalidDestination)?;
    mapper.reserve(&Some(root.node_id), MANIFEST);
    let mut writer = ManifestWriter::new(
        &export_root,
        &Manifest {
            format: MANIFEST_FORMAT.into(),
            version: MANIFEST_VERSION,
            vault_id: vault,
            root_node_id: root.node_id,
            head_seq: info.head_seq,
            head_hash: info.head_hash,
            entries: Vec::new(),
            summary: ExportSummary::default(),
            complete: false,
        },
    )?;
    // Only directories need a path for their children.
    let mut dirs: HashMap<NodeId, (PathBuf, String, bool)> = HashMap::new();
    dirs.insert(root.node_id, (export_root.clone(), String::new(), true));
    while let Some(entry) = read(lines.next())? {
        let parent = entry.parent_id.ok_or(ExportError::Io)?;
        let original = entry.name.clone().ok_or(ExportError::Io)?;
        let effective = mapper.assign(&Some(parent), &original);
        let (parent_abs, parent_rel, parent_ok) =
            dirs.get(&parent).cloned().ok_or(ExportError::Io)?;
        let rel = if parent_rel.is_empty() {
            effective.clone()
        } else {
            format!("{parent_rel}/{effective}")
        };
        let result = if !parent_ok {
            Outcome::WriteFailed
        } else if entry.directory {
            match create_child(&parent_abs, &effective) {
                Ok(_) => Outcome::Ok,
                Err(_) => Outcome::WriteFailed,
            }
        } else if cancel.is_some_and(CancelToken::is_cancelled) {
            Outcome::Cancelled
        } else {
            let blob = entry.blob_id.ok_or(ExportError::Io)?;
            match downloads.fetch_blob(blob, transport).await {
                Err(error) => outcome(&error),
                Ok(lease) => match LogicalName::new(effective.clone()) {
                    Err(_) => Outcome::WriteFailed,
                    Ok(name) => match downloads
                        .cache()
                        .export(&lease, &parent_abs, &name, Conflict::Skip)
                        .await
                    {
                        Ok(ExportOutcome::Written(_)) => Outcome::Ok,
                        Err(CacheError::Corrupt) => Outcome::HashFailed,
                        _ => Outcome::WriteFailed,
                    },
                },
            }
        };
        if entry.directory {
            dirs.insert(
                entry.node_id,
                (
                    parent_abs.join(&effective),
                    rel.clone(),
                    result == Outcome::Ok,
                ),
            );
        }
        writer.push(&ManifestEntry {
            kind: if entry.directory { "dir" } else { "file" }.into(),
            node_id: entry.node_id,
            version_id: entry.version_id,
            blob_id: entry.blob_id,
            path: rel,
            original_name: (effective != original).then_some(original),
            size: entry.size,
            sha256: entry.sha256,
            outcome: result,
        })?;
    }
    let manifest = export_root.join(MANIFEST);
    let (summary, complete) = writer.finish(&manifest)?;
    Ok(ExportReport {
        root: export_root,
        manifest,
        summary,
        complete,
    })
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub verified: u64,
    /// Paths recorded as written whose bytes or type no longer match.
    pub mismatched: Vec<String>,
    /// Entries recorded as not written (to resume or investigate).
    pub incomplete: Vec<String>,
}

/// Checks an export using only its manifest and the files on disk.
pub fn verify_export(root: &Path) -> Result<VerifyReport, ExportError> {
    let manifest: Manifest = serde_json::from_reader(BufReader::new(
        fs::File::open(root.join(MANIFEST)).map_err(|_| ExportError::Manifest)?,
    ))
    .map_err(|_| ExportError::Manifest)?;
    if manifest.format != MANIFEST_FORMAT || manifest.version != MANIFEST_VERSION {
        return Err(ExportError::Manifest);
    }
    let mut report = VerifyReport::default();
    for entry in &manifest.entries {
        if entry.outcome != Outcome::Ok {
            report.incomplete.push(entry.path.clone());
            continue;
        }
        let mut path = root.to_path_buf();
        for part in entry.path.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':']) {
                return Err(ExportError::Manifest);
            }
            path.push(part);
        }
        let ok = if entry.kind == "dir" {
            plain_dir(&path)
        } else {
            match (entry.size, entry.sha256) {
                (Some(size), Some(hash)) => {
                    open_regular(&path)
                        .ok()
                        .and_then(|(mut file, meta)| {
                            (meta.len() == size)
                                .then(|| stream(&mut file, &mut io::sink(), size).ok())
                        })
                        .flatten()
                        == Some(hash)
                }
                _ => false,
            }
        };
        if ok {
            report.verified += 1;
        } else {
            report.mismatched.push(entry.path.clone());
        }
    }
    Ok(report)
}
