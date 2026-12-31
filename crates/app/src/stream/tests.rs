use super::*;
use base64_of::encode;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// Enough of an encoder for the answers of the simulated TDLib.
pub(super) mod base64_of {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .chain([0, 0].iter())
                .take(3)
                .fold(0_u32, |n, b| n << 8 | u32::from(*b));
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(SET[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}

const BLOCK: u64 = 64 * 1024;
const MIB: u64 = 1024 * 1024;

#[derive(Default)]
struct State {
    /// Which blocks have arrived.
    held: Vec<bool>,
    /// Where the only download range goes on from.
    at: Option<u64>,
    aims: Vec<u64>,
    /// Blocks that arrive at each question.
    speed: u64,
    busy: u32,
    failing: u32,
    short: bool,
    /// Times only its first bytes were asked.
    heads: u32,
    /// Every download stops at once.
    refused: bool,
}

/// TDLib as far as one file goes: one range, filled from its start.
#[derive(Clone)]
pub(super) struct Fake {
    bytes: Arc<Vec<u8>>,
    state: Arc<Mutex<State>>,
    stuck: Arc<AtomicBool>,
}

impl Fake {
    pub(super) fn new(size: u64, speed: u64) -> Self {
        Self::holding((0..size).map(|n| (n * 31 % 251) as u8).collect(), speed)
    }

    fn holding(bytes: Vec<u8>, speed: u64) -> Self {
        let size = bytes.len() as u64;
        Self {
            bytes: Arc::new(bytes),
            state: Arc::new(Mutex::new(State {
                held: vec![false; size.div_ceil(BLOCK) as usize],
                speed,
                ..State::default()
            })),
            stuck: Arc::default(),
        }
    }

    pub(super) fn reader(&self) -> Arc<StreamFile<Fake>> {
        let mut file =
            StreamFile::new(self.clone(), vec![Piece::plain(7, self.bytes.len() as u64)]);
        file.timing = QUICK;
        Arc::new(file)
    }

    pub(super) fn at(&self, offset: u64, length: u64) -> &[u8] {
        &self.bytes[offset as usize..(offset + length) as usize]
    }

    fn aims(&self) -> Vec<u64> {
        self.state.lock().unwrap().aims.clone()
    }

    fn prefix(&self, state: &State, offset: u64) -> u64 {
        let first = (offset / BLOCK) as usize;
        let blocks = state.held[first..].iter().take_while(|held| **held).count() as u64;
        if blocks == 0 {
            return 0;
        }
        ((first as u64 + blocks) * BLOCK).min(self.bytes.len() as u64) - offset
    }
}

/// A file in several documents, whose ids are their places here.
#[derive(Clone)]
pub(super) struct Shelf {
    pub(super) plain: Arc<Vec<u8>>,
    documents: Vec<Fake>,
}

impl Source for Shelf {
    async fn ask(&self, request: Value) -> Result<Value, Error> {
        let id = request["file_id"].as_u64().unwrap() as usize;
        let answer = self.documents[id].ask(request).await;
        let busy = self.documents.iter().filter(|one| one.coming()).count();
        assert!(busy <= 1, "two documents at a time");
        answer
    }
}

impl Shelf {
    /// Documents of these sizes, sealed with `key` if any.
    pub(super) fn new(
        sizes: &[u64],
        speed: u64,
        key: Option<Arc<ArchiveKey>>,
    ) -> (Self, Arc<StreamFile<Self>>) {
        let total: u64 = sizes.iter().sum();
        let plain: Vec<u8> = (0..total).map(|n| (n * 31 + n / 251) as u8).collect();
        let (mut documents, mut pieces, mut from) = (Vec::new(), Vec::new(), 0);
        for (id, size) in sizes.iter().enumerate() {
            let bytes = &plain[from..from + *size as usize];
            from += *size as usize;
            let (stored, piece) = match &key {
                None => (bytes.to_vec(), Piece::plain(id as i32, *size)),
                Some(key) => {
                    let sealed = key.seal(bytes);
                    let layout = SealedLayout::new(*size, sealed.len() as u64).unwrap();
                    let piece = Piece::sealed(id as i32, layout, key.clone());
                    (sealed, piece)
                }
            };
            documents.push(Fake::holding(stored, speed));
            pieces.push(piece);
        }
        let shelf = Self {
            plain: Arc::new(plain),
            documents,
        };
        let mut file = StreamFile::new(shelf.clone(), pieces);
        file.timing = QUICK;
        (shelf, Arc::new(file))
    }

    fn at(&self, offset: u64, length: u64) -> &[u8] {
        &self.plain[offset as usize..(offset + length) as usize]
    }

    /// Nothing more arrives from now on.
    pub(super) fn cut_off(&self) {
        for one in &self.documents {
            one.stuck.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn aims(&self, id: usize) -> Vec<u64> {
        self.documents[id].aims()
    }

    fn hashes(&self) -> Vec<Hash256> {
        let hash = |one: &Fake| Hash256::from_bytes(Sha256::digest(&*one.bytes).into());
        self.documents.iter().map(hash).collect()
    }
}

const QUICK: Timing = Timing {
    look: Duration::from_millis(1),
    idle: Duration::from_millis(20),
    limit: Duration::from_secs(5),
    quiet: Duration::from_millis(5),
};

impl Fake {
    fn coming(&self) -> bool {
        self.state.lock().unwrap().at.is_some()
    }
}

impl Source for Fake {
    async fn ask(&self, request: Value) -> Result<Value, Error> {
        tokio::task::yield_now().await;
        let mut state = self.state.lock().unwrap();
        if state.failing > 0 {
            state.failing -= 1;
            return Err(Error::Native);
        }
        if state.busy > 0 {
            state.busy -= 1;
            return Err(Error::Backpressure);
        }
        if !self.stuck.load(Ordering::Relaxed) {
            for _ in 0..state.speed {
                let Some(at) = state.at else { break };
                let block = (at / BLOCK) as usize;
                state.held[block] = true;
                // At the end TDLib goes back to what is missing before.
                let next = (block + 1..state.held.len())
                    .chain(0..block)
                    .find(|n| !state.held[*n]);
                state.at = next.map(|n| n as u64 * BLOCK);
            }
        }
        let offset = request["offset"].as_u64().unwrap_or(0);
        Ok(match request["@type"].as_str().unwrap() {
            "downloadFile" if request["limit"] != 0 => {
                assert!(state.at.is_none(), "a header in place of a download");
                let blocks = request["limit"].as_u64().unwrap().div_ceil(BLOCK) as usize;
                state.held[..blocks].fill(true);
                state.heads += 1;
                json!({"@type":"file"})
            }
            "cancelDownloadFile" => {
                state.at = None;
                json!({"@type":"ok"})
            }
            "downloadFile" => {
                state.at = (!state.refused).then_some(offset);
                state.aims.push(offset);
                json!({"@type":"file"})
            }
            "getFileDownloadedPrefixSize" => {
                json!({"@type":"fileDownloadedPrefixSize","size":self.prefix(&state, offset)})
            }
            "getFile" => {
                let complete = state.held.iter().all(|held| *held);
                json!({"@type":"file","local":{"is_downloading_active":state.at.is_some(),
                    "is_downloading_completed":complete}})
            }
            "readFilePart" => {
                let count = request["count"].as_u64().unwrap();
                assert!(self.prefix(&state, offset) >= count, "read of a gap");
                let count = if state.short { count - 1 } else { count };
                json!({"@type":"data","data":encode(self.at(offset, count))})
            }
            other => panic!("{other}"),
        })
    }
}

#[tokio::test]
async fn reads_give_the_bytes_asked_and_no_others() {
    let fake = Fake::new(9 * MIB + 123, 4);
    let file = fake.reader();
    assert_eq!(file.size(), 9 * MIB + 123);
    for (offset, length, given) in [
        (0, 10, 10),
        (5 * MIB + 17, 300_000, 300_000),
        (MIB - 1, 2, 2),
        // Never more than one answer holds, nor past the end.
        (2 * MIB, 5 * MIB, MAX_READ),
        (9 * MIB + 100, 1000, 23),
    ] {
        assert_eq!(
            file.read(offset, length).await.unwrap(),
            fake.at(offset, given)
        );
    }
    for (offset, length) in [(9 * MIB + 123, 1), (u64::MAX, 1), (0, 0)] {
        assert_eq!(file.read(offset, length).await, Err(StreamError::Range));
    }
}

#[tokio::test]
async fn reading_on_goes_with_one_download_and_a_seek_moves_it() {
    let fake = Fake::new(40 * MIB, 4);
    let file = fake.reader();
    for n in 0..10 {
        file.read(n * MIB, MIB).await.unwrap();
    }
    assert_eq!(fake.aims(), [0]);
    // Far ahead: the download moves there. Back where bytes already are, not.
    file.read(30 * MIB, MIB).await.unwrap();
    file.read(3 * MIB, MIB).await.unwrap();
    assert_eq!(fake.aims(), [0, 30 * MIB]);
    // A gap behind the download needs it back.
    let gap = fake.aims()[1] - 5 * MIB;
    file.read(gap, 1000).await.unwrap();
    assert_eq!(fake.aims().last(), Some(&gap));
}

#[tokio::test]
async fn the_newest_read_decides_and_the_older_ones_are_still_answered() {
    let fake = Fake::new(60 * MIB, 1);
    let file = fake.reader();
    let reads: Vec<_> = [50, 10, 40, 20, 30]
        .into_iter()
        .map(|at| {
            let (file, fake) = (file.clone(), fake.clone());
            tokio::spawn(async move {
                let bytes = file.read(at * MIB, MIB).await.unwrap();
                assert_eq!(bytes, fake.at(at * MIB, MIB));
                at
            })
        })
        .collect();
    for read in reads {
        read.await.unwrap();
    }
    // The last asked was served without being overtaken, then each other
    // was aimed at once more, the newest first.
    let aims = fake.aims();
    let last = aims.iter().position(|at| *at == 30 * MIB).unwrap();
    assert_eq!(
        aims[last..],
        [30, 20, 40, 10, 50].map(|at| at * MIB),
        "{aims:?}"
    );
}

#[tokio::test]
async fn dropped_reads_leave_the_download_to_the_others() {
    let fake = Fake::new(60 * MIB, 1);
    let file = fake.reader();
    let first = {
        let file = file.clone();
        tokio::spawn(async move { file.read(5 * MIB, MIB).await })
    };
    // A burst of seeks, each given up at once.
    for n in 0..30 {
        let read = file.read((n + 20) * MIB, MIB);
        let _ = tokio::time::timeout(Duration::from_millis(3), read).await;
    }
    assert_eq!(first.await.unwrap().unwrap(), fake.at(5 * MIB, MIB));
    assert!(file.waiting.lock().unwrap().reads.is_empty());
}

#[tokio::test]
async fn a_download_given_up_is_asked_again() {
    let fake = Fake::new(20 * MIB, 1);
    let file = fake.reader();
    file.read(0, 1000).await.unwrap();
    // The connection fails: TDLib stops, and forgets the range.
    fake.state.lock().unwrap().at = None;
    assert_eq!(file.read(MIB, MIB).await.unwrap(), fake.at(MIB, MIB));
    assert_eq!(fake.aims().len(), 2);
}

#[tokio::test]
async fn a_busy_adapter_is_asked_again_and_wrong_bytes_are_refused() {
    let fake = Fake::new(4 * MIB, 4);
    let file = fake.reader();
    fake.state.lock().unwrap().busy = 15;
    assert_eq!(file.read(MIB, 5000).await.unwrap(), fake.at(MIB, 5000));
    fake.state.lock().unwrap().short = true;
    assert_eq!(file.read(MIB, 5000).await, Err(StreamError::Mismatch));
}

#[tokio::test]
async fn no_read_waits_for_ever() {
    let fake = Fake::new(4 * MIB, 4);
    fake.stuck.store(true, Ordering::Relaxed);
    let mut file = fake.reader();
    Arc::get_mut(&mut file).unwrap().timing.limit = Duration::from_millis(100);
    assert_eq!(file.read(0, 1000).await, Err(StreamError::Timeout));
    // Afterwards the same reader goes on.
    fake.stuck.store(false, Ordering::Relaxed);
    file.read(0, 1000).await.unwrap();
}

#[tokio::test]
async fn revoking_ends_the_reads_under_way_and_refuses_new_ones() {
    let fake = Fake::new(4 * MIB, 4);
    fake.stuck.store(true, Ordering::Relaxed);
    let file = fake.reader();
    let waiting = {
        let file = file.clone();
        tokio::spawn(async move { file.read(0, 1000).await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    file.revoke();
    assert_eq!(waiting.await.unwrap(), Err(StreamError::Revoked));
    fake.stuck.store(false, Ordering::Relaxed);
    assert_eq!(file.read(0, 1000).await, Err(StreamError::Revoked));
}

#[tokio::test]
async fn a_forgotten_read_does_not_pull_a_playing_download_back() {
    let fake = Fake::new(60 * MIB, 2);
    let mut file = fake.reader();
    // Far longer than the pauses below, also on a PC busy with other tests.
    let timing = &mut Arc::get_mut(&mut file).unwrap().timing;
    (timing.quiet, timing.limit) = (Duration::from_secs(3), Duration::from_secs(30));
    let forgotten = {
        let file = file.clone();
        tokio::spawn(async move { file.read(50 * MIB, MIB).await })
    };
    tokio::time::sleep(Duration::from_millis(3)).await;
    // The player reads on, with a pause between one read and the next.
    for n in 0..12 {
        file.read(n * MIB, MIB).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let playing = fake.aims();
    assert_eq!(playing.last(), Some(&0), "{playing:?}");
    // Once the player stops, it gets its turn.
    assert_eq!(forgotten.await.unwrap().unwrap(), fake.at(50 * MIB, MIB));
}

#[tokio::test]
async fn a_download_that_always_fails_ends_soon() {
    let fake = Fake::new(4 * MIB, 4);
    fake.state.lock().unwrap().refused = true;
    let file = fake.reader();
    let started = Instant::now();
    assert_eq!(file.read(0, 1000).await, Err(StreamError::Unavailable));
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[tokio::test]
async fn the_whole_file_is_compared_with_the_archive() {
    let fake = Fake::new(3 * MIB + 5, 4);
    let right = Hash256::from_bytes(Sha256::digest(&*fake.bytes).into());
    let file = fake.reader();
    file.read(2 * MIB, 1000).await.unwrap();
    while !file.check(0, right).await.unwrap() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    file.read(0, 1000).await.unwrap();
    // Other bytes of the same size: what follows is not shown.
    let wrong = Hash256::from_bytes([7; 32]);
    assert_eq!(file.check(0, wrong).await, Err(StreamError::Mismatch));
    assert_eq!(file.read(0, 1000).await, Err(StreamError::Mismatch));
    file.revoke();
    assert_eq!(file.read(0, 1000).await, Err(StreamError::Mismatch));
}

/// Reads all of it from `offset`, as a player does: each answer may be short.
async fn read_on(file: &StreamFile<Shelf>, mut offset: u64) -> Vec<u8> {
    let mut all = Vec::new();
    while offset < file.size() {
        let some = file.read(offset, MIB / 2).await.unwrap();
        offset += some.len() as u64;
        all.extend(some);
    }
    all
}

#[tokio::test]
async fn a_file_in_parts_reads_as_one_sealed_or_not() {
    for key in [None, Some(Arc::new(ArchiveKey::generate()))] {
        // One part ends at the edge of a chunk, one inside, one is tiny.
        let sizes = [3 * MIB, 2 * MIB + 77, 5, 4 * MIB + 1];
        let (shelf, file) = Shelf::new(&sizes, 8, key);
        assert_eq!(file.size(), sizes.iter().sum::<u64>());
        assert_eq!(read_on(&file, 0).await, shelf.at(0, file.size()));
        // Seeks around the edges, back too.
        let edge = 5 * MIB + 77;
        for offset in [
            edge - 1,
            edge,
            edge + 4,
            edge + 5,
            3 * MIB,
            3 * MIB - 1,
            65_536,
            0,
        ] {
            let some = file.read(offset, 1000).await.unwrap();
            assert!(!some.is_empty());
            assert_eq!(some, shelf.at(offset, some.len() as u64), "at {offset}");
        }
        assert_eq!(file.read(file.size(), 1).await, Err(StreamError::Range));
    }
}

#[tokio::test]
async fn a_seek_into_another_part_leaves_the_one_before() {
    let (shelf, file) = Shelf::new(&[80 * MIB, 80 * MIB], 1, None);
    file.read(0, MIB).await.unwrap();
    file.read(100 * MIB, MIB).await.unwrap();
    assert!(!shelf.documents[0].coming());
    assert_eq!(shelf.aims(1), [20 * MIB]);
    // And back, where bytes are missing.
    file.read(30 * MIB, MIB).await.unwrap();
    assert!(!shelf.documents[1].coming());
    assert_eq!(shelf.aims(0), [0, 30 * MIB]);
}

#[tokio::test]
async fn the_next_part_is_begun_before_it_is_needed() {
    let (shelf, file) = Shelf::new(&[40 * MIB, 40 * MIB], 64, None);
    file.read(0, MIB).await.unwrap();
    assert_eq!(shelf.aims(1), [0; 0], "still far");
    file.read(38 * MIB, MIB).await.unwrap();
    // The rest of the first part comes before the next.
    while !file
        .read(39 * MIB, MIB)
        .await
        .is_ok_and(|_| !shelf.aims(1).is_empty())
    {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(shelf.aims(1), [0]);
}

#[tokio::test]
async fn a_seek_into_a_sealed_part_finds_its_header_there() {
    let key = Some(Arc::new(ArchiveKey::generate()));
    let (shelf, file) = Shelf::new(&[3 * MIB, 40 * MIB], 1, key);
    let company = {
        let (file, hashes) = (file.clone(), shelf.hashes());
        tokio::spawn(async move { file.accompany(&hashes, |_| false).await })
    };
    file.read(0, MIB).await.unwrap();
    let some = file.read(30 * MIB, MIB).await.unwrap();
    assert_eq!(some, shelf.at(30 * MIB, MIB));
    assert_eq!(shelf.documents[1].state.lock().unwrap().heads, 1);
    assert!(
        shelf.aims(1).iter().all(|at| *at > 20 * MIB),
        "{:?}",
        shelf.aims(1)
    );
    company.abort();
}

#[tokio::test]
async fn a_damaged_sealed_document_is_refused_at_once() {
    let key = Arc::new(ArchiveKey::generate());
    let mut sealed = key.seal(&vec![5; 4 * MIB as usize]);
    let layout = SealedLayout::new(4 * MIB, sealed.len() as u64).unwrap();
    sealed[3 * MIB as usize] ^= 1;
    let fake = Fake::holding(sealed, 8);
    let piece = Piece::sealed(7, layout, key);
    let mut file = StreamFile::new(fake, vec![piece]);
    file.timing = QUICK;
    file.read(0, MIB).await.unwrap();
    assert_eq!(
        file.read(3 * MIB - 2000, 1000).await,
        Err(StreamError::Mismatch)
    );
}

#[tokio::test]
async fn a_part_somebody_waits_for_is_finished_when_the_player_rests() {
    let (shelf, file) = Shelf::new(&[8 * MIB, 8 * MIB, 8 * MIB], 4, None);
    file.read(0, 1000).await.unwrap();
    file.read(12 * MIB, 1000).await.unwrap();
    let hashes = shelf.hashes();
    let company = {
        let file = file.clone();
        tokio::spawn(async move { file.accompany(&hashes, |index| index == 0).await })
    };
    let complete = |id: usize| {
        let state = shelf.documents[id].state.lock().unwrap();
        state.held.iter().all(|held| *held)
    };
    let started = Instant::now();
    while !complete(0) {
        assert!(started.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(complete(1), "what the player was reading came first");
    // The last, which nobody asked for, stays where it is.
    assert!(shelf.aims(2).is_empty() && !company.is_finished());
    company.abort();
}

#[tokio::test]
async fn a_part_given_up_stops_unless_the_player_needs_it() {
    let (shelf, file) = Shelf::new(&[8 * MIB, 8 * MIB, 8 * MIB], 0, None);
    let coming = |id: usize| shelf.documents[id].coming();
    let begin = |id: usize| shelf.documents[id].state.lock().unwrap().at = Some(0);
    // Begun by the queue before the player opened, and nothing read yet.
    begin(0);
    assert_eq!(file.give_up(0, 0).await, Ok(true));
    assert!(!coming(0));
    // The same, once the player had gone on with it for the queue.
    file.aim(|| true, 0, 0, true).await.unwrap();
    assert_eq!(file.give_up(0, 0).await, Ok(true));
    assert!(!coming(0));
    // Begun by the queue while the player reads elsewhere, all there already.
    shelf.documents[0].state.lock().unwrap().held.fill(true);
    file.read(0, 1000).await.unwrap();
    begin(2);
    assert_eq!(file.give_up(2, 2).await, Ok(true));
    assert!(!coming(2) && file.pieces[2].touched.load(Ordering::Relaxed));
    // Being filled for the queue, far from what the player reads.
    file.aim(|| true, 2, 0, true).await.unwrap();
    assert!(coming(2));
    assert_eq!(file.give_up(2, 2).await, Ok(true));
    assert!(!coming(2));
    // The next one may have been begun for the player: it goes on.
    file.aim(|| true, 1, 0, true).await.unwrap();
    assert_eq!(file.give_up(1, 1).await, Ok(false));
    assert!(coming(1));
    // What was given up still comes when the player gets there.
    shelf.documents[2].state.lock().unwrap().speed = 4;
    let some = file.read(16 * MIB, 1000).await.unwrap();
    assert_eq!(some, shelf.at(16 * MIB, 1000));
    assert_eq!(file.give_up(2, 2).await, Ok(false));
}

#[tokio::test]
async fn failures_and_parts_already_there_do_not_stop_what_goes_on_beside() {
    let (shelf, file) = Shelf::new(&[MIB, 4 * MIB, 4 * MIB], 4, None);
    // Complete, and nobody reads it; then errors from every document.
    shelf.documents[0].state.lock().unwrap().held.fill(true);
    for one in &shelf.documents {
        one.state.lock().unwrap().failing = 3;
    }
    let mut hashes = shelf.hashes();
    hashes[2] = Hash256::from_bytes([7; 32]);
    let company = {
        let file = file.clone();
        tokio::spawn(async move { file.accompany(&hashes, |_| true).await })
    };
    let done = tokio::time::timeout(Duration::from_secs(10), company).await;
    assert!(done.is_ok(), "the wrong bytes of the last were never found");
    assert_eq!(file.ended(), Some(StreamError::Mismatch));
    assert!(
        shelf.documents[1]
            .state
            .lock()
            .unwrap()
            .held
            .iter()
            .all(|held| *held)
    );
}
