//! Independent folder export (#19): verified bytes in a normal directory
//! tree plus a versioned manifest that can be checked without GramVault,
//! SQLite, a Telegram session or a network.
use super::paths::{NameMapper, numbered_folder};
use crate::{
    cache::{CacheError, Conflict, ExportOutcome},
    transfers::{
        CancelToken, DownloadError, DownloadService, DownloadTransport, assembly_name,
        disk::{DiskWork, Look, Stop},
        is_link, open_regular, stream_until,
    },
};
use gramvault_catalog::{CatalogError, CatalogHandle, export::SnapshotEntry};
use gramvault_domain::{BlobId, Hash256, LogicalName, NodeId, VaultId, VersionId};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

pub const MANIFEST: &str = "gramvault-export.json";
pub const MANIFEST_FORMAT: &str = "gramvault-export";
pub const MANIFEST_VERSION: u32 = 1;
/// The names of a manifest being written, before it takes its own.
const UNPUBLISHED: &str = ".gramvault-manifest-";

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
    crate::transfers::reach::touch(path);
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
        // Or deleted for good since the export began.
        DownloadError::NoCopy | DownloadError::Catalog(CatalogError::NotFound) => Outcome::Missing,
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
            .prefix(UNPUBLISHED)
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
    let started = Instant::now();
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
            waiting |= spent(downloads, started);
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
            // Given up while its folder was away: read again from the start.
            Look::Nothing => {}
            Look::Lost => return Err(ExportError::Io),
        }
    };
    manifest.complete = manifest.summary.complete() && verify.mismatched.is_empty();
    Ok(Some(verify))
}

/// Replaces the manifest of `root` atomically.
fn save_manifest(root: &Path, manifest: &Manifest) -> Result<(), ExportError> {
    let mut temp = tempfile::Builder::new()
        .prefix(UNPUBLISHED)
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

/// How often the manifest of an export going on is written again: with many
/// files, once for each would take longer than the files themselves.
const SAVE_EVERY: Duration = Duration::from_secs(5);

/// Where the commands do not wait for an export, a pass begins no other file
/// after this: small ones come one right after the other, for hours.
#[cfg(not(test))]
const PASS: Duration = Duration::from_secs(1);
#[cfg(test)]
const PASS: Duration = Duration::from_millis(1);

fn spent(downloads: &DownloadService, since: Instant) -> bool {
    !downloads.checks().waits() && since.elapsed() >= PASS
}

/// An export going on in its folder, between one look and the next. What was
/// written since the manifest was last saved is found on the disk if the app
/// stops suddenly.
pub(crate) struct ExportRun {
    root: PathBuf,
    manifest: Manifest,
    changed: bool,
    saved: Instant,
    /// When the folder was made: another one can take its place, as with two
    /// drives that get the same letter. None where the disk does not tell.
    made: Option<SystemTime>,
    /// The file being fetched, and its folder.
    current: Option<(BlobId, PathBuf)>,
    /// The other work has its turn: no other file is begun.
    pub(crate) yielding: bool,
    /// The last pass ended only to let the commands in.
    pub(crate) ready: bool,
    /// A file Telegram did not give is asked for again later, instead of
    /// being reported as failed.
    pub(crate) patient: bool,
}

fn made(root: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(root).ok()?.created().ok()
}

/// How a pass over the files of an export ended.
pub(crate) enum Pass {
    /// Something is being downloaded, written or checked: look again.
    Running,
    /// The folder is not there, as on a drive taken away. Nothing that
    /// happened to it meanwhile is recorded.
    Away,
    /// Telegram did not give the last files: ask again in a while.
    Later,
    Done(ExportReport),
}

impl ExportRun {
    /// The export whose manifest is in `root`.
    pub(crate) fn open(root: &Path) -> Result<Self, ExportError> {
        if !root.is_absolute() || !plain_dir(root) {
            return Err(ExportError::InvalidDestination);
        }
        Ok(Self {
            root: root.to_owned(),
            manifest: read_manifest(root)?,
            changed: false,
            saved: Instant::now(),
            made: made(root),
            current: None,
            yielding: false,
            ready: false,
            patient: false,
        })
    }

    /// Whether its folder is there, and is still that one.
    pub(crate) fn here(&self) -> bool {
        plain_dir(&self.root) && made(&self.root) == self.made
    }

    /// The first pass, which made the folder, left a file being fetched.
    pub(crate) fn begun(&mut self) {
        let mut entries = self.manifest.entries.iter();
        let waiting = entries.find(|entry| entry.outcome == Outcome::Pending);
        self.current = waiting.and_then(|entry| {
            let path = entry_path(&self.root, &entry.path).ok()?;
            Some((entry.blob_id?, path.parent()?.to_owned()))
        });
    }

    pub(crate) fn current(&self) -> Option<&(BlobId, PathBuf)> {
        self.current.as_ref()
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Which archive it is of, and at which point of its history.
    pub(crate) fn origin(&self) -> (VaultId, u64, Hash256) {
        let of = &self.manifest;
        (of.vault_id, of.head_seq, of.head_hash)
    }

    /// The files written, and how many there are.
    pub(crate) fn progress(&self) -> (u64, u64) {
        let files = || self.manifest.entries.iter().filter(|e| e.kind != "dir");
        let done = files().filter(|e| e.outcome == Outcome::Ok).count();
        (done as u64, files().count() as u64)
    }

    /// Every file had its turn: what is on the disk is being read again.
    pub(crate) fn checking(&self) -> bool {
        self.manifest.summary.pending == 0
    }

    pub(crate) fn unsaved(&self) -> bool {
        self.changed
    }

    /// Writes the manifest, if something changed since the last time.
    pub(crate) fn save(&mut self) -> Result<(), ExportError> {
        self.saved = Instant::now();
        if self.changed {
            if !self.here() {
                return Err(ExportError::InvalidDestination);
            }
            save_manifest(&self.root, &self.manifest)?;
            self.changed = false;
        }
        Ok(())
    }

    /// The same, but not at every look. A failure is not the end: it is tried
    /// again, and the last one, when the export is over, tells.
    pub(crate) fn save_when_due(&mut self) {
        if self.changed
            && self.saved.elapsed() >= SAVE_EVERY
            && let Err(error) = self.save()
        {
            tracing::warn!(event = "export_manifest_not_saved", error = %error);
        }
    }

    pub(crate) fn unanswered(&self) -> bool {
        let mut entries = self.manifest.entries.iter();
        entries.any(|entry| entry.outcome == Outcome::Offline)
    }

    /// Whether Telegram did not give some file; it is then to be asked again.
    fn postpone(&mut self) -> bool {
        let mut any = false;
        for entry in &mut self.manifest.entries {
            if entry.outcome == Outcome::Offline {
                entry.outcome = Outcome::Pending;
                any = true;
            }
        }
        if any {
            self.changed = true;
            self.recount();
        }
        any
    }

    /// Nothing more is to be written or checked. Gives the files not
    /// finished, each with its folder: what there is of them is of no use.
    pub(crate) fn cancel(&mut self, checks: &ExportChecks) -> Vec<(BlobId, PathBuf)> {
        checks.give_up(&self.root);
        // An exported file can have the name of one of ours.
        let names: HashSet<String> = (self.manifest.entries.iter())
            .filter_map(|entry| entry.path.rsplit('/').next())
            .filter(|name| name.ends_with(".part"))
            .map(str::to_ascii_lowercase)
            .collect();
        let mut unfinished = Vec::new();
        for entry in &mut self.manifest.entries {
            if !matches!(entry.outcome, Outcome::Pending | Outcome::Offline) {
                continue;
            }
            if let (Some(blob), Ok(path)) = (entry.blob_id, entry_path(&self.root, &entry.path)) {
                checks.give_up(&path);
                if let Some(parent) = path.parent()
                    && !names.contains(&assembly_name(blob))
                {
                    unfinished.push((blob, parent.to_owned()));
                }
            }
            entry.outcome = Outcome::Cancelled;
            self.changed = true;
        }
        self.current = None;
        self.recount();
        unfinished
    }

    /// Deletes the manifests it was about to publish when it was stopped
    /// suddenly. An exported file can have a name like theirs.
    pub(crate) fn clear_leftovers(&self) {
        let ours = |name: &str| {
            name.strip_prefix(UNPUBLISHED).is_some_and(|random| {
                random.len() == 6 && random.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }) && !self.manifest.entries.iter().any(|entry| entry.path == name)
        };
        for entry in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            if entry.file_name().to_str().is_some_and(ours)
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    fn recount(&mut self) {
        let mut summary = ExportSummary::default();
        for entry in &self.manifest.entries {
            summary.count(entry);
        }
        self.manifest.summary = summary;
    }

    /// Retries every entry the manifest records as not written. Finished
    /// entries are left untouched, even when their file is gone or changed
    /// (the final check reports them), and an existing file is never
    /// overwritten. The head is unchanged because blobs are immutable.
    pub(crate) async fn pass(
        &mut self,
        downloads: &DownloadService,
        transport: &impl DownloadTransport,
        cancel: Option<&CancelToken>,
    ) -> Result<Pass, ExportError> {
        if !self.here() {
            // What was being checked there may change before it is back.
            downloads.checks().give_up(&self.root);
            return Ok(Pass::Away);
        }
        let (root, folder_made) = (&self.root, self.made);
        let gone = || !plain_dir(root) || made(root) != folder_made;
        let started = Instant::now();
        self.ready = false;
        let mut waiting = false;
        // Every file had its turn, and what is there is being read again.
        let pending = |entry: &ManifestEntry| entry.outcome == Outcome::Pending;
        let going_on = self.manifest.entries.iter().any(pending);
        let checking = downloads.checks().has(root) && !going_on;
        for entry in self.manifest.entries.iter_mut() {
            if checking || entry.outcome == Outcome::Ok {
                continue;
            }
            // The run is not over: what failed in it is not downloaded again
            // each time the next file is looked at.
            if going_on && !matches!(entry.outcome, Outcome::Pending | Outcome::Offline) {
                continue;
            }
            // Asked for again once the others are written.
            if going_on && self.patient && entry.outcome == Outcome::Offline {
                continue;
            }
            if waiting && entry.outcome == Outcome::Pending {
                continue;
            }
            if entry.outcome == Outcome::Pending && spent(downloads, started) {
                self.ready = true;
                waiting = true;
                continue;
            }
            let path = entry_path(root, &entry.path)?;
            let parent = path.parent().ok_or(ExportError::Manifest)?;
            let before = entry.outcome;
            let begun = (self.current)
                .take_if(|(of, _)| Some(*of) == entry.blob_id)
                .is_some();
            let there = fs::symlink_metadata(&path).is_ok();
            if (there || !plain_dir(parent))
                && before == Outcome::Pending
                && let Some(blob) = entry.blob_id
            {
                // Its name was taken while it was being written.
                downloads.abandon(blob, parent).await;
            }
            entry.outcome = if there {
                // Written by a run interrupted before its manifest was saved?
                match intact(downloads.checks(), root, entry, &path).await? {
                    Some(true) => Outcome::Ok,
                    Some(false) => Outcome::WriteFailed,
                    None => {
                        waiting = true;
                        Outcome::Pending
                    }
                }
            } else if !plain_dir(parent) {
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
                if self.yielding && !begun {
                    waiting = true;
                    continue;
                }
                let written = write_blob(
                    downloads,
                    transport,
                    blob,
                    parent,
                    name,
                    cancel,
                    &mut waiting,
                )
                .await;
                self.current = (written == Outcome::Pending).then(|| (blob, parent.to_owned()));
                written
            };
            if entry.outcome == Outcome::WriteFailed && gone() {
                entry.outcome = before;
                return Ok(Pass::Away);
            }
            self.changed |= entry.outcome != before;
        }
        self.recount();
        if self.patient && self.manifest.summary.pending == 0 && self.postpone() {
            return Ok(Pass::Later);
        }
        let before = self.manifest.complete;
        let verify = settle(downloads.checks(), &self.root, &mut self.manifest).await?;
        self.changed |= self.manifest.complete != before;
        if verify.is_none() {
            return Ok(Pass::Running);
        }
        if !self.here() {
            return Ok(Pass::Away);
        }
        Ok(Pass::Done(self.report(verify)))
    }

    fn report(&self, verify: Option<VerifyReport>) -> ExportReport {
        ExportReport {
            root: self.root.clone(),
            manifest: self.root.join(MANIFEST),
            summary: self.manifest.summary,
            complete: self.manifest.complete,
            verify,
        }
    }
}

/// Whether what is at `path` is the entry, with its type and bytes. A large
/// file is read beside the other commands: None until that is over.
async fn intact(
    checks: &ExportChecks,
    root: &Path,
    entry: &ManifestEntry,
    path: &Path,
) -> Result<Option<bool>, ExportError> {
    if entry.kind == "dir" {
        return Ok(Some(plain_dir(path)));
    }
    let same_size = |meta: fs::Metadata| meta.is_file() && Some(meta.len()) == entry.size;
    if !fs::symlink_metadata(path).is_ok_and(same_size) {
        return Ok(Some(false));
    }
    if !checks.has(path) {
        let mut entry = entry.clone();
        entry.outcome = Outcome::Ok;
        let root = root.to_owned();
        checks.start(path, None, move |stop| {
            let entries = vec![entry];
            let verify = check(&root, &entries, stop);
            (entries, verify)
        });
    }
    Ok(match checks.look(path).await {
        Look::Done((_, verify)) => Some(verify?.mismatched.is_empty()),
        Look::Working | Look::Nothing => None,
        Look::Lost => return Err(ExportError::Io),
    })
}

/// Retries, in the same folder, every entry the manifest records as not
/// written (see [`ExportRun::pass`]), and replaces the manifest atomically at
/// the end.
pub async fn resume_export(
    downloads: &DownloadService,
    root: &Path,
    transport: &impl DownloadTransport,
    cancel: Option<&CancelToken>,
) -> Result<ExportReport, ExportError> {
    let mut run = ExportRun::open(root)?;
    let report = match run.pass(downloads, transport, cancel).await? {
        Pass::Away => return Err(ExportError::InvalidDestination),
        Pass::Running | Pass::Later => run.report(None),
        Pass::Done(report) => report,
    };
    run.save()?;
    Ok(report)
}

/// Checks an export using only its manifest and the files on disk.
pub fn verify_export(root: &Path) -> Result<VerifyReport, ExportError> {
    check(root, &read_manifest(root)?.entries, &Stop::default())
}
