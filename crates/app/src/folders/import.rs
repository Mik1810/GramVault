//! Folder import (#19). The walker reads one directory at a time, never the
//! whole tree, and records discovered items in bounded batches. Node,
//! version, blob and operation IDs derive from the job and the relative
//! path: rescanning after a crash re-submits identical intentions, which the
//! catalog accepts once. A changed folder imported again is a new job.
use crate::{
    operations::OperationService,
    transfers::{CancelRegistry, CancelService, StagingError, UploadError, UploadService, is_link},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    jobs::{DiscoveredItem, ItemState, JobKind, JobState, NewJob},
    outbox::{DataPlan, Intention, OperationState},
};
use gramvault_domain::{
    BlobId, JobId, LogicalName, NodeId, OperationId, VaultId, VersionId,
    commands::{Action, Command},
};
use gramvault_protocol::scalars::Timestamp;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Instant, SystemTime},
};

const BATCH: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Upload(#[from] UploadError),
    #[error("the source is not a readable folder")]
    InvalidSource,
    #[error("the folder name cannot be used in the vault")]
    InvalidName,
}

impl From<gramvault_domain::DomainError> for ImportError {
    fn from(error: gramvault_domain::DomainError) -> Self {
        Self::Catalog(error.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportStarted {
    pub job: JobId,
    pub root: NodeId,
    pub discovered: u64,
    pub skipped: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportSummary {
    pub completed: u64,
    pub pending: u64,
    pub skipped: u64,
    pub failed: u64,
    pub cancelled: u64,
}

pub(crate) fn derived(job: JobId, role: &[u8], relative: &str) -> [u8; 16] {
    let mut digest = Sha256::new();
    digest.update(b"gramvault-import-v1");
    digest.update(job.as_bytes());
    digest.update(role);
    digest.update((relative.len() as u64).to_le_bytes());
    digest.update(relative.as_bytes());
    let mut bytes: [u8; 16] = digest.finalize()[..16].try_into().unwrap_or([1; 16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

/// A folder being read, a few entries at a time.
pub(crate) struct Walk {
    source: PathBuf,
    started: ImportStarted,
    stack: Vec<Frame>,
    /// Discovered and not recorded yet.
    batch: Vec<DiscoveredItem>,
    /// Files queued, and what was queued since it was last asked.
    files: u64,
    queued: Vec<OperationId>,
}

impl Walk {
    pub(crate) fn source(&self) -> &Path {
        &self.source
    }

    pub(crate) fn files(&self) -> u64 {
        self.files
    }

    pub(crate) fn take_queued(&mut self) -> Vec<OperationId> {
        std::mem::take(&mut self.queued)
    }
}

struct Frame {
    path: PathBuf,
    relative: String,
    node: NodeId,
    operation: OperationId,
    entries: std::vec::IntoIter<fs::DirEntry>,
}

fn skip_reason(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "vanished",
        io::ErrorKind::PermissionDenied => "denied",
        _ => "unreadable",
    }
}

/// Lists one directory, sorted by name so every scan has the same order.
fn list(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    crate::transfers::reach::touch(path);
    let mut entries = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

#[derive(Clone)]
pub struct ImportService {
    catalog: CatalogHandle,
    vault: VaultId,
    upload: UploadService,
}

impl ImportService {
    pub fn new(catalog: CatalogHandle, upload: UploadService) -> Self {
        Self {
            catalog,
            vault: upload.vault(),
            upload,
        }
    }

    /// Imports `source` as a new folder below `parent`.
    pub async fn import_folder(
        &self,
        source: &Path,
        parent: NodeId,
    ) -> Result<ImportStarted, ImportError> {
        self.scan(JobId::new_random(), source, parent, false).await
    }

    /// Rescans an interrupted import of the same source into the same parent.
    pub async fn resume(
        &self,
        job: JobId,
        source: &Path,
        parent: NodeId,
    ) -> Result<ImportStarted, ImportError> {
        self.scan(job, source, parent, true).await
    }

    fn command(&self, operation: OperationId, action: Action) -> Command {
        Command {
            operation_id: operation,
            vault_id: self.vault,
            action,
        }
    }

    async fn scan(
        &self,
        job: JobId,
        source: &Path,
        parent: NodeId,
        resume: bool,
    ) -> Result<ImportStarted, ImportError> {
        let mut walk = self.open(job, source, parent, resume).await?;
        while !self.go_on(&mut walk, None).await? {}
        Ok(walk.started)
    }

    /// Starts the import `job`, or goes on with it. None when it is over.
    pub(crate) async fn begin(
        &self,
        job: JobId,
        source: &Path,
        parent: NodeId,
    ) -> Result<Option<Walk>, ImportError> {
        let resume = match self.catalog.job(self.vault, job).await {
            Ok(job) if !job.state.is_active() => return Ok(None),
            Ok(_) => true,
            Err(CatalogError::NotFound) => false,
            Err(error) => return Err(error.into()),
        };
        self.open(job, source, parent, resume).await.map(Some)
    }

    async fn open(
        &self,
        job: JobId,
        source: &Path,
        parent: NodeId,
        resume: bool,
    ) -> Result<Walk, ImportError> {
        let metadata = fs::symlink_metadata(source).map_err(|_| ImportError::InvalidSource)?;
        if !source.is_absolute() || !metadata.is_dir() || is_link(&metadata) {
            return Err(ImportError::InvalidSource);
        }
        let source_text = source.to_str().ok_or(ImportError::InvalidSource)?;
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| LogicalName::new(n).ok())
            .ok_or(ImportError::InvalidName)?;
        let root = NodeId::from_bytes(derived(job, b"node", ""))?;
        let root_operation = OperationId::from_bytes(derived(job, b"op", ""))?;
        let root_command = self.command(
            root_operation,
            Action::CreateDirectory {
                node_id: root,
                parent_id: parent,
                name,
            },
        );
        if !resume {
            // Name collisions are reported before anything is recorded.
            self.catalog.validate(root_command.clone()).await?;
            self.catalog
                .create_job(
                    self.vault,
                    NewJob {
                        job_id: job,
                        kind: JobKind::Import,
                        root,
                        source_job: None,
                        created_at: Timestamp::from_system_time(SystemTime::now())
                            .ok_or(CatalogError::InvalidOptions)?,
                        items: Vec::new(),
                    },
                )
                .await?;
        } else if !self.catalog.job(self.vault, job).await?.state.is_active() {
            return Err(CatalogError::InvalidTransition.into());
        }
        let operations = OperationService::new(self.catalog.clone());
        operations
            .submit(Intention::new(root_command, DataPlan::None))
            .await?;
        let batch = vec![DiscoveredItem {
            node_id: root,
            parent: None,
            source: source_text.to_owned(),
            operation_id: Some(root_operation),
            state: ItemState::Running,
            error: None,
        }];
        let started = ImportStarted {
            job,
            root,
            discovered: 1,
            skipped: 0,
        };
        let stack = vec![Frame {
            path: source.to_owned(),
            relative: String::new(),
            node: root,
            operation: root_operation,
            entries: list(source)
                .map_err(|_| ImportError::InvalidSource)?
                .into_iter(),
        }];
        Ok(Walk {
            source: source.to_owned(),
            started,
            stack,
            batch,
            files: 0,
            queued: vec![root_operation],
        })
    }

    /// Queues what it finds until `until`, one entry at least, or until
    /// something cannot be read: the folder may have gone. Whether all of it
    /// was read.
    pub(crate) async fn go_on(
        &self,
        walk: &mut Walk,
        until: Option<Instant>,
    ) -> Result<bool, ImportError> {
        let job = walk.started.job;
        let operations = OperationService::new(self.catalog.clone());
        let Walk {
            started,
            stack,
            batch,
            files,
            queued,
            ..
        } = walk;
        while let Some(frame) = stack.last_mut() {
            let Some(entry) = frame.entries.next() else {
                stack.pop();
                continue;
            };
            let file_name = entry.file_name();
            let display = file_name.to_string_lossy().into_owned();
            let relative = if frame.relative.is_empty() {
                display.clone()
            } else {
                format!("{}/{display}", frame.relative)
            };
            let path = frame.path.join(&file_name);
            let (parent_node, parent_operation) = (frame.node, frame.operation);
            let node = NodeId::from_bytes(derived(job, b"node", &relative))?;
            let operation = OperationId::from_bytes(derived(job, b"op", &relative))?;
            let mut item = DiscoveredItem {
                node_id: node,
                parent: Some(parent_node),
                source: relative.clone(),
                operation_id: None,
                state: ItemState::Skipped,
                error: None,
            };
            let name = file_name.to_str().and_then(|n| LogicalName::new(n).ok());
            crate::transfers::reach::touch(&path);
            match (fs::symlink_metadata(&path), name) {
                (Err(error), _) => item.error = Some(skip_reason(&error).into()),
                (Ok(meta), _) if is_link(&meta) => item.error = Some("link".into()),
                (Ok(_), None) => item.error = Some("invalid_name".into()),
                (Ok(meta), Some(name)) if meta.is_dir() => {
                    let mut intention = Intention::new(
                        self.command(
                            operation,
                            Action::CreateDirectory {
                                node_id: node,
                                parent_id: parent_node,
                                name,
                            },
                        ),
                        DataPlan::None,
                    );
                    intention.dependencies.push(parent_operation);
                    match list(&path) {
                        Err(error) => item.error = Some(skip_reason(&error).into()),
                        Ok(children) => {
                            operations.submit(intention).await?;
                            queued.push(operation);
                            item.operation_id = Some(operation);
                            item.state = ItemState::Running;
                            stack.push(Frame {
                                path,
                                relative,
                                node,
                                operation,
                                entries: children.into_iter(),
                            });
                        }
                    }
                }
                (Ok(meta), Some(name)) if meta.is_file() => {
                    let mut intention = Intention::new(
                        self.command(
                            operation,
                            Action::CreateFile {
                                node_id: node,
                                parent_id: parent_node,
                                name,
                                version_id: VersionId::from_bytes(derived(
                                    job, b"version", &relative,
                                ))?,
                                blob_id: BlobId::from_bytes(derived(job, b"blob", &relative))?,
                            },
                        ),
                        DataPlan::Upload { source: path },
                    );
                    intention.dependencies.push(parent_operation);
                    match self.upload.submit(intention).await {
                        Ok(_) => {
                            *files += 1;
                            queued.push(operation);
                            item.operation_id = Some(operation);
                            item.state = ItemState::Running;
                        }
                        Err(UploadError::Staging(
                            StagingError::InvalidSource | StagingError::SourceChanged,
                        )) => item.error = Some("vanished".into()),
                        Err(UploadError::Staging(StagingError::Budget | StagingError::Full)) => {
                            item.error = Some("too_large".into());
                        }
                        Err(UploadError::Staging(StagingError::Io)) => {
                            item.error = Some("unreadable".into());
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                (Ok(_), Some(_)) => item.error = Some("not_regular".into()),
            }
            let doubtful = matches!(item.error.as_deref(), Some("vanished" | "unreadable"));
            started.discovered += 1;
            if item.state == ItemState::Skipped {
                started.skipped += 1;
            }
            batch.push(item);
            if batch.len() >= BATCH {
                self.catalog
                    .append_job_items(self.vault, job, std::mem::take(batch))
                    .await?;
            }
            if until.is_some_and(|until| doubtful || Instant::now() >= until) {
                return Ok(false);
            }
        }
        if !batch.is_empty() {
            self.catalog
                .append_job_items(self.vault, job, std::mem::take(batch))
                .await?;
        }
        let state = self.catalog.job(self.vault, job).await?.state;
        if state == JobState::Queued {
            self.catalog
                .set_job_state(self.vault, job, JobState::Running, None)
                .await?;
        }
        Ok(true)
    }

    /// Records what was found so far, for a reading that stops here.
    pub(crate) async fn record(&self, walk: &mut Walk) -> Result<(), ImportError> {
        if !walk.batch.is_empty() {
            let batch = std::mem::take(&mut walk.batch);
            (self.catalog)
                .append_job_items(self.vault, walk.started.job, batch)
                .await?;
        }
        Ok(())
    }

    /// Persistent summary from recorded items and their operations. The job
    /// completes when nothing is pending; failures stay visible per item.
    pub async fn summary(&self, job: JobId) -> Result<ImportSummary, ImportError> {
        let mut summary = ImportSummary::default();
        for item in self.catalog.job_items(self.vault, job).await? {
            match (item.state, item.operation_id) {
                (ItemState::Skipped, _) => summary.skipped += 1,
                (ItemState::Cancelled, _) => summary.cancelled += 1,
                (ItemState::Failed, _) => summary.failed += 1,
                (_, Some(operation)) => {
                    match self.catalog.operation(self.vault, operation).await?.state {
                        OperationState::Complete => summary.completed += 1,
                        OperationState::Failed => summary.failed += 1,
                        OperationState::Cancelled => summary.cancelled += 1,
                        _ => summary.pending += 1,
                    }
                }
                (_, None) => summary.pending += 1,
            }
        }
        let current = self.catalog.job(self.vault, job).await?;
        if summary.pending == 0 && current.state.is_active() {
            self.catalog
                .set_job_state(self.vault, job, JobState::Complete, None)
                .await?;
        }
        Ok(summary)
    }

    /// Cancels every unconfirmed item; committed items stay in the vault.
    pub async fn cancel(&self, job: JobId) -> Result<ImportSummary, ImportError> {
        let cancel =
            CancelService::new(self.catalog.clone(), self.vault, CancelRegistry::default());
        for item in self.catalog.job_items(self.vault, job).await? {
            if let Some(operation) = item.operation_id {
                cancel.cancel(operation).await?;
            }
        }
        let current = self.catalog.job(self.vault, job).await?;
        if current.state.is_active() {
            self.catalog
                .set_job_state(
                    self.vault,
                    job,
                    JobState::Cancelled,
                    Some("user_cancelled".into()),
                )
                .await?;
        }
        let mut summary = self.summary(job).await?;
        summary.pending = 0;
        Ok(summary)
    }
}
