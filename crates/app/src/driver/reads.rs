//! Downloads, opens and exports that go on beside the other commands: each is
//! looked at again until TDLib has its files, and then has its one reply. The
//! end of the session drops them without. Without a connection they wait here,
//! never holding the driver.
use super::*;
use crate::vault::{ExportJob, ImportJob, REAUTHORIZE_LIMIT, VaultError};

/// A download, open or export waiting for TDLib to finish fetching files.
pub(super) struct Read<I> {
    /// None for an export that goes on by itself: no command waits for it.
    id: Option<I>,
    pub(super) label: &'static str,
    pub(super) job: Job,
    /// Since when it has been waiting for the connection, if it is.
    offline: Option<Instant>,
    /// The last look at it, and the connections lost until then.
    looked: Instant,
    losses: u64,
    /// Its folder does not answer: the other work need not wait for it.
    silent: bool,
}

impl<I> Read<I> {
    pub(super) fn new(live: &LiveSession, id: Option<I>, label: &'static str, job: Job) -> Self {
        Self {
            id,
            label,
            job,
            offline: None,
            looked: Instant::now(),
            losses: live.session().losses(),
            silent: false,
        }
    }

    fn answer(self, sink: &mut dyn DriverSink<I>, outcome: Result<Value, UserError>) {
        let queued = matches!(self.job, Job::Import(_)) && outcome.is_ok();
        self.tell(sink, outcome);
        if queued {
            sink.catalog_changed();
        }
    }

    fn tell(self, sink: &mut dyn DriverSink<I>, outcome: Result<Value, UserError>) {
        match self.id {
            Some(id) => sink.finished(id, self.label, outcome),
            None => sink.background(self.label, outcome),
        }
    }

    fn export(&self) -> Option<&ExportJob> {
        match &self.job {
            Job::Export(job) => Some(job),
            Job::Download { .. } | Job::Import(_) => None,
        }
    }

    fn export_mut(&mut self) -> Option<&mut ExportJob> {
        match &mut self.job {
            Job::Export(job) => Some(job),
            Job::Download { .. } | Job::Import(_) => None,
        }
    }

    /// It has more to read at once.
    fn importing(&self) -> bool {
        !self.silent && matches!(self.job, Job::Import(_))
    }

    /// It goes on when the archive is open again.
    fn goes_on(&self) -> bool {
        match &self.job {
            Job::Download { .. } => false,
            Job::Export(job) => job.noted(),
            Job::Import(job) => job.noted(),
        }
    }

    fn folder(&self) -> &Path {
        match &self.job {
            Job::Download { destination, .. } => destination,
            Job::Export(job) => job.folder(),
            Job::Import(job) => job.folder(),
        }
    }

    fn busy(&self) -> bool {
        !self.silent && self.export().is_none_or(|job| !job.idle())
    }
}

/// Far longer than between two looks: the PC slept, or the driver was busy.
/// It says nothing of the downloads, nor of how long the connection is gone.
const GAP: Duration = Duration::from_secs(10);

/// How long a download or an open waits for the connection. An export, which
/// may have hours of work behind it, waits as long as the app is open.
fn patience() -> Duration {
    #[cfg(test)]
    if let Some(patience) = PATIENCE.get() {
        return patience;
    }
    REAUTHORIZE_LIMIT
}

#[cfg(test)]
thread_local! {
    static PATIENCE: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// For the driver running on this thread, until dropped.
#[cfg(test)]
pub(super) struct Patience;

#[cfg(test)]
impl Patience {
    pub(super) fn of(patience: Duration) -> Self {
        PATIENCE.set(Some(patience));
        Self
    }
}

#[cfg(test)]
impl Drop for Patience {
    fn drop(&mut self) {
        PATIENCE.set(None);
    }
}

/// The label of an export, also of one that goes on by itself.
const EXPORT: &str = "export_vault";
/// The same for files and folders being queued.
const IMPORT: &str = "import_paths";

pub(super) enum Job {
    /// Download, or Open when `open`: both save into `destination`.
    Download {
        node: NodeId,
        destination: PathBuf,
        open: bool,
        copy_check: CopyCheck,
    },
    Export(Box<ExportJob>),
    /// Dropped files and folders being read and queued.
    Import(Box<ImportJob>),
}

/// Tries the read once. `Some` while TDLib is still fetching, or there is no
/// connection; otherwise the outcome has been reported and the read is over.
async fn advance_read<I>(
    live: &mut LiveSession,
    vault: Option<&LiveVault>,
    mut read: Read<I>,
    sink: &mut dyn DriverSink<I>,
) -> Option<Read<I>> {
    let slept = read.looked.elapsed() > GAP;
    let losses = live.session().losses();
    if slept || read.offline.is_some() || losses != read.losses {
        live.forget_stalls();
    }
    if slept {
        read.offline = None;
    }
    // No request of a read holds the driver once the connection is gone.
    live.leave_when_offline(true);
    let kept = look(live, vault, read, sink).await;
    live.leave_when_offline(false);
    kept.map(|read| Read {
        looked: Instant::now(),
        losses,
        silent: vault.is_some_and(|open| open.silent(read.folder())),
        ..read
    })
}

async fn look<I>(
    live: &mut LiveSession,
    vault: Option<&LiveVault>,
    mut read: Read<I>,
    sink: &mut dyn DriverSink<I>,
) -> Option<Read<I>> {
    let losses = live.session().losses();
    let outcome = match vault {
        None => Err(UserError::from(CommandError::NoVault)),
        Some(open) => {
            let result = match &mut read.job {
                Job::Download {
                    node,
                    destination,
                    open: opening,
                    copy_check,
                } => {
                    open.deliver_file(live, *node, destination, *opening, copy_check)
                        .await
                }
                Job::Import(job) => match if job.cancelling() {
                    open.cancel_import_step(live, job).await
                } else {
                    open.import_step(job).await
                } {
                    Ok(None) => return Some(read),
                    Ok(Some(report)) => Ok(report),
                    Err(error) => Err(error),
                },
                Job::Export(job) => match open.export_step(live, job).await {
                    Ok(None) => {
                        read.offline = None;
                        return Some(read);
                    }
                    Ok(Some(report)) => Ok(report),
                    // Noted still: tried again when the archive opens next.
                    Err(error) if !matches!(error, VaultError::NoConnection) => {
                        job.save().await;
                        Err(error)
                    }
                    Err(error) => Err(error),
                },
            };
            match result {
                Err(VaultError::Download(crate::transfers::DownloadError::InProgress)) => {
                    // Only a look without a loss in it is one with a connection.
                    if live.session().losses() == losses {
                        read.offline = None;
                    } else {
                        read.offline.get_or_insert_with(Instant::now);
                    }
                    return Some(read);
                }
                Err(VaultError::NoConnection) => {
                    let since = *read.offline.get_or_insert_with(Instant::now);
                    if matches!(read.job, Job::Export(_)) || since.elapsed() < patience() {
                        return Some(read);
                    }
                    // Nobody waits for it any more, once the connection is back.
                    if let Job::Download {
                        node, destination, ..
                    } = &read.job
                    {
                        live.leave_when_offline(false);
                        open.give_up_download(live, *node, destination).await;
                    }
                    Err(UserError::from(CommandError::Offline))
                }
                Err(error) => {
                    if let Job::Download {
                        destination,
                        copy_check,
                        ..
                    } = &read.job
                        && let Some(blob) = copy_check.blob()
                        // The parts already here serve whoever asks again.
                        && !matches!(
                            error,
                            VaultError::Download(crate::transfers::DownloadError::Offline)
                        )
                    {
                        open.abandon_file(live, blob, destination).await;
                    }
                    Err(UserError::from(error))
                }
                Ok(report) => Ok(report),
            }
        }
    };
    if let (Err(error), None, Job::Import(_)) = (&outcome, &read.id, &read.job) {
        tracing::warn!(event = "import_not_resumed", error = %error);
        return None;
    }
    let outcome = match (outcome, vault) {
        // The window tells what ended by itself from the archive it names.
        (Err(error), Some(open)) if read.id.is_none() => {
            Ok(json!({ "vault_id": open.vault(), "complete": false, "error": error }))
        }
        (outcome, _) => outcome,
    };
    read.answer(sink, outcome);
    None
}

/// The reads going on, all of the open archive.
pub(super) struct Reads<I>(Vec<Read<I>>);

impl<I> Default for Reads<I> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<I> Reads<I> {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether one of them is at work, and not only waiting for its folder.
    pub(super) fn busy(&self) -> bool {
        self.0.iter().any(Read::busy)
    }

    /// Whether one of them stopped only to let the commands in.
    pub(super) fn ready(&self) -> bool {
        let mut exports = self.0.iter().filter_map(Read::export);
        exports.any(ExportJob::ready) || self.importing()
    }

    /// Whether files are being read and queued: they are sent after it.
    pub(super) fn importing(&self) -> bool {
        self.0.iter().any(Read::importing)
    }

    /// The one shown as the task of the driver.
    pub(super) fn label(&self) -> Option<&'static str> {
        self.0
            .iter()
            .find(|read| read.export().is_none_or(ExportJob::shown))
            .map(|read| read.label)
    }

    /// The exports, for the page where they are started.
    pub(super) fn exports(&self) -> Vec<Value> {
        let exports = self.0.iter().filter_map(Read::export);
        exports.map(ExportJob::view).collect()
    }

    /// Exports left by an earlier opening of the archive go on.
    pub(super) fn resume(&mut self, live: &LiveSession, exports: Vec<ExportJob>) {
        let resumed = exports.into_iter();
        self.0
            .extend(resumed.map(|job| Read::new(live, None, EXPORT, Job::Export(Box::new(job)))));
    }

    /// The same for what was being queued.
    pub(super) fn resume_imports(&mut self, live: &LiveSession, imports: Vec<ImportJob>) {
        let resumed = imports.into_iter();
        self.0
            .extend(resumed.map(|job| Read::new(live, None, IMPORT, Job::Import(Box::new(job)))));
    }

    /// The channel has been checked: they may download.
    pub(super) fn release(&mut self) {
        let exports = self.0.iter_mut().filter_map(Read::export_mut);
        exports.for_each(ExportJob::release);
    }

    /// Other work waits, or not: the exports have the line in turn with it.
    pub(super) fn share(&mut self, others: bool) {
        let exports = self.0.iter_mut().filter_map(Read::export_mut);
        exports.for_each(|job| job.share(others));
    }

    /// False when there is no such export any more.
    pub(super) async fn cancel_export(
        &mut self,
        live: &mut LiveSession,
        vault: &LiveVault,
        export: Uuid,
        hydrating: bool,
        player: Option<&OpenStream>,
        sink: &mut dyn DriverSink<I>,
    ) -> Result<bool, VaultError> {
        let wanted = |read: &Read<I>| read.export().is_some_and(|job| job.id == export);
        let Some(at) = self.0.iter().position(wanted) else {
            return Ok(false);
        };
        let mut read = self.0.remove(at);
        // Another reader may be fetching the same file.
        let shared = hydrating || !self.is_empty();
        if let Some(job) = read.export_mut()
            && let Err(error) = vault.cancel_export(live, job, shared, player).await
        {
            self.0.insert(at, read);
            return Err(error);
        }
        if read.id.is_some() {
            read.answer(sink, Ok(json!({ "cancelled": true })));
        }
        Ok(true)
    }

    /// The uploads still being read.
    pub(super) fn imports(&self) -> Vec<crate::vault::ReadingImport> {
        let jobs = self.0.iter().filter_map(|read| match &read.job {
            Job::Import(job) => Some(job.view()),
            _ => None,
        });
        jobs.collect()
    }

    /// False when there is no such upload any more: all of it is queued.
    pub(super) async fn cancel_import(
        &mut self,
        vault: &LiveVault,
        import: gramvault_domain::JobId,
    ) -> Result<bool, VaultError> {
        for read in &mut self.0 {
            if let Job::Import(job) = &mut read.job
                && job.id() == import
            {
                vault.cancel_import(job).await?;
                // Its folder may not answer: it is not needed any more.
                read.silent = false;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The archive closes: what the exports wrote is recorded in their folders.
    pub(super) async fn save(&mut self) {
        for job in self.0.iter_mut().filter_map(Read::export_mut) {
            job.save().await;
        }
    }

    pub(super) async fn begin(
        &mut self,
        live: &mut LiveSession,
        vault: Option<&LiveVault>,
        read: Read<I>,
        sink: &mut dyn DriverSink<I>,
    ) {
        self.0.extend(advance_read(live, vault, read, sink).await);
    }

    pub(super) async fn advance(
        &mut self,
        live: &mut LiveSession,
        vault: Option<&LiveVault>,
        sink: &mut dyn DriverSink<I>,
    ) {
        for read in std::mem::take(&mut self.0) {
            self.begin(live, vault, read, sink).await;
        }
    }

    /// Reads belong to the open vault: a vault change ends them. An export
    /// goes on when its archive is open again.
    pub(super) async fn end(&mut self, sink: &mut dyn DriverSink<I>) {
        self.save().await;
        for read in self.0.drain(..) {
            if let Job::Import(job) = &read.job
                && read.goes_on()
            {
                let mut report = if job.cancelling() {
                    json!({ "cancelled": true })
                } else {
                    job.report()
                };
                report["interrupted"] = json!(true);
                if read.id.is_some() {
                    read.answer(sink, Ok(report));
                }
            } else if !read.goes_on() {
                read.answer(sink, Err(UserError::from(CommandError::VaultChanged)));
            } else if read.id.is_some() {
                read.answer(sink, Ok(json!({ "interrupted": true })));
            }
        }
    }
}
