//! Dropped files and folders, read and queued a little at a time so that the
//! commands go on meanwhile. One that takes longer is noted in
//! `config/imports.json` and goes on when the archive is open again: every
//! identifier derives from the import, so nothing is queued twice.
use super::{LiveVault, MAX_DROPPED, MAX_FILE_BYTES, VaultError, notes::Notes};
use crate::{
    folders::{ImportError, ImportService, Walk, derived},
    transfers::{StagingError, UploadError, is_link, reach::Found},
};
use gramvault_catalog::{
    CatalogError,
    outbox::{DataPlan, Intention},
};
use gramvault_domain::{
    BlobId, DomainError, JobId, LogicalName, NodeId, OperationId, VersionId,
    commands::{Action, Command},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long one step may hold the commands.
#[cfg(not(test))]
const STEP: Duration = Duration::from_millis(150);
#[cfg(test)]
const STEP: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NotedImport {
    id: JobId,
    parent: NodeId,
    paths: Vec<PathBuf>,
}

impl NotedImport {
    /// The job of the folder at `index`.
    fn job(&self, index: usize) -> Result<JobId, DomainError> {
        JobId::from_bytes(derived(self.id, b"job", &index.to_string()))
    }

    fn command(
        &self,
        vault: gramvault_domain::VaultId,
        index: usize,
        name: LogicalName,
    ) -> Result<Command, DomainError> {
        let id = |role: &[u8]| derived(self.id, role, &index.to_string());
        Ok(Command {
            operation_id: OperationId::from_bytes(id(b"op"))?,
            vault_id: vault,
            action: Action::CreateFile {
                node_id: NodeId::from_bytes(id(b"node"))?,
                parent_id: self.parent,
                name,
                version_id: VersionId::from_bytes(id(b"version"))?,
                blob_id: BlobId::from_bytes(id(b"blob"))?,
            },
        })
    }
}

/// An upload of files and folders the driver looks at until all is queued.
pub(crate) struct ImportJob {
    what: NotedImport,
    /// The next of the paths, and the folder being read at it.
    next: usize,
    walk: Option<Walk>,
    files: u64,
    folders: u64,
    skipped: Vec<Value>,
    /// Its note is on the disk.
    noted: bool,
}

impl ImportJob {
    fn of(what: NotedImport, noted: bool) -> Self {
        Self {
            what,
            next: 0,
            walk: None,
            files: 0,
            folders: 0,
            skipped: Vec::new(),
            noted,
        }
    }

    /// The folder looked at before the next step.
    pub(crate) fn folder(&self) -> &Path {
        match (&self.walk, self.what.paths.get(self.next)) {
            (Some(walk), _) => walk.source(),
            (None, Some(path)) => path.parent().unwrap_or(path),
            (None, None) => Path::new(""),
        }
    }

    /// It goes on when the archive is open again.
    pub(crate) fn noted(&self) -> bool {
        self.noted
    }

    fn skip(&mut self, reason: &str) {
        let name = self.what.paths[self.next].file_name();
        self.skipped.push(json!({
            "name": name.map(|name| name.to_string_lossy()),
            "reason": reason,
        }));
    }

    /// The folders among its paths, each a job of its own.
    pub(super) fn jobs(&self) -> Vec<JobId> {
        (0..self.what.paths.len())
            .filter_map(|index| self.what.job(index).ok())
            .collect()
    }

    /// What was queued so far.
    pub(crate) fn report(&self) -> Value {
        json!({
            "queued": true,
            "files": self.files,
            "folders": self.folders + u64::from(self.walk.is_some()),
            "skipped": self.skipped,
        })
    }
}

impl LiveVault {
    fn import_notes(&self) -> Notes<NotedImport> {
        Notes::new(self.paths.config.join("imports.json"))
    }

    pub(crate) fn begin_import(&self, paths: Vec<PathBuf>, parent: Option<NodeId>) -> ImportJob {
        let what = NotedImport {
            id: JobId::new_random(),
            parent: parent.unwrap_or(self.seed.root_id),
            paths,
        };
        ImportJob::of(what, false)
    }

    /// The imports to go on with, now that the archive is open.
    pub(crate) fn noted_imports(&self) -> Vec<ImportJob> {
        let noted = self.import_notes().all().unwrap_or_else(|error| {
            tracing::warn!(event = "imports_not_read", error = %error);
            Vec::new()
        });
        let mut reading = self.importing.borrow_mut();
        for what in &noted {
            // Not to be closed as done before the rest of them is read.
            reading.extend((0..what.paths.len()).filter_map(|index| what.job(index).ok()));
        }
        (noted.into_iter().map(|what| ImportJob::of(what, true))).collect()
    }

    /// The queue they were filling is gone, as after a realignment.
    pub(crate) fn forget_imports(&self) {
        self.importing.borrow_mut().clear();
        if let Err(error) = self.import_notes().change(Vec::clear) {
            tracing::warn!(event = "imports_not_forgotten", error = %error);
        }
    }

    /// Reads and queues for a short time. None while there is more; the
    /// background steps then upload and confirm. `InProgress` while the
    /// folder does not answer.
    pub(crate) async fn import_step(
        &self,
        job: &mut ImportJob,
    ) -> Result<Option<Value>, VaultError> {
        let until = Instant::now() + STEP;
        let importer = ImportService::new(self.handle(), self.uploads()?);
        while job.next < job.what.paths.len().min(MAX_DROPPED) {
            // Asked at every step, and after anything that could not be read.
            let there = self.reached(job.folder()).await? != Found::Away;
            let over = if there {
                self.import_next(&importer, job, until).await
            } else {
                job.skip("away");
                true
            };
            if over {
                if job.walk.take().is_some() {
                    job.folders += 1;
                }
                if let Ok(id) = job.what.job(job.next) {
                    self.importing.borrow_mut().remove(&id);
                }
                job.next += 1;
            }
            if Instant::now() >= until && job.next < job.what.paths.len() {
                self.note_import(job);
                return Ok(None);
            }
        }
        if job.what.paths.len() > MAX_DROPPED {
            (job.skipped).push(json!({ "name": null, "reason": "too_many_items" }));
        }
        if job.noted {
            let id = job.what.id;
            if let Err(error) = (self.import_notes()).change(|all| all.retain(|n| n.id != id)) {
                tracing::warn!(event = "import_not_forgotten", error = %error);
            }
        }
        Ok(Some(job.report()))
    }

    fn note_import(&self, job: &mut ImportJob) {
        if job.noted {
            return;
        }
        let what = job.what.clone();
        match self.import_notes().change(|all| all.push(what)) {
            Ok(()) => job.noted = true,
            Err(error) => tracing::warn!(event = "import_not_noted", error = %error),
        }
    }

    /// Whether the path at `next` is done with.
    async fn import_next(
        &self,
        importer: &ImportService,
        job: &mut ImportJob,
        until: Instant,
    ) -> bool {
        if job.walk.is_none() {
            let path = job.what.paths[job.next].clone();
            crate::transfers::reach::touch(&path);
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) if !is_link(&metadata) => metadata,
                Ok(_) => {
                    job.skip("link");
                    return true;
                }
                Err(_) => {
                    job.skip("unreadable");
                    return true;
                }
            };
            if !metadata.is_dir() {
                match self.import_file(job, &path, metadata.len()).await {
                    Ok(()) => job.files += 1,
                    Err(reason) => job.skip(&reason),
                }
                return true;
            }
            let begun = match job.what.job(job.next) {
                Ok(id) => {
                    self.importing.borrow_mut().insert(id);
                    importer.begin(id, &path, job.what.parent).await
                }
                Err(error) => Err(error.into()),
            };
            match begun {
                Ok(Some(walk)) => job.walk = Some(walk),
                // Read to the end before the app was closed.
                Ok(None) => {
                    job.folders += 1;
                    return true;
                }
                Err(ImportError::Catalog(CatalogError::Domain(DomainError::NameConflict {
                    ..
                }))) => {
                    job.skip("name_taken");
                    return true;
                }
                Err(error) => {
                    job.skip(&error.to_string());
                    return true;
                }
            }
        }
        let Some(walk) = &mut job.walk else {
            return true;
        };
        match importer.go_on(walk, Some(until)).await {
            Ok(over) => over,
            Err(error) => {
                job.walk = None;
                job.skip(&error.to_string());
                true
            }
        }
    }

    /// Queues one dropped file, or says why not.
    async fn import_file(&self, job: &ImportJob, path: &Path, bytes: u64) -> Result<(), String> {
        if bytes > MAX_FILE_BYTES {
            return Err("too_large".into());
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| LogicalName::new(name).ok())
            .ok_or("invalid_name")?;
        let command = (job.what)
            .command(self.vault(), job.next, name)
            .map_err(|error| error.to_string())?;
        // Queued before the app was closed.
        let catalog = self.handle();
        let queued = catalog.operation(self.vault(), command.operation_id);
        if job.noted && queued.await.is_ok() {
            return Ok(());
        }
        // A name already used in the folder is reported, never replaced.
        if let Err(error) = self.handle().validate(command.clone()).await {
            return Err(match error {
                CatalogError::Domain(DomainError::NameConflict { .. }) => "name_taken".into(),
                other => other.to_string(),
            });
        }
        let source = path.to_owned();
        let intention = Intention::new(command, DataPlan::Upload { source });
        let uploads = self.uploads().map_err(|error| error.to_string())?;
        match uploads.submit(intention).await {
            Ok(_) => Ok(()),
            // Another application holding it open, or a change meanwhile, is
            // reported at once.
            Err(UploadError::Staging(error)) => Err(match error {
                StagingError::Io => "in_use".into(),
                StagingError::SourceChanged | StagingError::InvalidSource => "changed".into(),
                StagingError::Budget => "no_space".into(),
                StagingError::Full => error.to_string(),
            }),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_noted_import_is_read_back_with_the_same_identifiers() {
        let dir = tempfile::tempdir().unwrap();
        let notes = Notes::<NotedImport>::new(dir.path().join("imports.json"));
        let what = NotedImport {
            id: JobId::new_random(),
            parent: NodeId::new_random(),
            paths: vec![dir.path().join("a"), dir.path().join("b")],
        };
        notes.change(|all| all.push(what.clone())).unwrap();
        let back = notes.all().unwrap().remove(0);
        assert_eq!(back, what);
        assert_eq!(back.job(1).unwrap(), what.job(1).unwrap());
        assert_ne!(back.job(0).unwrap(), what.job(1).unwrap());
    }
}
