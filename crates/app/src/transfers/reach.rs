//! Whether a folder answers. One of the network, on a computer that is off,
//! keeps whoever looks at it waiting for 20 seconds on Windows, so the first
//! look is taken beside the commands; right after an answer the folder can be
//! used without waiting.
use super::is_link;
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

/// Waited for at the first look: a disk answers well within it.
const GLANCE: Duration = Duration::from_millis(50);
/// The longest that who cannot come back later waits for an answer.
const LIMIT: Duration = Duration::from_millis(500);
/// An answer nobody took says nothing after this long.
const STALE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    Folder,
    /// Not there now, as on a drive taken away or a computer that is off.
    Away,
    /// Not a folder, or one that is refused.
    Other,
}

/// Whether what is at a path may be there again later.
pub(crate) fn away(error: &io::Error) -> bool {
    use io::ErrorKind::{
        HostUnreachable, NetworkDown, NetworkUnreachable, NotConnected, NotFound,
        StaleNetworkFileHandle, TimedOut,
    };
    if matches!(
        error.kind(),
        NotFound
            | NotConnected
            | NetworkUnreachable
            | NetworkDown
            | HostUnreachable
            | TimedOut
            | StaleNetworkFileHandle
    ) {
        return true;
    }
    // The other ways Windows says it of a network folder: the device or its
    // name is gone, no longer answers, or never did.
    cfg!(windows)
        && matches!(
            error.raw_os_error(),
            Some(51 | 53 | 54 | 55 | 59 | 64 | 67 | 121 | 1222 | 1231 | 1232)
        )
}

fn probe(folder: &Path) -> Found {
    touch(folder);
    match fs::symlink_metadata(folder) {
        Ok(found) if found.is_dir() => Found::Folder,
        Ok(found) if is_link(&found) && folder.is_dir() => Found::Folder,
        Ok(_) => Found::Other,
        Err(error) if away(&error) => Found::Away,
        Err(_) => Found::Other,
    }
}

type Asked = JoinHandle<(Found, Instant)>;

fn ask(folder: &Path) -> Asked {
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || (probe(&folder), Instant::now()))
}

/// For who cannot come back later. None when it does not answer soon.
pub(crate) async fn answer(folder: &Path) -> Option<Found> {
    let answer = tokio::time::timeout(LIMIT, ask(folder)).await.ok()?;
    Some(answer.map_or(Found::Away, |(found, _)| found))
}

/// The folders asked and not yet answered, once each.
#[derive(Default)]
pub(crate) struct Reach(Mutex<HashMap<PathBuf, Asked>>);

impl Reach {
    /// None while it does not answer: the caller asks again later. With
    /// `wait` the answer is waited for.
    pub(crate) async fn look(&self, folder: &Path, wait: bool) -> Option<Found> {
        let mut before = self.lock().remove(folder);
        if let Some(asked) = &mut before
            && asked.is_finished()
        {
            match asked.await {
                Ok((found, at)) if at.elapsed() < STALE => return Some(found),
                _ => before = None,
            }
        }
        let fresh = before.is_none();
        let mut asked = before.unwrap_or_else(|| ask(folder));
        let answer = if wait {
            Some((&mut asked).await)
        } else if fresh {
            tokio::time::timeout(GLANCE, &mut asked).await.ok()
        } else {
            None
        };
        if answer.is_none() {
            self.lock().insert(folder.to_owned(), asked);
        }
        answer.map(|answer| answer.map_or(Found::Away, |(found, _)| found))
    }

    /// Asked, and its answer not taken yet.
    pub(crate) fn pending(&self, folder: &Path) -> bool {
        self.lock().contains_key(folder)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Asked>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Called before looking at a folder chosen by the user.
#[cfg(not(test))]
pub(crate) fn touch(_: &Path) {}
#[cfg(test)]
pub(crate) use silent::touch;

/// Folders that do not answer, as those of a computer that is off. Whoever
/// looks at them waits, and the thread that made them so must never be one.
#[cfg(test)]
pub(crate) mod silent {
    use super::{Duration, Instant, Mutex, Path, PathBuf, PoisonError};
    use std::thread::{self, ThreadId};

    static FOLDERS: Mutex<Vec<(PathBuf, ThreadId)>> = Mutex::new(Vec::new());

    /// Until it is dropped.
    pub(crate) struct Silent(PathBuf);

    pub(crate) fn silence(folder: &Path) -> Silent {
        let folder = folder.canonicalize().unwrap();
        let mut all = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
        all.push((folder.clone(), thread::current().id()));
        Silent(folder)
    }

    impl Drop for Silent {
        fn drop(&mut self) {
            let mut all = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
            all.retain(|(folder, _)| *folder != self.0);
        }
    }

    pub(crate) fn touch(path: &Path) {
        let started = Instant::now();
        let real = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        loop {
            let found = {
                let all = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
                all.iter()
                    .find(|(folder, _)| real.starts_with(folder))
                    .map(|(_, thread)| *thread)
            };
            let Some(owner) = found else { return };
            assert!(
                owner != thread::current().id(),
                "the commands wait for a folder that does not answer"
            );
            assert!(started.elapsed() < Duration::from_secs(30), "forgotten");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_is_at_a_path_is_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"").unwrap();
        let reach = Reach::default();
        for (path, found) in [
            (dir.path().to_owned(), Found::Folder),
            (file, Found::Other),
            (dir.path().join("none"), Found::Away),
        ] {
            assert_eq!(answer(&path).await, Some(found));
            assert_eq!(reach.look(&path, true).await, Some(found));
        }
    }

    #[tokio::test]
    async fn a_silent_folder_is_asked_once_and_answers_when_it_is_back() {
        let dir = tempfile::tempdir().unwrap();
        let reach = Reach::default();
        let silent = silent::silence(dir.path());
        for _ in 0..3 {
            assert_eq!(reach.look(dir.path(), false).await, None);
            assert_eq!(reach.lock().len(), 1);
        }
        assert_eq!(answer(dir.path()).await, None);
        drop(silent);
        assert_eq!(reach.look(dir.path(), true).await, Some(Found::Folder));
        assert!(reach.lock().is_empty());
    }
}
