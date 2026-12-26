//! On the same real folder as the placeholders' tests; the driver, which
//! would ask Telegram, is played by the test.
use super::*;
use crate::explorer::Marked;
use crate::explorer::placeholder::tests::{Rig, content, mark};
use gramvault_app::mirror::HydrationRequest;
use windows::Win32::Storage::CloudFilters::*;

/// `CONTENTS` is of the whole process.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stage {
    rig: Rig,
    keeping: Keeping,
    driver: Hydrations,
    stop: Arc<AtomicBool>,
    _alone: MutexGuard<'static, ()>,
}

impl Stage {
    fn new(names: &[&str]) -> Self {
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        contents(|all| *all = Contents::default());
        let mut rig = Rig::new();
        for (node, name) in names.iter().enumerate() {
            rig.archive(rig.item(node as u128, name, 1));
            mark(&rig.path(name), CF_PIN_STATE_PINNED);
        }
        let stop = Arc::new(AtomicBool::new(false));
        Self {
            rig,
            keeping: Keeping::new(stop.clone()),
            driver: Hydrations::default(),
            stop,
            _alone: alone,
        }
    }

    fn look(&mut self) {
        let wanted = Marked::of(&self.rig.root.folder).keep;
        self.keeping.look(&wanted, Some(self.driver.clone()));
    }

    fn request(&mut self) -> HydrationRequest {
        let mut found = None;
        self.until(|stage| {
            found = stage.driver.take().pop();
            found.is_some()
        });
        found.unwrap()
    }

    /// Looks, more often than the app does, until `done`.
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(start.elapsed() < Duration::from_secs(10), "never");
            self.look();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn rest(&mut self) {
        self.until(|stage| stage.keeping.running.is_none());
    }

    fn fetched(&self) -> (PathBuf, HydrationEvent) {
        let path = self.rig.root.folder.with_file_name("fetched.part");
        std::fs::write(&path, content(1)).unwrap();
        (path.clone(), HydrationEvent::Ready(path))
    }
}

const PROGRESS: HydrationEvent = HydrationEvent::Progress {
    downloaded: 1,
    total: 2,
};

#[test]
fn files_to_keep_come_one_after_the_other_and_no_other() {
    let mut stage = Stage::new(&["a.txt", "b.txt"]);
    let other = stage.rig.item(9, "other.txt", 1);
    stage.rig.archive(other);
    for name in ["a.txt", "b.txt"] {
        let request = stage.request();
        assert!(stage.driver.take().is_empty(), "one at a time");
        let (path, ready) = stage.fetched();
        assert!(request.answer(ready));
        stage.until(|stage| stage.rig.on_disk(name) && !path.exists());
        assert_eq!(stage.rig.read(name), content(1));
    }
    stage.rest();
    assert!(!stage.rig.on_disk("other.txt") && stage.driver.take().is_empty());
}

#[test]
fn another_choice_ends_the_download_and_a_rename_does_not() {
    let mut stage = Stage::new(&["a.txt"]);
    let request = stage.request();
    std::fs::rename(stage.rig.path("a.txt"), stage.rig.path("b.txt")).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(request.answer(PROGRESS));
    let (path, ready) = stage.fetched();
    assert!(request.answer(ready));
    stage.until(|stage| stage.rig.on_disk("b.txt") && !path.exists());
    assert!(stage.driver.take().is_empty(), "not downloaded twice");

    let mut stage = {
        drop(stage);
        Stage::new(&["a.txt"])
    };
    let request = stage.request();
    mark(&stage.rig.path("a.txt"), CF_PIN_STATE_UNPINNED);
    let _ = request.answer(PROGRESS);
    stage.until(|_| !request.answer(PROGRESS));
    stage.rest();
    assert!(!stage.rig.on_disk("a.txt"));
}

#[test]
fn a_lost_file_is_not_asked_for_again_and_no_connection_waits() {
    let mut stage = Stage::new(&["a.txt", "b.txt"]);
    let lost = stage.request();
    lost.answer(HydrationEvent::Failed(HydrationError::Corrupt));
    let next = stage.request();
    assert_ne!(lost.node, next.node, "the others go on");
    next.answer(HydrationEvent::Failed(HydrationError::Offline));
    stage.rest();
    for _ in 0..5 {
        stage.look();
    }
    assert!(stage.keeping.running.is_none() && stage.keeping.resume_at.is_some());
    stage.keeping.resume_at = None;
    let again = stage.request();
    assert_eq!(again.node, next.node, "only the one that can still come");
    // The folders are taken away.
    stage.stop.store(true, Ordering::Relaxed);
    let _ = again.answer(PROGRESS);
    stage.until(|_| !again.answer(PROGRESS));
    let thread = stage.keeping.running.take();
    let ended = thread
        .map(|thread| thread.join().unwrap())
        .unwrap_or_default();
    assert!(ended.iter().all(|(_, kept)| *kept == Kept::Stopped));
}

#[test]
fn what_nobody_wants_any_more_is_deleted() {
    let mut stage = Stage::new(&["a.txt", "b.txt"]);
    let lost = stage.request();
    lost.answer(HydrationEvent::Failed(HydrationError::Corrupt));
    let other = stage.request();
    // Ready but not taken, then freed while another stays marked.
    let (path, _) = stage.fetched();
    let name = ["a.txt", "b.txt"]
        .into_iter()
        .find(|name| {
            let identity = placeholder::to_keep(&stage.rig.path(name)).unwrap();
            identity.is_some_and(|identity| identity.node == other.node)
        })
        .unwrap();
    let full = stage.rig.path(name);
    give_back(placeholder::to_keep(&full).unwrap().unwrap(), path.clone());
    mark(&full, CF_PIN_STATE_UNPINNED);
    stage.until(|_| !path.exists());
    stage.rest();
    // Verified when nobody listens any more, or left in the queue.
    let identity = {
        mark(&full, CF_PIN_STATE_PINNED);
        placeholder::to_keep(&full).unwrap().unwrap()
    };
    let (path, ready) = stage.fetched();
    stage.stop.store(true, Ordering::Relaxed);
    let driver = Hydrations::default();
    std::thread::scope(|scope| {
        let fetching = scope.spawn(|| fetch(&full, &identity, &driver, &stage.stop));
        let request = loop {
            if let Some(request) = driver.take().pop() {
                break request;
            }
            std::thread::yield_now();
        };
        request.answer(PROGRESS);
        request.answer(ready);
        assert!(matches!(fetching.join().unwrap(), Err(Kept::Stopped)) != path.exists());
    });
}

#[test]
fn a_file_a_program_downloaded_is_not_asked_for_again() {
    let mut stage = Stage::new(&["a.txt", "b.txt"]);
    let first = stage.request();
    let names = ["a.txt", "b.txt"];
    let identities = names.map(|name| {
        placeholder::to_keep(&stage.rig.path(name))
            .unwrap()
            .unwrap()
    });
    let second = usize::from(identities[0].node == first.node);
    // Meanwhile a program opens the other one.
    let (path, _) = stage.fetched();
    give_back(identities[second], path);
    assert!(placeholder::fill(&stage.rig.path(names[second]), &identities[second]).unwrap());
    assert_eq!(
        placeholder::to_keep(&stage.rig.path(names[second])).unwrap(),
        None
    );
    let (_, ready) = stage.fetched();
    first.answer(ready);
    stage.until(|stage| names.iter().all(|name| stage.rig.on_disk(name)));
    stage.rest();
    assert!(stage.driver.take().is_empty());
}

#[test]
fn a_full_disk_is_tried_again_more_and_more_rarely() {
    let mut stage = Stage::new(&["a.txt"]);
    let mut last = Duration::ZERO;
    for _ in 0..3 {
        let request = stage.request();
        request.answer(HydrationEvent::Failed(HydrationError::Io));
        stage.rest();
        let wait = stage.keeping.resume_at.take().unwrap() - Instant::now();
        assert!(
            wait > last + Duration::from_secs(30),
            "{wait:?} after {last:?}"
        );
        last = wait;
    }
}

#[test]
fn a_program_and_the_keeping_never_ask_for_the_same_content() {
    let mut stage = Stage::new(&["a.txt"]);
    let identity = placeholder::to_keep(&stage.rig.path("a.txt"))
        .unwrap()
        .unwrap();
    // A program came first.
    assert!(matches!(find(&identity), Found::Nothing));
    for _ in 0..20 {
        stage.look();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(stage.driver.take().is_empty());
    served(&identity);
    // Now it comes second.
    let request = stage.request();
    assert!(request.answer(PROGRESS));
    stage.until(|_| matches!(find(&identity), Found::Fetching((1, 2))));
    let (path, ready) = stage.fetched();
    assert!(request.answer(ready));
    stage.until(|stage| stage.rig.on_disk("a.txt") && !path.exists());
}
