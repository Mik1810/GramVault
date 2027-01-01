//! Cancels an upload while its folders are still being read (#139). Noted
//! first, so that it goes on, and not the upload, when the archive is open
//! again; then a little at a time, like the reading. Nothing else is sent
//! meanwhile. What the archive already has stays.
use super::*;
use gramvault_catalog::{
    jobs::JobState,
    outbox::{OperationSnapshot, OperationState},
};
use std::collections::{HashMap, HashSet};

/// An operation still to be confirmed that makes a file or a folder.
struct Made {
    operation: OperationId,
    node: NodeId,
    parent: NodeId,
    name: String,
    file: bool,
    needs: Vec<OperationId>,
    /// How many folders of the import it is in.
    depth: usize,
}

/// What is being done, in this order.
#[derive(Default)]
enum Stage {
    /// Goes through the queue: `page` is not looked at yet.
    #[default]
    Begin,
    Queue {
        page: Vec<OperationId>,
        after: Option<OperationId>,
    },
    /// Looks at what was queued and is not in the queue any more.
    Kept(Vec<OperationId>),
    Cancel,
    Over,
}

#[derive(Default)]
pub(super) struct Cancelling {
    stage: Stage,
    made: Vec<Made>,
    /// What other operations of the queue wait for.
    needed: HashSet<OperationId>,
    /// To cancel, from the last: a folder comes before what is in it.
    ours: Vec<Made>,
    /// What stays in the archive.
    files: u64,
    folders: u64,
    /// Times it began again after an error.
    errors: u8,
}

/// Giving up at the first error would let the files be sent after all.
const ERRORS: u8 = 20;

impl Cancelling {
    /// The files still to take out of the queue, once they are known.
    pub(super) fn left(&self) -> Option<u64> {
        matches!(self.stage, Stage::Kept(_) | Stage::Cancel | Stage::Over)
            .then(|| self.ours.iter().filter(|made| made.file).count() as u64)
    }

    fn keep(&mut self, file: bool) {
        if file {
            self.files += 1;
        } else {
            self.folders += 1;
        }
    }

    fn queued(&mut self, op: OperationSnapshot) {
        let (node, parent, name, file) = match op.intention.command.action {
            Action::CreateFile {
                node_id,
                parent_id,
                name,
                ..
            } => (node_id, parent_id, name, true),
            Action::CreateDirectory {
                node_id,
                parent_id,
                name,
            } => (node_id, parent_id, name, false),
            _ => return self.needed.extend(op.intention.dependencies),
        };
        self.made.push(Made {
            operation: op.intention.command.operation_id,
            node,
            parent,
            name: name.as_str().to_owned(),
            file,
            needs: op.intention.dependencies,
            depth: 0,
        });
    }

    /// Tells the operations of the import from the others. Theirs have the
    /// identifier that follows from the path in the folder; `known` has the
    /// folders whose path is known, and `single` the files dropped alone.
    fn tell(&mut self, known: Vec<(JobId, NodeId, String)>, single: &HashSet<OperationId>) {
        let mut inside: HashMap<NodeId, Vec<Made>> = HashMap::new();
        for made in std::mem::take(&mut self.made) {
            if single.contains(&made.operation) {
                self.ours.push(made);
            } else {
                inside.entry(made.parent).or_default().push(made);
            }
        }
        let mut next = known;
        while let Some((job, folder, path)) = next.pop() {
            for mut made in inside.remove(&folder).unwrap_or_default() {
                let relative = if path.is_empty() {
                    made.name.clone()
                } else {
                    format!("{path}/{}", made.name)
                };
                let wanted = derived(job, b"op", &relative);
                if OperationId::from_bytes(wanted).is_ok_and(|id| id == made.operation) {
                    made.depth = relative.split('/').count();
                    if !made.file {
                        next.push((job, made.node, relative));
                    }
                    self.ours.push(made);
                } else {
                    self.needed.extend(made.needs);
                }
            }
        }
        self.ours.sort_by_key(|made| made.depth);
        (self.needed).extend(inside.into_values().flatten().flat_map(|made| made.needs));
    }
}

impl ImportJob {
    pub(crate) fn cancelling(&self) -> bool {
        self.cancelling.is_some()
    }

    fn single(&self) -> HashSet<OperationId> {
        (0..self.what.paths.len())
            .filter_map(|index| self.what.operation(index).ok())
            .collect()
    }
}

impl LiveVault {
    /// Stops the reading. From here on the import is being cancelled, also
    /// after a restart.
    pub(crate) async fn cancel_import(&self, job: &mut ImportJob) -> Result<(), VaultError> {
        if job.cancelling() {
            return Ok(());
        }
        // The list of the folder tells later what came from it.
        if let Some(walk) = &mut job.walk {
            let importer = ImportService::new(self.handle(), self.uploads()?);
            importer.record(walk).await?;
        }
        let mut what = job.what.clone();
        what.cancelled = true;
        let noted = what.clone();
        self.import_notes()
            .change(|all| {
                all.retain(|other| other.id != noted.id);
                all.push(noted);
            })
            .map_err(|_| crate::transfers::StagingError::Io)?;
        job.what = what;
        job.noted = true;
        job.walk = None;
        job.cancelling = Some(Cancelling::default());
        Ok(())
    }

    /// Works for a short time. What stays in the archive once it is over.
    pub(crate) async fn cancel_import_step(
        &self,
        live: &mut LiveSession,
        job: &mut ImportJob,
    ) -> Result<Option<Value>, VaultError> {
        let until = Instant::now() + STEP;
        let mut state = job.cancelling.take().unwrap_or_default();
        let done = self.cancel_until(live, job, &mut state, until).await;
        let report = json!({
            "cancelled": true, "files": state.files, "folders": state.folders,
        });
        match done {
            Ok(true) => job.cancelling = Some(state),
            Ok(false) => {
                job.cancelling = Some(state);
                return Ok(None);
            }
            Err(error) => {
                tracing::warn!(event = "import_not_cancelled", error = %error);
                let errors = state.errors + 1;
                job.cancelling = Some(Cancelling {
                    errors,
                    ..Cancelling::default()
                });
                return if errors < ERRORS {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
        }
        self.forget_import(job);
        // With nothing left to send there may be no step to do it.
        self.clean_staging().await;
        Ok(Some(report))
    }

    async fn close_jobs(&self, job: &ImportJob) -> Result<(), VaultError> {
        for id in job.jobs() {
            if let Ok(current) = self.handle().job(self.vault(), id).await
                && current.state.is_active()
            {
                let reason = Some("user_cancelled".into());
                (self.handle())
                    .set_job_state(self.vault(), id, JobState::Cancelled, reason)
                    .await?;
            }
        }
        Ok(())
    }

    async fn cancel_until(
        &self,
        live: &mut LiveSession,
        job: &ImportJob,
        state: &mut Cancelling,
        until: Instant,
    ) -> Result<bool, VaultError> {
        let (catalog, vault) = (self.handle(), self.vault());
        loop {
            match &mut state.stage {
                Stage::Begin => {
                    // First, so that the list never shows its files one by one.
                    self.close_jobs(job).await?;
                    let page = catalog.pending_operations(vault, None, 1000).await?;
                    state.stage = Stage::Queue {
                        page: page.items.iter().map(|item| item.operation_id).collect(),
                        after: page.next,
                    };
                }
                Stage::Queue { page, after } => {
                    if let Some(id) = page.pop() {
                        let op = catalog.operation(vault, id).await?;
                        state.queued(op);
                    } else if let Some(last) = after.take() {
                        let next = catalog.pending_operations(vault, Some(last), 1000).await?;
                        *page = next.items.iter().map(|item| item.operation_id).collect();
                        *after = next.next;
                    } else {
                        let outside = self.read_so_far(job, state).await?;
                        state.stage = Stage::Kept(outside);
                    }
                }
                Stage::Kept(outside) => match outside.pop() {
                    // One never queued is not there.
                    Some(id) => {
                        if let Ok(op) = catalog.operation(vault, id).await
                            && op.state == OperationState::Complete
                        {
                            let file =
                                matches!(op.intention.command.action, Action::CreateFile { .. });
                            state.keep(file);
                        }
                    }
                    None => state.stage = Stage::Cancel,
                },
                Stage::Cancel => match state.ours.pop() {
                    // The folder of something that is not ours stays, and so
                    // do those it is in.
                    Some(made) if state.needed.contains(&made.operation) => {
                        state.needed.extend(made.needs);
                        state.folders += 1;
                    }
                    Some(made) => {
                        let ended = self.cancel_operation(live, made.operation).await?;
                        // Its event is on the way: it may be there.
                        if matches!(
                            ended["outcome"].as_str(),
                            Some("pending_reconciliation" | "already_complete")
                        ) {
                            state.keep(made.file);
                        }
                    }
                    None => state.stage = Stage::Over,
                },
                Stage::Over => return Ok(true),
            }
            if Instant::now() >= until {
                return Ok(false);
            }
        }
    }

    /// Tells what in the queue is of this import, and gives back what it
    /// queued that is not there any more.
    async fn read_so_far(
        &self,
        job: &ImportJob,
        state: &mut Cancelling,
    ) -> Result<Vec<OperationId>, VaultError> {
        let mut known = Vec::new();
        let mut recorded: Vec<OperationId> = job.single().into_iter().collect();
        for id in job.jobs() {
            let root = NodeId::from_bytes(derived(id, b"node", "")).map_err(ImportError::from)?;
            known.push((id, root, String::new()));
            recorded
                .push(OperationId::from_bytes(derived(id, b"op", "")).map_err(ImportError::from)?);
            // None for a file, and for a folder not begun.
            let Ok(items) = self.handle().job_items(self.vault(), id).await else {
                continue;
            };
            for item in items {
                if let Some(operation) = item.operation_id {
                    recorded.push(operation);
                    if item.node_id != root {
                        known.push((id, item.node_id, item.source.unwrap_or_default()));
                    }
                }
            }
        }
        let mut single = job.single();
        // The folders dropped are found by themselves: nothing leads to them.
        for id in job.jobs() {
            single.insert(
                OperationId::from_bytes(derived(id, b"op", "")).map_err(ImportError::from)?,
            );
        }
        state.tell(known, &single);
        let ours: HashSet<_> = state.ours.iter().map(|made| made.operation).collect();
        recorded.retain(|id| !ours.contains(id));
        recorded.sort_unstable();
        recorded.dedup();
        Ok(recorded)
    }
}
