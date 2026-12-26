//! "Always keep on this device" (#52): Windows only marks the files, and
//! downloading them is left to us. Each is first fetched from Telegram with
//! nothing open in the folder, since an open file stops its folders from
//! being renamed, for hours with a large one; only then Windows is told to
//! fill it, and `serve` hands over what is ready.
use super::placeholder::{self, Identity};
use gramvault_app::mirror::{HydrationError, HydrationEvent, Hydrations};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Wait before trying again after something that can pass, such as no
/// connection.
const RETRY: Duration = Duration::from_secs(60);

/// The contents on their way, so that none is downloaded twice at once.
#[derive(Default)]
pub struct Contents {
    /// Being fetched here: bytes so far, and all of them.
    fetching: Option<(Identity, (i64, i64))>,
    /// Fetched and verified, for `serve`.
    ready: HashMap<Identity, PathBuf>,
    /// In the hands of `serve`: asked for by a program, or being handed over.
    asked: Vec<Identity>,
}

/// What `serve` finds for a content; except when coming, [`served`] is to be
/// called at the end.
pub enum Found {
    Ready(PathBuf),
    /// Coming: bytes so far, and all of them.
    Fetching((i64, i64)),
    /// To be asked for.
    Nothing,
}

static CONTENTS: Mutex<Option<Contents>> = Mutex::new(None);

/// Held by the thread that downloads: with the setting turned off and on
/// again, the new one waits for the old one to clean up.
static WORKING: Mutex<()> = Mutex::new(());

fn contents<T>(with: impl FnOnce(&mut Contents) -> T) -> T {
    let mut all: MutexGuard<_> = CONTENTS.lock().unwrap_or_else(PoisonError::into_inner);
    with(all.get_or_insert_default())
}

pub fn find(identity: &Identity) -> Found {
    contents(|all| {
        if let Some(path) = all.ready.remove(identity) {
            all.asked.push(*identity);
            return Found::Ready(path);
        }
        match all.fetching {
            Some((fetching, progress)) if fetching == *identity => Found::Fetching(progress),
            _ => {
                all.asked.push(*identity);
                Found::Nothing
            }
        }
    })
}

/// `serve` is done with it.
pub fn served(identity: &Identity) {
    contents(|all| {
        if let Some(at) = all.asked.iter().position(|asked| asked == identity) {
            all.asked.swap_remove(at);
        }
    });
}

/// Windows did not take it, for instance with a full disk: not downloaded
/// again at the next try.
pub fn give_back(identity: Identity, path: PathBuf) {
    contents(|all| all.ready.insert(identity, path));
}

fn drop_ready(unwanted: impl Fn(&Identity) -> bool) {
    let gone: Vec<PathBuf> = contents(|all| {
        let unwanted: Vec<_> = all
            .ready
            .keys()
            .filter(|one| unwanted(one))
            .copied()
            .collect();
        unwanted
            .iter()
            .filter_map(|one| all.ready.remove(one))
            .collect()
    });
    for path in gone {
        let _ = std::fs::remove_file(path);
    }
}

/// How it went for one file.
#[derive(Debug, PartialEq, Eq)]
enum Kept {
    Done,
    /// Renamed, replaced, not wanted any more, or a program is reading it:
    /// the next look tells.
    Changed,
    /// Only this one, for now.
    Busy,
    /// Neither this one nor the others, for now.
    Offline,
    /// This PC cannot take it, as with a full disk: each try downloads it
    /// all, so they are more and more rare.
    NoRoom,
    /// The archive cannot give it.
    Lost(Identity),
    Stopped,
}

/// Downloads the files to be always on this PC, one after the other.
pub struct Keeping {
    /// The folders are being taken away.
    stop: Arc<AtomicBool>,
    running: Option<JoinHandle<Vec<(PathBuf, Kept)>>>,
    /// Not asked for again until the mark is put again or the version
    /// changes: damaged copies would be downloaded for ever.
    lost: BTreeMap<PathBuf, Identity>,
    resume_at: Option<Instant>,
    /// Times in a row there was no room.
    no_room: u32,
}

impl Keeping {
    pub fn new(stop: Arc<AtomicBool>) -> Self {
        Self {
            stop,
            running: None,
            lost: BTreeMap::new(),
            resume_at: None,
            no_room: 0,
        }
    }

    /// The folders are being taken away: a thread still running does the same
    /// when it ends.
    pub fn close(&mut self) {
        drop_ready(|_| true);
    }

    /// At every look, with the marked files not all here yet.
    pub fn look(&mut self, wanted: &BTreeSet<PathBuf>, hydrations: Option<Hydrations>) {
        if let Some(thread) = self.running.take() {
            if !thread.is_finished() {
                self.running = Some(thread);
                return;
            }
            for (path, kept) in thread.join().unwrap_or_default() {
                match kept {
                    Kept::Lost(identity) => {
                        self.lost.insert(path, identity);
                    }
                    Kept::Busy | Kept::Offline => self.resume_at = Some(Instant::now() + RETRY),
                    Kept::NoRoom => {
                        self.resume_at = Some(Instant::now() + RETRY * 2u32.pow(self.no_room));
                        self.no_room = (self.no_room + 1).min(6);
                    }
                    Kept::Done => self.no_room = 0,
                    Kept::Changed | Kept::Stopped => {}
                }
            }
        }
        self.lost.retain(|path, identity| {
            wanted.contains(path) && placeholder::to_keep(path).ok().flatten() == Some(*identity)
        });
        drop_unwanted(wanted);
        if self.resume_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        let next: Vec<PathBuf> = wanted
            .iter()
            .filter(|path| !self.lost.contains_key(*path))
            .cloned()
            .collect();
        let Some(hydrations) = hydrations.filter(|_| !next.is_empty()) else {
            return;
        };
        let stop = self.stop.clone();
        self.running = Some(std::thread::spawn(move || {
            let _working = WORKING.lock().unwrap_or_else(PoisonError::into_inner);
            let mut all = Vec::new();
            for path in next {
                let kept = keep(&path, &hydrations, &stop);
                let last = matches!(kept, Kept::Offline | Kept::NoRoom | Kept::Stopped);
                all.push((path, kept));
                if last {
                    break;
                }
            }
            if stop.load(Ordering::Relaxed) {
                drop_ready(|_| true);
            }
            all
        }));
    }
}

/// A file renamed during its download is found under its new name. With one
/// that cannot be read now, nothing is dropped: it may be its content.
fn drop_unwanted(wanted: &BTreeSet<PathBuf>) {
    if contents(|all| all.ready.is_empty()) {
        return;
    }
    let mut identities = Vec::new();
    for path in wanted {
        match placeholder::to_keep(path) {
            Ok(identity) => identities.extend(identity),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return,
        }
    }
    drop_ready(|one| !identities.contains(one));
}

fn keep(full: &Path, hydrations: &Hydrations, stop: &AtomicBool) -> Kept {
    let Ok(Some(identity)) = placeholder::to_keep(full) else {
        return Kept::Changed;
    };
    if !contents(|all| all.ready.contains_key(&identity)) {
        let free = contents(|all| {
            let free = !all.asked.contains(&identity);
            if free {
                all.fetching = Some((identity, (0, 0)));
            }
            free
        });
        if !free {
            return Kept::Changed;
        }
        let fetched = fetch(full, &identity, hydrations, stop);
        contents(|all| {
            all.fetching = None;
            if let Ok(path) = &fetched {
                all.ready.insert(identity, path.clone());
            }
        });
        if let Err(kept) = fetched {
            return kept;
        }
    }
    let filled = placeholder::fill(full, &identity);
    match filled {
        // Renamed meanwhile: what is ready serves at the next look.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Kept::Changed,
        Err(error) => {
            eprintln!("gramvault explorer: a file to keep was not written: {error}");
            Kept::Busy
        }
        Ok(filled) => {
            drop_ready(|one| *one == identity);
            if filled { Kept::Done } else { Kept::Changed }
        }
    }
}

/// The verified content from Telegram, as long as it is wanted.
fn fetch(
    full: &Path,
    identity: &Identity,
    hydrations: &Hydrations,
    stop: &AtomicBool,
) -> Result<PathBuf, Kept> {
    let version = identity.content.map(|(version, _)| version);
    let events = hydrations.request(identity.vault, identity.node, version);
    let given_up = |kept| {
        // It may have come just now.
        for event in events.try_iter() {
            if let HydrationEvent::Ready(path) = event {
                let _ = std::fs::remove_file(path);
            }
        }
        Err(kept)
    };
    loop {
        match events.recv_timeout(Duration::from_secs(1)) {
            Ok(HydrationEvent::Progress { downloaded, total }) => {
                let progress = (downloaded as i64, total as i64);
                contents(|all| all.fetching = Some((*identity, progress)));
            }
            Ok(HydrationEvent::Ready(path)) => return Ok(path),
            Ok(HydrationEvent::Failed(error)) => {
                eprintln!("gramvault explorer: a file to keep was not downloaded: {error}");
                return Err(match error {
                    HydrationError::Offline
                    | HydrationError::SignedOut
                    | HydrationError::NoArchive => Kept::Offline,
                    HydrationError::Io => Kept::NoRoom,
                    HydrationError::NotFound
                    | HydrationError::NoCopy
                    | HydrationError::Denied
                    | HydrationError::Corrupt => Kept::Lost(*identity),
                });
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(Kept::Offline),
        }
        if stop.load(Ordering::Relaxed) {
            return given_up(Kept::Stopped);
        }
        // Another choice, or a newer version. Only renamed, it goes on.
        if placeholder::to_keep(full).is_ok_and(|now| now != Some(*identity)) {
            return given_up(Kept::Changed);
        }
    }
}

#[cfg(test)]
#[path = "keeping_tests.rs"]
mod tests;
