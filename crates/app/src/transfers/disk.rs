//! Work on large files that goes on between two calls (#137): copying and
//! checking a 2 GB part takes from 10 to 30 seconds, and the commands do not
//! wait for it. Whoever started it asks again, and finds how it went.
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinHandle;

/// Waited for at the first look: small files end within it, one after the
/// other. Later looks do not wait, or those of many files would add up.
const GLANCE: Duration = Duration::from_millis(200);

/// Asks a work to end early. It looks at it between two reads.
#[derive(Clone, Default)]
pub(crate) struct Stop(Arc<AtomicBool>);

impl Stop {
    pub(crate) fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The worker is gone without a result.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lost;

/// Shared with the thread, which deletes it when it was asked to stop.
type Leftover = Arc<Mutex<Option<PathBuf>>>;

fn delete(leftover: &Leftover) {
    let path = leftover
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(path) = path {
        let _ = fs::remove_file(path);
    }
}

/// One work on a thread of its own. Dropped, it stops by itself.
pub(crate) struct Work<T> {
    stop: Stop,
    /// None when there was only a file to delete.
    handle: JoinHandle<Option<T>>,
    /// Useless without the end of the work: deleted when it is given up.
    leftover: Leftover,
    /// Never looked at: a small file is worth a short wait, once.
    fresh: bool,
}

impl<T> Drop for Work<T> {
    fn drop(&mut self) {
        self.stop.set();
    }
}

impl<T: Send + 'static> Work<T> {
    pub(crate) fn start(
        leftover: Option<PathBuf>,
        work: impl FnOnce(&Stop) -> T + Send + 'static,
    ) -> Self {
        let stop = Stop::default();
        let leftover: Leftover = Arc::new(Mutex::new(leftover));
        let (asked, unfinished) = (stop.clone(), leftover.clone());
        #[cfg(test)]
        let hold = hold::current();
        let handle = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            hold::wait(hold, &asked);
            let result = work(&asked);
            if asked.is_set() {
                delete(&unfinished);
            }
            Some(result)
        });
        Self {
            stop,
            handle,
            leftover,
            fresh: true,
        }
    }

    /// Only deletes `file`. Whoever asks for the same one waits for it.
    fn clearing(file: PathBuf) -> Self {
        let stop = Stop::default();
        stop.set();
        Self {
            stop,
            handle: tokio::task::spawn_blocking(move || {
                let _ = fs::remove_file(file);
                None
            }),
            leftover: Leftover::default(),
            fresh: true,
        }
    }

    /// Its result, which is given once; None while it goes on. With `wait`
    /// it is waited for to the end.
    pub(crate) async fn result(&mut self, wait: bool) -> Option<Result<T, Lost>> {
        let fresh = std::mem::take(&mut self.fresh);
        let ended = if wait || self.handle.is_finished() {
            (&mut self.handle).await
        } else if fresh {
            tokio::time::timeout(GLANCE, &mut self.handle).await.ok()?
        } else {
            return None;
        };
        Some(ended.ok().flatten().ok_or(Lost))
    }

    /// Stops it, waits for it to be over and deletes what is of no use.
    async fn end(mut self) {
        self.stop.set();
        let _ = (&mut self.handle).await;
        let leftover = self.leftover.clone();
        let _ = tokio::task::spawn_blocking(move || delete(&leftover)).await;
    }
}

/// The works of an open archive, by the file or folder they are about.
pub(crate) struct DiskWork<T> {
    works: Arc<Mutex<HashMap<PathBuf, Work<T>>>>,
    /// False in the desktop: who asks looks again later.
    wait: bool,
}

impl<T> Clone for DiskWork<T> {
    fn clone(&self) -> Self {
        Self {
            works: self.works.clone(),
            wait: self.wait,
        }
    }
}

impl<T> Default for DiskWork<T> {
    fn default() -> Self {
        Self {
            works: Arc::default(),
            wait: true,
        }
    }
}

/// How a work looked at is getting on.
pub(crate) enum Look<T> {
    /// None was started, or its result was already taken.
    Nothing,
    Working,
    Done(T),
    Lost,
}

impl<T: Send + 'static> DiskWork<T> {
    pub(crate) fn waiting(mut self, wait: bool) -> Self {
        self.wait = wait;
        self
    }

    /// Whether who asks waits for the end of the work.
    pub(crate) fn waits(&self) -> bool {
        self.wait
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, Work<T>>> {
        self.works.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn has(&self, about: &Path) -> bool {
        self.lock().contains_key(about)
    }

    pub(crate) fn start(
        &self,
        about: &Path,
        leftover: Option<PathBuf>,
        work: impl FnOnce(&Stop) -> T + Send + 'static,
    ) {
        let work = Work::start(leftover, work);
        self.lock().insert(about.to_owned(), work);
    }

    pub(crate) async fn look(&self, about: &Path) -> Look<T> {
        let Some(mut work) = self.take(about) else {
            return Look::Nothing;
        };
        let given_up = work.stop.is_set();
        match work.result(self.wait).await {
            None => {
                self.lock().insert(about.to_owned(), work);
                Look::Working
            }
            // The file it was on is free again: whoever asks starts anew.
            Some(_) if given_up => {
                delete(&work.leftover);
                Look::Nothing
            }
            Some(Ok(result)) => Look::Done(result),
            Some(Err(Lost)) => Look::Lost,
        }
    }

    fn take(&self, about: &Path) -> Option<Work<T>> {
        self.lock().remove(about)
    }

    /// What the one on the file of this name is about, without looking at the
    /// disk.
    pub(crate) fn named(&self, name: &str) -> Option<PathBuf> {
        let works = self.lock();
        let mut all = works.keys();
        all.find(|about| about.file_name().is_some_and(|found| found == name))
            .cloned()
    }

    /// Nobody waits for it any more. Until it is over it stays known here,
    /// so that the same file is not written twice at once.
    pub(crate) fn give_up(&self, about: &Path) {
        let mut works = self.lock();
        if let Some(work) = works.get(about) {
            work.stop.set();
        }
        // Those given up before too. What is left of them is deleted beside
        // the commands, its folder could be away, and until then it stays
        // known: the same file could be started again right away.
        works.retain(|_, work| {
            if !work.stop.is_set() || !work.handle.is_finished() {
                return true;
            }
            let leftover = work
                .leftover
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            match leftover {
                Some(file) => {
                    *work = Work::clearing(file);
                    true
                }
                None => false,
            }
        });
    }

    /// Like `give_up`, and then `file` goes, whatever is already in it.
    /// False when no work was on it: the file is left to the caller.
    pub(crate) fn abandon(&self, about: &Path, file: PathBuf) -> bool {
        if let Some(work) = self.lock().get(about) {
            *work.leftover.lock().unwrap_or_else(PoisonError::into_inner) = Some(file);
        } else {
            return false;
        }
        self.give_up(about);
        true
    }

    /// Deletes `file`, on which no work is, beside the commands.
    pub(crate) fn discard(&self, file: PathBuf) {
        self.lock()
            .entry(file.clone())
            .or_insert_with(|| Work::clearing(file));
    }

    /// Stops them all without waiting: they only read.
    pub(crate) fn drop_all(&self) {
        self.lock().clear();
    }

    /// Stops them all and waits for them: the archive closes.
    pub(crate) async fn end_all(&self) {
        let works: Vec<_> = self.lock().drain().map(|(_, work)| work).collect();
        // Asked of all before waiting for the first.
        works.iter().for_each(|work| work.stop.set());
        for work in works {
            work.end().await;
        }
    }
}

/// A slow disk, for the works started from this thread.
#[cfg(test)]
pub(crate) mod hold {
    use super::{Arc, Duration, Ordering, Stop};
    use std::{
        cell::RefCell,
        sync::{Mutex, atomic::AtomicUsize},
    };

    pub(crate) struct Disk {
        /// How many more works it does at once.
        free: Mutex<usize>,
        waiting: AtomicUsize,
    }

    const ALL: usize = usize::MAX;

    thread_local! {
        static DISK: RefCell<Arc<Disk>> = RefCell::new(Arc::new(Disk {
            free: Mutex::new(ALL),
            waiting: AtomicUsize::new(0),
        }));
    }

    pub(crate) fn set(hold: bool) {
        after(if hold { 0 } else { ALL });
    }

    /// Does this many works more, and then holds the others.
    pub(crate) fn after(works: usize) {
        *current().free.lock().unwrap() = works;
    }

    /// How many are held now.
    pub(crate) fn waiting() -> usize {
        current().waiting.load(Ordering::SeqCst)
    }

    pub(super) fn current() -> Arc<Disk> {
        DISK.with_borrow(Clone::clone)
    }

    pub(super) fn wait(disk: Arc<Disk>, stop: &Stop) {
        let taken = || {
            let mut free = disk.free.lock().unwrap();
            let one = *free > 0;
            *free = free.saturating_sub(1);
            one
        };
        disk.waiting.fetch_add(1, Ordering::SeqCst);
        while !taken() && !stop.is_set() {
            std::thread::sleep(Duration::from_millis(5));
        }
        disk.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_work_goes_on_between_two_looks_and_is_given_once() {
        let works = DiskWork::default().waiting(false);
        let about = Path::new("a");
        hold::set(true);
        works.start(about, None, |_| 7);
        assert!(matches!(works.look(about).await, Look::Working));
        assert!(works.has(about));
        hold::set(false);
        loop {
            match works.look(about).await {
                Look::Working => {}
                Look::Done(7) => break,
                _ => panic!("lost"),
            }
        }
        assert!(matches!(works.look(about).await, Look::Nothing));
    }

    #[tokio::test]
    async fn what_is_given_up_leaves_nothing_whether_it_had_ended_or_not() {
        let dir = tempfile::tempdir().unwrap();
        for ended in [false, true] {
            let works = DiskWork::default().waiting(false);
            let path = dir.path().join("rebuilt");
            fs::write(&path, b"half").unwrap();
            hold::set(!ended);
            works.start(&path, Some(path.clone()), |_| ());
            while ended && !works.lock()[&path].handle.is_finished() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if ended {
                works.give_up(&path);
            } else {
                assert!(works.abandon(&path, path.clone()));
            }
            // Asked again, it waits for the first to be over.
            while matches!(works.look(&path).await, Look::Working) {}
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        hold::set(false);
    }

    #[tokio::test]
    async fn closing_waits_for_the_works_and_deletes_what_is_of_no_use() {
        let dir = tempfile::tempdir().unwrap();
        let works = DiskWork::default().waiting(false);
        let (useless, kept) = (dir.path().join("useless"), dir.path().join("kept"));
        for path in [&useless, &kept] {
            fs::write(path, b"half").unwrap();
        }
        hold::set(true);
        works.start(&useless, Some(useless.clone()), |_| ());
        works.start(&kept, None, |_| ());
        works.end_all().await;
        hold::set(false);
        assert!(!useless.exists() && kept.exists());
        assert!(!works.has(&useless) && !works.has(&kept));
    }
}
