//! Seeking inside an encrypted document (#117): what streaming would read.
use gramvault_protocol::crypto::{ArchiveKey, SealedLayout};
use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
};

const CHUNK: u64 = 64 * 1024;

/// A document as a remote source: records the ranges asked of it, and can
/// fail once, as a lost connection would.
struct Remote {
    bytes: Arc<Vec<u8>>,
    at: u64,
    reads: Arc<Mutex<Vec<(u64, u64)>>>,
    fail: Arc<Mutex<bool>>,
}

impl Read for Remote {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut *self.fail.lock().unwrap()) {
            return Err(io::Error::other("connection lost"));
        }
        let start = usize::try_from(self.at).unwrap().min(self.bytes.len());
        let count = buffer.len().min(self.bytes.len() - start);
        buffer[..count].copy_from_slice(&self.bytes[start..start + count]);
        self.reads.lock().unwrap().push((self.at, count as u64));
        self.at += count as u64;
        Ok(count)
    }
}

impl Seek for Remote {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let length = self.bytes.len() as u64;
        self.at = match to {
            SeekFrom::Start(at) => at,
            SeekFrom::End(by) => length
                .checked_add_signed(by)
                .ok_or(io::ErrorKind::InvalidInput)?,
            SeekFrom::Current(by) => self
                .at
                .checked_add_signed(by)
                .ok_or(io::ErrorKind::InvalidInput)?,
        };
        Ok(self.at)
    }
}

struct Bed {
    key: ArchiveKey,
    plain: Vec<u8>,
    sealed: Arc<Vec<u8>>,
    reads: Arc<Mutex<Vec<(u64, u64)>>>,
    fail: Arc<Mutex<bool>>,
}

impl Bed {
    fn new(length: usize) -> Self {
        let key = ArchiveKey::generate();
        let plain: Vec<u8> = (0..length).map(|n| (n * 31 + n / 251) as u8).collect();
        let sealed = Arc::new(key.seal(&plain));
        Self {
            key,
            plain,
            sealed,
            reads: Arc::default(),
            fail: Arc::default(),
        }
    }

    fn remote(&self, bytes: Arc<Vec<u8>>) -> Remote {
        Remote {
            bytes,
            at: 0,
            reads: Arc::clone(&self.reads),
            fail: Arc::clone(&self.fail),
        }
    }

    fn fetched(&self) -> u64 {
        self.reads.lock().unwrap().drain(..).map(|(_, n)| n).sum()
    }
}

#[test]
fn any_range_reads_only_the_chunks_around_it() {
    let bed = Bed::new(5 * 1024 * 1024 + 123);
    let mut reader = bed.key.open_stream(bed.remote(bed.sealed.clone())).unwrap();
    let header = bed.fetched();
    let length = bed.plain.len() as u64;
    // Chunk edges, the end, and places all over.
    let mut places = vec![
        0,
        1,
        CHUNK - 1,
        CHUNK,
        CHUNK + 1,
        7 * CHUNK,
        length - 1,
        length - CHUNK,
    ];
    let mut seed = 7_u64;
    for _ in 0..200 {
        seed = seed * 48_271 % 2_147_483_647;
        places.push(seed % length);
    }
    let mut first_seek = None;
    let mut most = 0;
    for at in places {
        reader.seek(SeekFrom::Start(at)).unwrap();
        let mut got = vec![0; usize::try_from(1000.min(length - at)).unwrap()];
        reader.read_exact(&mut got).unwrap();
        let from = usize::try_from(at).unwrap();
        assert_eq!(got, bed.plain[from..from + got.len()], "at {at}");
        let fetched = bed.fetched();
        if at == CHUNK - 1 {
            first_seek = Some(fetched);
        } else if first_seek.is_some() {
            most = most.max(fetched);
        }
    }
    // Never more than two chunks and their tags for a small read, but the
    // first seek away from the start also reads the last chunk.
    assert!(most <= 2 * (CHUNK + 16), "a later seek fetched {most}");
    println!("header {header} B, later seeks at most {most} B");
}

#[test]
fn a_shortened_document_is_an_error_and_not_an_end() {
    let bed = Bed::new(400_000);
    let cut = Arc::new(bed.sealed[..bed.sealed.len() - 70_000].to_vec());
    let mut reader = bed.key.open_stream(bed.remote(cut)).unwrap();
    let result = reader
        .seek(SeekFrom::Start(CHUNK * 2))
        .and_then(|_| reader.read_to_end(&mut Vec::new()));
    assert!(result.is_err());
}

#[test]
fn after_a_lost_connection_a_new_reader_carries_on() {
    let bed = Bed::new(400_000);
    let mut reader = bed.key.open_stream(bed.remote(bed.sealed.clone())).unwrap();
    let mut got = [0; 10];
    reader.read_exact(&mut got).unwrap();
    *bed.fail.lock().unwrap() = true;
    let lost = reader
        .seek(SeekFrom::Start(CHUNK * 3))
        .and_then(|_| reader.read_exact(&mut got));
    assert!(lost.is_err(), "a failed read must not look like success");
    let mut reader = bed.key.open_stream(bed.remote(bed.sealed.clone())).unwrap();
    reader.seek(SeekFrom::Start(CHUNK * 3)).unwrap();
    reader.read_exact(&mut got).unwrap();
    assert_eq!(got, bed.plain[3 * 65_536..][..10]);
}

#[test]
fn a_range_opens_from_the_header_and_its_chunks_alone() {
    let key = ArchiveKey::generate();
    for length in [
        1,
        1000,
        CHUNK - 1,
        CHUNK,
        CHUNK + 1,
        5 * CHUNK,
        5 * CHUNK + 77,
    ] {
        let plain: Vec<u8> = (0..length).map(|n| (n * 31 + n / 251) as u8).collect();
        let sealed = key.seal(&plain);
        let layout = SealedLayout::new(length, sealed.len() as u64).unwrap();
        let header = &sealed[..layout.header() as usize];
        for offset in [
            0,
            1,
            999,
            CHUNK - 1,
            CHUNK,
            CHUNK + 1,
            3 * CHUNK,
            4 * CHUNK,
            length - 1,
        ] {
            for count in [1, 1000, CHUNK, 3 * CHUNK, length] {
                if offset >= length {
                    continue;
                }
                let count = count.min(length - offset);
                let (start, size) = layout.chunks(offset, count);
                assert!(size <= count + 2 * (CHUNK + 16) + count / CHUNK * 16);
                let mut chunks = sealed[start as usize..(start + size) as usize].to_vec();
                assert_eq!(
                    key.open_range(&layout, header, &chunks, offset, count)
                        .unwrap(),
                    plain[offset as usize..(offset + count) as usize],
                    "{count} at {offset} of {length}"
                );
                // One bit of what it was given.
                let middle = chunks.len() / 2;
                chunks[middle] ^= 1;
                let damaged = key.open_range(&layout, header, &chunks, offset, count);
                assert!(size > CHUNK + 16 || damaged.is_err());
            }
        }
        assert!(key.open_range(&layout, header, &[], 0, 1).is_err());
        assert!(key.open_range(&layout, header, &sealed, length, 1).is_err());
        let other = ArchiveKey::generate();
        let (start, size) = layout.chunks(0, 1);
        let chunks = &sealed[start as usize..(start + size) as usize];
        assert!(other.open_range(&layout, header, chunks, 0, 1).is_err());
    }
    // Chunks of another place do not pass for those asked.
    let plain = vec![7; 4 * CHUNK as usize];
    let sealed = key.seal(&plain);
    let layout = SealedLayout::new(4 * CHUNK, sealed.len() as u64).unwrap();
    let header = &sealed[..layout.header() as usize];
    let (start, size) = layout.chunks(2 * CHUNK + 5, 10);
    let chunks = &sealed[start as usize..(start + size) as usize];
    assert!(key.open_range(&layout, header, chunks, 5, 10).is_err());
}

#[test]
fn sizes_no_age_file_has_give_no_layout() {
    for (plain, stored) in [(0, 2000), (100, 100), (100, 116), (100, 99), (100, 200_000)] {
        assert_eq!(SealedLayout::new(plain, stored), None, "{plain} {stored}");
    }
}
