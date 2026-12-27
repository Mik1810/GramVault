//! Independent folder export (#19): verified bytes in a normal directory
//! tree plus a versioned manifest that can be checked without GramVault,
//! SQLite, a Telegram session or a network.
use super::paths::{NameMapper, numbered_folder};
use crate::{
    cache::{CacheError, Conflict, ExportOutcome},
    transfers::{
        CancelToken, DownloadError, DownloadService, DownloadTransport,
        disk::{DiskWork, Look, Stop},
        is_link, open_regular, stream_until,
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
    /// Not written yet: TDLib is still fetching this file or an earlier one.
    /// Only an export run without waiting records it; a resume retries it.
    Pending,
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
    #[serde(default)]
    pub pending: u64,
}

impl ExportSummary {
    fn count(&mut self, entry: &ManifestEntry) {
        match entry.outcome {
            Outcome::Ok => self.ok += 1,
            Outcome::Cancelled => self.cancelled += 1,
            Outcome::Pending => self.pending += 1,
            _ => self.failed += 1,
        }
        if entry.original_name.is_some() {
            self.renamed += 1;
        }
    }

    fn complete(&self) -> bool {
        self.failed == 0 && self.cancelled == 0 && self.pending == 0
    }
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
    /// Every entry was written and still matches its fingerprint.
    pub complete: bool,
    /// The final check of the files on disk; None while files are pending or
    /// it goes on.
    pub verify: Option<VerifyReport>,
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

/// `path` in the form the final rename accepts beyond 260 characters on
/// Windows (see [`crate::cache::extended`]).
fn long_target(path: &Path) -> io::Result<PathBuf> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok(crate::cache::extended(parent)?.join(name)),
        _ => Err(io::ErrorKind::InvalidInput.into()),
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
        DownloadError::InProgress => Outcome::Pending,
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
        // Both the temporary file and its final name use the long form, so
        // the rename works beyond 260 characters on Windows.
        let temp = tempfile::Builder::new()
            .prefix(".gramvault-manifest-")
            .tempfile_in(crate::cache::extended(dir)?)?;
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
        self.summary.count(entry);
        if !self.first {
            self.file.write_all(b",")?;
        }
        self.first = false;
        serde_json::to_writer(&mut self.file, entry).map_err(|_| ExportError::Io)?;
        Ok(())
    }

    /// The manifest never says complete here: only [`settle`] may, after
    /// checking the files.
    fn finish(mut self, target: &Path) -> Result<ExportSummary, ExportError> {
        write!(
            self.file,
            "],\"summary\":{},\"complete\":false}}",
            serde_json::to_string(&self.summary).map_err(|_| ExportError::Io)?,
        )?;
        let temp = self.file.into_inner().map_err(|_| ExportError::Io)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(long_target(target)?)
            .map_err(|_| ExportError::Io)?;
        Ok(self.summary)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExportOptions {
    /// Also write conserved (non-current) versions, next to each file.
    pub include_older: bool,
}

async fn write_blob(
    downloads: &DownloadService,
    transport: &impl DownloadTransport,
    blob: BlobId,
    parent: &Path,
    name: &str,
    cancel: Option<&CancelToken>,
    waiting: &mut bool,
) -> Outcome {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Outcome::Cancelled;
    }
    // One file at a time in TDLib: after one still downloading, the rest wait.
    if *waiting {
        return Outcome::Pending;
    }
    let Ok(name) = LogicalName::new(name) else {
        return Outcome::WriteFailed;
    };
    match downloads
        .export_blob(blob, parent, &name, Conflict::Skip, transport)
        .await
    {
        Ok(ExportOutcome::Written(_)) => Outcome::Ok,
        Ok(ExportOutcome::Skipped(_)) => Outcome::WriteFailed,
        Err(error) => {
            let outcome = outcome(&error);
            *waiting = outcome == Outcome::Pending;
            outcome
        }
    }
}

/// Exports the active subtree of `node` (default: the whole vault) into a
/// new folder inside `destination`, current versions only.
pub async fn export_folder(
    downloads: &DownloadService,
    catalog: &CatalogHandle,
    vault: VaultId,
    node: Option<NodeId>,
    destination: &Path,
    transport: &impl DownloadTransport,
    cancel: Option<&CancelToken>,
) -> Result<ExportReport, ExportError> {
    export_folder_with(
        downloads,
        catalog,
        vault,
        node,
        destination,
        transport,
        cancel,
        ExportOptions::default(),
    )
    .await
}

/// Like [`export_folder`], with options such as conserved versions.
#[allow(clippy::too_many_arguments)]
pub async fn export_folder_with(
    downloads: &DownloadService,
    catalog: &CatalogHandle,
    vault: VaultId,
    node: Option<NodeId>,
    destination: &Path,
    transport: &impl DownloadTransport,
    cancel: Option<&CancelToken>,
    options: ExportOptions,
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
            numbered_folder(&base, n)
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
    let mut waiting = false;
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
        } else {
            let blob = entry.blob_id.ok_or(ExportError::Io)?;
            write_blob(
                downloads,
                transport,
                blob,
                &parent_abs,
                &effective,
                cancel,
                &mut waiting,
            )
            .await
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
            original_name: (effective != original).then_some(original.clone()),
            size: entry.size,
            sha256: entry.sha256,
            outcome: result,
        })?;
        if options.include_older && !entry.directory {
            // Conserved versions sit next to the file under distinct names
            // from the same mapper, so they can never overwrite anything.
            for (index, older) in entry.older.iter().enumerate() {
                let (name, mapped) = mapper.assign_version(&Some(parent), &original, index + 1);
                let path = if parent_rel.is_empty() {
                    name.clone()
                } else {
                    format!("{parent_rel}/{name}")
                };
                let result = if parent_ok {
                    write_blob(
                        downloads,
                        transport,
                        older.blob_id,
                        &parent_abs,
                        &name,
                        cancel,
                        &mut waiting,
                    )
                    .await
                } else {
                    Outcome::WriteFailed
                };
                writer.push(&ManifestEntry {
                    kind: "version".into(),
                    node_id: entry.node_id,
                    version_id: Some(older.version_id),
                    blob_id: Some(older.blob_id),
                    path,
                    original_name: mapped.then(|| original.clone()),
                    size: Some(older.size),
                    sha256: Some(older.sha256),
                    outcome: result,
                })?;
            }
        }
    }
    let manifest = export_root.join(MANIFEST);
    let summary = writer.finish(&manifest)?;
    let (mut complete, mut verify) = (false, None);
    if summary.pending == 0 {
        let mut written = read_manifest(&export_root)?;
        verify = settle(downloads.checks(), &export_root, &mut written).await?;
        complete = written.complete;
        if complete {
            save_manifest(&export_root, &written)?;
        }
    }
    Ok(ExportReport {
        root: export_root,
        manifest,
        summary,
        complete,
        verify,
    })
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    /// Entries that match, folders included.
    pub verified: u64,
    /// The files among them.
    pub files: u64,
    /// Paths recorded as written whose bytes or type no longer match.
    pub mismatched: Vec<String>,
    /// Entries recorded as not written (to resume or investigate).
    pub incomplete: Vec<String>,
    /// The folders among the last two: not files, so counted apart.
    pub folders: Vec<String>,
}

fn read_manifest(root: &Path) -> Result<Manifest, ExportError> {
    let manifest: Manifest = serde_json::from_reader(BufReader::new(
        fs::File::open(root.join(MANIFEST)).map_err(|_| ExportError::Manifest)?,
    ))
    .map_err(|_| ExportError::Manifest)?;
    if manifest.format != MANIFEST_FORMAT || manifest.version != MANIFEST_VERSION {
        return Err(ExportError::Manifest);
    }
    Ok(manifest)
}

/// Joins a manifest path below `root`, refusing anything but plain names.
fn entry_path(root: &Path, relative: &str) -> Result<PathBuf, ExportError> {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':']) {
            return Err(ExportError::Manifest);
        }
        path.push(part);
    }
    Ok(path)
}

/// True when the entry is present on disk with its recorded type and bytes.
fn entry_ok(entry: &ManifestEntry, path: &Path, stop: &Stop) -> bool {
    if entry.kind == "dir" {
        return plain_dir(path);
    }
    match (entry.size, entry.sha256) {
        (Some(size), Some(hash)) => {
            open_regular(path)
                .ok()
                .and_then(|(mut file, meta)| {
                    (meta.len() == size)
                        .then(|| stream_until(&mut file, &mut io::sink(), size, stop).ok())
                })
                .flatten()
                == Some(hash)
        }
        _ => false,
    }
}

/// The final checks going on, by export folder.
///
/// With the entries it was about: a manifest changed meanwhile is another one.
pub(crate) type ExportChecks = DiskWork<(Vec<ManifestEntry>, Result<VerifyReport, ExportError>)>;

/// Checks every entry recorded as written against the disk.
fn check(root: &Path, entries: &[ManifestEntry], stop: &Stop) -> Result<VerifyReport, ExportError> {
    let mut report = VerifyReport::default();
    for entry in entries {
        if stop.is_set() {
            return Err(ExportError::Io);
        }
        let folder = entry.kind == "dir";
        if entry.outcome != Outcome::Ok {
            report.incomplete.push(entry.path.clone());
        } else if entry_ok(entry, &entry_path(root, &entry.path)?, stop) {
            report.verified += 1;
            report.files += u64::from(!folder);
            continue;
        } else {
            report.mismatched.push(entry.path.clone());
        }
        if folder {
            report.folders.push(entry.path.clone());
        }
    }
    Ok(report)
}

/// Decides whether the export is complete: with nothing pending, every file
/// is read again, because one written by an earlier pass may have been
/// removed or changed since (#122). Such a file keeps its outcome, so a
/// resume reports it without downloading it again. None while files are
/// pending or that reading, as long as the export is large, goes on (#137).
async fn settle(
    checks: &ExportChecks,
    root: &Path,
    manifest: &mut Manifest,
) -> Result<Option<VerifyReport>, ExportError> {
    manifest.complete = false;
    if manifest.summary.pending > 0 {
        return Ok(None);
    }
    let verify = loop {
        if !checks.has(root) {
            let (folder, entries) = (root.to_owned(), manifest.entries.clone());
            checks.start(root, None, move |stop| {
                let verify = check(&folder, &entries, stop);
                (entries, verify)
            });
        }
        match checks.look(root).await {
            Look::Done((entries, verify)) if entries == manifest.entries => break verify?,
            Look::Done(_) => {}
            Look::Working => return Ok(None),
            Look::Nothing | Look::Lost => return Err(ExportError::Io),
        }
    };
    manifest.complete = manifest.summary.complete() && verify.mismatched.is_empty();
    Ok(Some(verify))
}

/// Replaces the manifest of `root` atomically.
fn save_manifest(root: &Path, manifest: &Manifest) -> Result<(), ExportError> {
    let mut temp = tempfile::Builder::new()
        .prefix(".gramvault-manifest-")
        .tempfile_in(crate::cache::extended(root)?)?;
    {
        let mut writer = BufWriter::new(temp.as_file_mut());
        serde_json::to_writer(&mut writer, manifest).map_err(|_| ExportError::Io)?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(long_target(&root.join(MANIFEST))?)
        .map_err(|_| ExportError::Io)?;
    Ok(())
}

/// Retries, in the same folder, every entry the manifest records as not
/// written. Finished entries are left untouched, even when their file is
/// gone or changed (the final check reports them), and an existing file is
/// never overwritten. The manifest is replaced atomically at the end; the
/// head is unchanged because blobs are immutable.
pub async fn resume_export(
    downloads: &DownloadService,
    root: &Path,
    transport: &impl DownloadTransport,
    cancel: Option<&CancelToken>,
) -> Result<ExportReport, ExportError> {
    if !root.is_absolute() || !plain_dir(root) {
        return Err(ExportError::InvalidDestination);
    }
    let mut manifest = read_manifest(root)?;
    let mut waiting = false;
    let mut changed = false;
    // Every file had its turn, and what is there is being read again.
    let pending = |entry: &ManifestEntry| entry.outcome == Outcome::Pending;
    let going_on = manifest.entries.iter().any(pending);
    let checking = downloads.checks().has(root) && !going_on;
    for entry in manifest.entries.iter_mut() {
        if checking || entry.outcome == Outcome::Ok {
            continue;
        }
        // The run is not over: what failed in it is not downloaded again each
        // time the next file is looked at.
        if going_on && !matches!(entry.outcome, Outcome::Pending | Outcome::Offline) {
            continue;
        }
        if waiting && entry.outcome == Outcome::Pending {
            continue;
        }
        let path = entry_path(root, &entry.path)?;
        let parent = path.parent().ok_or(ExportError::Manifest)?;
        let before = entry.outcome;
        let there = fs::symlink_metadata(&path).is_ok();
        if (there || !plain_dir(parent))
            && before == Outcome::Pending
            && let Some(blob) = entry.blob_id
        {
            // Its name was taken while it was being written.
            downloads.abandon(blob, parent);
        }
        entry.outcome = if entry_ok(entry, &path, &Stop::default()) {
            // Written by a run interrupted before its manifest was saved.
            Outcome::Ok
        } else if there || !plain_dir(parent) {
            Outcome::WriteFailed
        } else if entry.kind == "dir" {
            match fs::create_dir(&path) {
                Ok(()) => Outcome::Ok,
                Err(_) => Outcome::WriteFailed,
            }
        } else {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or(ExportError::Manifest)?;
            let blob = entry.blob_id.ok_or(ExportError::Manifest)?;
            write_blob(
                downloads,
                transport,
                blob,
                parent,
                name,
                cancel,
                &mut waiting,
            )
            .await
        };
        changed |= entry.outcome != before;
    }
    let mut summary = ExportSummary::default();
    for entry in &manifest.entries {
        summary.count(entry);
    }
    manifest.summary = summary;
    let before = manifest.complete;
    let verify = settle(downloads.checks(), root, &mut manifest).await?;
    // A pass that only found the same download still running rewrites nothing.
    if changed || manifest.complete != before {
        save_manifest(root, &manifest)?;
    }
    Ok(ExportReport {
        root: root.to_path_buf(),
        manifest: root.join(MANIFEST),
        summary,
        complete: manifest.complete,
        verify,
    })
}

/// Checks an export using only its manifest and the files on disk.
pub fn verify_export(root: &Path) -> Result<VerifyReport, ExportError> {
    check(root, &read_manifest(root)?.entries, &Stop::default())
}
