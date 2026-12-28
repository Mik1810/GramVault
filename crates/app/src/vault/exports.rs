//! The exports going on, noted in `config/exports.json` so that they go on
//! when the archive is open again.
use super::{LiveVault, VaultError};
use crate::{
    folders::{ExportChecks, ExportError, ExportReport, ExportRun, Pass, export_folder},
    live_session::{LiveError, LiveSession},
    stream::OpenStream,
    transfers::{
        discard_assemblies,
        disk::{Look, Stop},
        reach::{self, Found},
    },
};
use gramvault_domain::{BlobId, Hash256, VaultId};
use gramvault_protocol::scalars::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

/// Between two looks for a folder that is away.
#[cfg(not(test))]
const AWAY_EVERY: Duration = Duration::from_secs(10);
#[cfg(test)]
const AWAY_EVERY: Duration = Duration::from_millis(50);

/// Before a file Telegram did not give is asked for again.
#[cfg(not(test))]
const LATER: Duration = Duration::from_secs(30);
#[cfg(test)]
const LATER: Duration = Duration::from_millis(50);

/// The longest an export goes on while other work waits, and then the
/// longest it rests for it.
#[cfg(not(test))]
const TURN: Duration = Duration::from_secs(60);
#[cfg(test)]
const TURN: Duration = Duration::from_secs(2);

/// The folder of an export, and what its manifest must say to be that one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NotedExport {
    id: Uuid,
    root: PathBuf,
    head_seq: u64,
    head_hash: Hash256,
    /// Cancelled while its folder was away: only what it left there is to go.
    #[serde(default)]
    cancelled: bool,
}

/// One change at a time: some are made beside the commands.
static CHANGING: Mutex<()> = Mutex::new(());

#[derive(Clone)]
struct Notes(PathBuf);

impl Notes {
    /// None when it is not ours any more.
    fn all(&self) -> io::Result<Vec<NotedExport>> {
        match fs::read(&self.0) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// On the disk before the name changes: it must outlive a power cut.
    fn change(&self, change: impl FnOnce(&mut Vec<NotedExport>)) -> io::Result<()> {
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = self.all()?;
        change(&mut all);
        if all.is_empty() {
            return match fs::remove_file(&self.0) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let mut temp = tempfile::NamedTempFile::new_in(self.0.parent().unwrap_or(Path::new(".")))?;
        temp.write_all(&serde_json::to_vec(&all)?)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.0)?;
        Ok(())
    }

    fn forget(&self, id: Uuid) -> io::Result<()> {
        self.change(|all| all.retain(|noted| noted.id != id))
    }

    /// Clears what a cancelled export left in its folder, if it is there.
    /// Beside the commands: a network folder can take long.
    fn clear_cancelled(&self, noted: NotedExport, vault: VaultId) {
        let notes = self.clone();
        drop(tokio::task::spawn_blocking(move || {
            // Not there, or not that one: tried again when the archive opens
            // next.
            let Some(mut run) = load(&noted, vault, &Stop::default()) else {
                return;
            };
            discard_assemblies(run.cancel(&ExportChecks::default()));
            if run.save().is_err() {
                return;
            }
            if let Err(error) = notes.forget(noted.id) {
                tracing::warn!(event = "export_not_forgotten", error = %error);
            }
        }));
    }
}

enum State {
    /// Its folder is not made yet.
    New(PathBuf),
    /// Its folder is still to be looked at, or is away until the next look.
    Noted(NotedExport, Option<Instant>),
    Going(NotedExport, Box<ExportRun>),
}

/// Who has the line to Telegram while other work waits.
enum Turn {
    Ours(Instant),
    Theirs(Instant),
}

/// An export the driver looks at until it is over.
pub(crate) struct ExportJob {
    pub(crate) id: Uuid,
    state: State,
    /// Goes on from an earlier opening of the archive: it downloads nothing
    /// before the channel has been checked.
    held: bool,
    /// Its note is on the disk.
    noted: bool,
    /// Something passing went wrong: it is tried again then.
    later: Option<Instant>,
    turn: Turn,
    /// The file Telegram was fetching when the folder went away.
    fetching: Option<(BlobId, PathBuf)>,
}

impl ExportJob {
    pub(crate) fn new(destination: PathBuf) -> Self {
        Self {
            id: Uuid::new_v4(),
            state: State::New(destination),
            held: false,
            noted: false,
            later: None,
            turn: Turn::Ours(Instant::now()),
            fetching: None,
        }
    }

    fn resumed(noted: NotedExport) -> Self {
        Self {
            id: noted.id,
            state: State::Noted(noted, None),
            held: true,
            noted: true,
            ..Self::new(PathBuf::new())
        }
    }

    /// An export of days must not hold everything else back: while `others`
    /// wait, they and it have the line in turn. A file begun is finished.
    pub(crate) fn share(&mut self, others: bool) {
        let State::Going(_, run) = &mut self.state else {
            return;
        };
        match self.turn {
            Turn::Theirs(since) if !others || since.elapsed() >= TURN => {
                self.turn = Turn::Ours(Instant::now());
                run.yielding = false;
            }
            Turn::Theirs(_) => {}
            Turn::Ours(since) => {
                run.yielding = others && since.elapsed() >= TURN;
                if run.yielding && run.current().is_none() {
                    self.turn = Turn::Theirs(Instant::now());
                }
            }
        }
    }

    fn put_off(&self) -> bool {
        self.later.is_some_and(|at| Instant::now() < at)
    }

    pub(crate) fn release(&mut self) {
        self.held = false;
    }

    /// It neither downloads nor writes: the other work need not wait for it.
    pub(crate) fn idle(&self) -> bool {
        self.waits() || matches!(self.turn, Turn::Theirs(_)) || self.checking()
    }

    fn waits(&self) -> bool {
        self.held || self.put_off() || matches!(self.state, State::Noted(..))
    }

    fn checking(&self) -> bool {
        matches!(&self.state, State::Going(_, run) if run.checking())
    }

    /// The folder it is to be looked at in.
    pub(crate) fn folder(&self) -> &Path {
        match &self.state {
            State::New(destination) => destination,
            State::Noted(noted, _) => &noted.root,
            State::Going(_, run) => run.root(),
        }
    }

    /// It has more to do at once.
    pub(crate) fn ready(&self) -> bool {
        !self.idle() && matches!(&self.state, State::Going(_, run) if run.ready)
    }

    /// To be shown as what the app is doing.
    pub(crate) fn shown(&self) -> bool {
        !self.waits()
    }

    /// It goes on when the archive is open again.
    pub(crate) fn noted(&self) -> bool {
        self.noted
    }

    /// For the page where it was started.
    pub(crate) fn view(&self) -> Value {
        let (folder, progress, state) = match &self.state {
            State::New(destination) => (destination.as_path(), None, "waiting"),
            State::Noted(noted, None) => (noted.root.as_path(), None, "waiting"),
            State::Noted(noted, Some(_)) => (noted.root.as_path(), None, "away"),
            State::Going(_, run) => {
                let state = match (self.held || self.put_off(), run.checking()) {
                    (true, _) => "waiting",
                    (false, true) => "checking",
                    (false, false) => "running",
                };
                (run.root(), Some(run.progress()), state)
            }
        };
        json!({
            "id": self.id,
            "folder": folder.to_string_lossy(),
            "done": progress.map(|(done, _)| done),
            "total": progress.map(|(_, total)| total),
            "state": state,
        })
    }

    /// What was written so far goes on the disk: the archive closes.
    /// Without an answer from its folder it is not: what is there is looked
    /// at when it goes on.
    pub(crate) async fn save(&mut self) {
        if let State::Going(_, run) = &mut self.state
            && run.unsaved()
            && reach::answer(run.root()).await == Some(Found::Folder)
            && let Err(error) = run.save()
        {
            tracing::warn!(event = "export_manifest_not_saved", error = %error);
        }
    }
}

/// The export of `noted`, if its folder is there and is still that one.
fn load(noted: &NotedExport, vault: VaultId, stop: &Stop) -> Option<ExportRun> {
    let mut run = ExportRun::open(&noted.root).ok()?;
    if run.origin() != (vault, noted.head_seq, noted.head_hash) || stop.is_set() {
        return None;
    }
    run.patient = true;
    run.clear_leftovers();
    Some(run)
}

/// Worth asking again in a while, like the driver does for its own checks.
fn passing(error: &VaultError) -> bool {
    use crate::live_session::BootstrapError::{HistoryChanged, IncompleteHistory};
    matches!(
        error,
        VaultError::Remote(_)
            | VaultError::Live(LiveError::Telegram(_))
            | VaultError::Bootstrap(IncompleteHistory | HistoryChanged)
    )
}

fn report(vault: VaultId, report: &ExportReport) -> Value {
    let verify = report.verify.clone().unwrap_or_default();
    // Files and folders apart; enough names for the notice, the counts
    // say how many there are.
    let folders: std::collections::HashSet<&String> = verify.folders.iter().collect();
    let unsound: Vec<&String> = verify
        .mismatched
        .iter()
        .chain(&verify.incomplete)
        .filter(|path| !folders.contains(path))
        .collect();
    json!({
        "vault_id": vault,
        "folder": report.root.to_string_lossy(),
        "at": Timestamp::from_system_time(SystemTime::now()),
        "complete": report.complete,
        "ok": report.summary.ok,
        "failed": report.summary.failed,
        "renamed": report.summary.renamed,
        "verified": verify.verified,
        "files": verify.files,
        "unsound": unsound.len(),
        "unsound_names": &unsound[..unsound.len().min(20)],
        "folders": verify.folders.len(),
        "folder_names": &verify.folders[..verify.folders.len().min(20)],
        "mismatched": verify.mismatched.len(),
        "incomplete": verify.incomplete.len(),
    })
}

impl LiveVault {
    fn export_notes(&self) -> Notes {
        Notes(self.paths.config.join("exports.json"))
    }

    /// The exports to go on with, now that the archive is open.
    pub(crate) fn noted_exports(&self) -> Vec<ExportJob> {
        let notes = self.export_notes();
        let noted = notes.all().unwrap_or_else(|error| {
            tracing::warn!(event = "exports_not_read", error = %error);
            Vec::new()
        });
        let (cancelled, going): (Vec<_>, Vec<_>) =
            noted.into_iter().partition(|noted| noted.cancelled);
        for noted in cancelled {
            notes.clear_cancelled(noted, self.vault());
        }
        going.into_iter().map(ExportJob::resumed).collect()
    }

    /// Exports the whole vault into a new folder inside `destination` and
    /// verifies every written file against the manifest hashes.
    pub async fn export(
        &self,
        live: &mut LiveSession,
        destination: &Path,
    ) -> Result<Value, VaultError> {
        let mut job = ExportJob::new(destination.to_owned());
        self.export_step(live, &mut job)
            .await?
            .ok_or(VaultError::Pending)
    }

    /// One look at an export: its report once it is over, None while it goes
    /// on or its folder is away; the caller asks again later, as after
    /// `NoConnection`, which changes nothing.
    pub(crate) async fn export_step(
        &self,
        live: &mut LiveSession,
        job: &mut ExportJob,
    ) -> Result<Option<Value>, VaultError> {
        if let State::New(destination) = &job.state {
            match self.reached(destination).await {
                Ok(Found::Folder) => {}
                Ok(_) => return Err(ExportError::InvalidDestination.into()),
                Err(_) => return Ok(None),
            }
            let downloads = self.downloads()?;
            let (handle, vault) = (self.handle(), self.vault());
            let docs = self.reading(live).await?;
            let made =
                export_folder(&downloads, &handle, vault, None, destination, &docs, None).await?;
            let mut run = ExportRun::open(&made.root)?;
            // Who waits for the answer, as in a terminal, has it now.
            run.patient = self.background.get();
            if made.verify.is_some() && !(run.patient && run.unanswered()) {
                return Ok(Some(report(self.vault(), &made)));
            }
            let (_, head_seq, head_hash) = run.origin();
            let noted = NotedExport {
                id: job.id,
                root: made.root,
                head_seq,
                head_hash,
                cancelled: false,
            };
            // Without its note it goes on all the same, until the archive
            // closes.
            let written = self.export_notes().change(|all| all.push(noted.clone()));
            if let Err(error) = &written {
                tracing::warn!(event = "export_not_noted", error = %error);
            }
            job.noted = written.is_ok();
            run.begun();
            job.state = State::Going(noted, Box::new(run));
            return Ok(None);
        }
        if let State::Noted(noted, away) = &mut job.state {
            if away.is_some_and(|next| Instant::now() < next) {
                return Ok(None);
            }
            // Never on this thread: a network folder can take long to answer.
            if !self.export_loads.has(&noted.root) {
                let (noted, vault) = (noted.clone(), self.vault());
                let root = noted.root.clone();
                let read = move |stop: &Stop| load(&noted, vault, stop);
                self.export_loads.start(&root, None, read);
            }
            match self.export_loads.look(&noted.root).await {
                Look::Working | Look::Nothing => return Ok(None),
                Look::Done(Some(run)) => job.state = State::Going(noted.clone(), Box::new(run)),
                Look::Done(None) | Look::Lost => {
                    *away = Some(Instant::now() + AWAY_EVERY);
                    return Ok(None);
                }
            }
        }
        if job.held || job.put_off() || matches!(job.turn, Turn::Theirs(_)) {
            return Ok(None);
        }
        let State::Going(noted, run) = &mut job.state else {
            return Ok(None);
        };
        job.later = None;
        match self.reached(run.root()).await {
            Ok(Found::Away) => {
                // What was being checked there may change before it is back.
                self.export_checks.give_up(run.root());
                job.fetching = run.current().cloned();
                live.set_download_frame(None);
                job.state = State::Noted(noted.clone(), Some(Instant::now() + AWAY_EVERY));
                return Ok(None);
            }
            Ok(_) => {}
            Err(_) => {
                run.ready = false;
                return Ok(None);
            }
        }
        run.save_when_due();
        let downloads = self.downloads()?;
        let docs = match self.reading(live).await {
            Err(error) if passing(&error) => {
                tracing::warn!(event = "export_put_off", error = %error);
                job.later = Some(Instant::now() + LATER);
                return Ok(None);
            }
            docs => docs?,
        };
        let mut pass = run.pass(&downloads, &docs, None).await;
        if let Ok(Pass::Done(_)) = pass
            && let Err(error) = run.save()
        {
            pass = match run.here() {
                true => Err(error),
                false => Ok(Pass::Away),
            };
        }
        if let Err(ExportError::Manifest) = pass {
            // Nor would it be any better the next time.
            self.forget_export(job.id);
        }
        match pass? {
            Pass::Running => Ok(None),
            Pass::Later => {
                job.later = Some(Instant::now() + LATER);
                Ok(None)
            }
            Pass::Away => {
                job.fetching = run.current().cloned();
                drop(docs);
                live.set_download_frame(None);
                // Read again from there once it is back.
                job.state = State::Noted(noted.clone(), Some(Instant::now() + AWAY_EVERY));
                Ok(None)
            }
            Pass::Done(done) => {
                self.forget_export(job.id);
                Ok(Some(report(self.vault(), &done)))
            }
        }
    }

    fn forget_export(&self, id: Uuid) {
        if let Err(error) = self.export_notes().forget(id) {
            tracing::warn!(event = "export_not_forgotten", error = %error);
        }
    }

    /// The files written stay, with a manifest that says which are missing;
    /// what there is of the others goes. `shared` and `player` as in
    /// `cancel_download`. An error leaves the export as it was: it would come
    /// back when the archive opens next.
    pub(crate) async fn cancel_export(
        &self,
        live: &mut LiveSession,
        job: &mut ExportJob,
        shared: bool,
        player: Option<&OpenStream>,
    ) -> Result<(), VaultError> {
        let notes = self.export_notes();
        if let State::Going(noted, run) = &job.state
            && (reach::answer(run.root()).await != Some(Found::Folder) || !run.here())
        {
            // Gone since the last look, or it does not answer.
            job.fetching = run.current().cloned();
            job.state = State::Noted(noted.clone(), None);
        }
        match &mut job.state {
            State::New(_) => {}
            State::Noted(noted, _) => {
                noted.cancelled = true;
                let mark = |all: &mut Vec<NotedExport>| {
                    all.retain(|other| other.id != noted.id);
                    all.push(noted.clone());
                };
                if notes.change(mark).is_err() {
                    noted.cancelled = false;
                    return Err(VaultError::Io);
                }
                self.export_loads.give_up(&noted.root);
                if let Some((blob, folder)) = job.fetching.take() {
                    self.abandon_export_file(live, blob, &folder, shared, player)
                        .await;
                }
                notes.clear_cancelled(noted.clone(), self.vault());
            }
            State::Going(_, run) => {
                notes.forget(job.id).map_err(|_| VaultError::Io)?;
                let current = run.current().cloned();
                let unfinished = run.cancel(&self.export_checks);
                // At once, while the folder is known to answer.
                if let Err(error) = run.save() {
                    tracing::warn!(event = "export_manifest_not_saved", error = %error);
                }
                if let Some((blob, folder)) = current {
                    self.abandon_export_file(live, blob, &folder, shared, player)
                        .await;
                }
                drop(tokio::task::spawn_blocking(move || {
                    discard_assemblies(unfinished);
                }));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noted(name: &str) -> NotedExport {
        NotedExport {
            id: Uuid::new_v4(),
            root: Path::new(name).to_owned(),
            head_seq: 3,
            head_hash: Hash256::from_bytes([7; 32]),
            cancelled: false,
        }
    }

    #[test]
    fn exports_are_noted_until_they_are_over() {
        let dir = tempfile::tempdir().unwrap();
        let notes = Notes(dir.path().join("exports.json"));
        assert_eq!(notes.all().unwrap(), []);
        let (one, two) = (noted("one"), noted("two"));
        notes.change(|all| all.push(one.clone())).unwrap();
        notes.change(|all| all.push(two.clone())).unwrap();
        assert_eq!(notes.all().unwrap(), [one.clone(), two.clone()]);
        notes.change(|all| all.retain(|n| n.id != one.id)).unwrap();
        assert_eq!(notes.all().unwrap(), [two]);
        notes.change(Vec::clear).unwrap();
        assert!(!notes.0.exists());
        notes.change(Vec::clear).unwrap();
        fs::write(&notes.0, b"not ours").unwrap();
        assert_eq!(notes.all().unwrap(), []);
    }
}
