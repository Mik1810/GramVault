use super::*;
use base64_of::encode;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// Enough of an encoder for the answers of the simulated TDLib.
mod base64_of {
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
    short: bool,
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
        let bytes = (0..size).map(|n| (n * 31 % 251) as u8).collect();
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
        let mut file = StreamFile::new(self.clone(), 7, self.bytes.len() as u64);
        file.timing = Timing {
            look: Duration::from_millis(1),
            idle: Duration::from_millis(20),
            limit: Duration::from_secs(5),
            quiet: Duration::from_millis(5),
        };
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

impl Source for Fake {
    async fn ask(&self, request: Value) -> Result<Value, Error> {
        tokio::task::yield_now().await;
        let mut state = self.state.lock().unwrap();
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
            "downloadFile" => {
                assert_eq!(request["limit"], 0);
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
    Arc::get_mut(&mut file).unwrap().timing.quiet = Duration::from_millis(500);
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
    file.verify(right).await.unwrap();
    file.read(0, 1000).await.unwrap();
    // Other bytes of the same size: what follows is not shown.
    let wrong = Hash256::from_bytes([7; 32]);
    assert_eq!(file.verify(wrong).await, Err(StreamError::Mismatch));
    assert_eq!(file.read(0, 1000).await, Err(StreamError::Mismatch));
    file.revoke();
    assert_eq!(file.read(0, 1000).await, Err(StreamError::Mismatch));
}
