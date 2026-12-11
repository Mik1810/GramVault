//! Bounded, seed-driven mutations of synthetic protocol fixtures.
use gramvault_protocol::{
    ProtocolError,
    checkpoint::{CheckpointAssembler, ValidatedCheckpointRoot},
    crypto::ArchiveKey,
    limits::{CheckpointBudget, MAX_CHECKPOINT_RECORD_BYTES, MAX_CONTROL_DOCUMENT_BYTES},
    scalars::WireInt,
    wire::ValidatedEvent,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Cursor,
    time::{Duration, Instant},
};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../tests/fixtures/protocol/", $name)).as_slice()
    };
}

const EVENT_V1: &[u8] = fixture!("v1-parts/valid/event-01-file_create_parts.json");
const EVENT_V2: &[u8] = fixture!("v2/event-02-file_create_parts.json");
const SEALED_EVENT: &[u8] = fixture!("v2/event-02-file_create_parts.age");
const EVENTS_V1: &[&[u8]] = &[
    EVENT_V1,
    fixture!("v1/valid/event-01-dir_create.json"),
    fixture!("v1/valid/event-04-node_rename.json"),
    fixture!("v1/valid/event-05-node_move.json"),
    fixture!("v1/valid/event-08-node_restore.json"),
];
const EVENTS_V2: &[(&[u8], &[u8])] = &[
    (EVENT_V2, SEALED_EVENT),
    (
        fixture!("v2/event-01-file_create.json"),
        fixture!("v2/event-01-file_create.age"),
    ),
];
const ROOT_V1: &[u8] = fixture!("v1/valid/checkpoint-root.json");
const PARTS_V1: [&[u8]; 2] = [
    fixture!("v1/valid/checkpoint-part-0.jsonl"),
    fixture!("v1/valid/checkpoint-part-1.jsonl"),
];
const ROOT_V2: &[u8] = fixture!("v2/checkpoint-root.json");
const SEALED_ROOT: &[u8] = fixture!("v2/checkpoint-root.age");
const PART_V2: &[u8] = fixture!("v2/checkpoint-part-0.jsonl");
const SEALED_PART: &[u8] = fixture!("v2/checkpoint-part-0.age");

fn fixture_key() -> ArchiveKey {
    ArchiveKey::from_recovery_key(std::str::from_utf8(fixture!("v2/identity.txt")).unwrap())
        .unwrap()
}

struct Generator(u64);

impl Generator {
    fn index(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 32) as usize) % bound
    }

    fn mutate(&mut self, source: &[u8]) -> Vec<u8> {
        let mut bytes = source.to_vec();
        let n = bytes.len();
        let start = self.index(n);
        match self.index(6) {
            0 => bytes.truncate(start),
            1 => bytes[start] ^= 1 << self.index(8),
            2 => {
                let end = start + 1 + self.index(n - start);
                bytes.drain(start..end);
            }
            3 => bytes.insert(start, self.index(256) as u8),
            4 => bytes.extend_from_within(start..start + 1 + self.index((n - start).min(32))),
            _ => bytes.extend_from_slice(b" \n"),
        }
        bytes
    }
}

#[derive(Debug, Default)]
struct Outcomes {
    accepted: usize,
    rejected: usize,
}

impl Outcomes {
    fn record<T>(&mut self, result: Result<T, ProtocolError>) {
        if result.is_ok() {
            self.accepted += 1;
        } else {
            self.rejected += 1;
        }
    }
}

#[derive(Debug, Default)]
struct Totals {
    events_v1: Outcomes,
    events_v2: Outcomes,
    roots_v1: Outcomes,
    roots_v2: Outcomes,
    checkpoints_v1: Outcomes,
    checkpoints_v2: Outcomes,
}

fn check_event(bytes: &[u8], key: Option<&ArchiveKey>) -> Result<(), ProtocolError> {
    let event = match key {
        Some(key) => ValidatedEvent::open(bytes, key),
        None => ValidatedEvent::parse(bytes),
    }?;
    assert_eq!(event.bytes, bytes);
    let expected: [u8; 32] = Sha256::digest(bytes).into();
    assert_eq!(*event.event_hash.as_bytes(), expected);
    Ok(())
}

fn check_root(bytes: &[u8], key: Option<&ArchiveKey>) -> Result<(), ProtocolError> {
    let root = match key {
        Some(key) => ValidatedCheckpointRoot::open(bytes, key),
        None => ValidatedCheckpointRoot::parse(bytes),
    }?;
    assert_eq!(root.bytes, bytes);
    let expected: [u8; 32] = Sha256::digest(bytes).into();
    assert_eq!(*root.root_hash.as_bytes(), expected);
    Ok(())
}

fn read_parts(
    root: &ValidatedCheckpointRoot,
    parts: &[&[u8]],
    key: Option<&ArchiveKey>,
) -> Result<CheckpointAssembler, ProtocolError> {
    let mut assembler = CheckpointAssembler::new(root, &CheckpointBudget::default())?;
    for &part in parts {
        let mut reader = match key {
            Some(key) => assembler.begin_sealed_part(part, key)?,
            None => assembler.begin_part(Cursor::new(part.to_vec()))?,
        };
        while let Some(record) = reader.next_record()? {
            assembler.observe(&record)?;
        }
        assembler.end_part(reader)?;
    }
    Ok(assembler)
}

struct Corpus {
    key: ArchiveKey,
    v1: ValidatedCheckpointRoot,
    v2: ValidatedCheckpointRoot,
}

impl Corpus {
    fn new() -> Self {
        let key = fixture_key();
        let v1 = ValidatedCheckpointRoot::parse(ROOT_V1).unwrap();
        let v2 = ValidatedCheckpointRoot::open(SEALED_ROOT, &key).unwrap();
        check_event(EVENT_V1, None).unwrap();
        check_event(SEALED_EVENT, Some(&key)).unwrap();
        read_parts(&v1, &PARTS_V1, None).unwrap().finish().unwrap();
        read_parts(&v2, &[SEALED_PART], Some(&key))
            .unwrap()
            .finish()
            .unwrap();
        Self { key, v1, v2 }
    }

    fn round(&self, random: &mut Generator, totals: &mut Totals) {
        let key = Some(&self.key);
        let event_v1 = EVENTS_V1[random.index(EVENTS_V1.len())];
        let (event_v2, sealed_event) = EVENTS_V2[random.index(EVENTS_V2.len())];
        totals
            .events_v1
            .record(check_event(&random.mutate(event_v1), None));
        totals
            .events_v2
            .record(check_event(&random.mutate(sealed_event), key));
        let sealed = self.key.seal(&random.mutate(event_v2));
        totals.events_v2.record(check_event(&sealed, key));
        totals
            .roots_v1
            .record(check_root(&random.mutate(ROOT_V1), None));
        totals
            .roots_v2
            .record(check_root(&random.mutate(SEALED_ROOT), key));
        let sealed = self.key.seal(&random.mutate(ROOT_V2));
        totals.roots_v2.record(check_root(&sealed, key));

        let index = random.index(PARTS_V1.len());
        let altered = random.mutate(PARTS_V1[index]);
        let mut parts = PARTS_V1;
        parts[index] = &altered;
        let unchanged_v1 = read_parts(&self.v1, &parts, None).and_then(CheckpointAssembler::finish);
        assert!(
            unchanged_v1.is_err(),
            "modified v1 part passed the original root"
        );
        totals.checkpoints_v1.record(unchanged_v1);
        let altered = random.mutate(SEALED_PART);
        let unchanged_v2 =
            read_parts(&self.v2, &[&altered], key).and_then(CheckpointAssembler::finish);
        assert!(
            unchanged_v2.is_err(),
            "modified v2 part passed the original root"
        );
        totals.checkpoints_v2.record(unchanged_v2);

        // Update each part reference so the modified JSONL reaches the
        // record and assembly checks, including under v2 encryption.
        let altered = random.mutate(PART_V2);
        let sealed = self.key.seal(&altered);
        totals.checkpoints_v2.record(
            with_part(&self.v2, 0, &sealed, key)
                .and_then(|root| read_parts(&root, &[&sealed], key))
                .and_then(CheckpointAssembler::finish),
        );
        totals.checkpoints_v1.record(
            with_part(&self.v1, index, parts[index], None)
                .and_then(|root| read_parts(&root, &parts, None))
                .and_then(CheckpointAssembler::finish),
        );
    }
}

fn with_part(
    root: &ValidatedCheckpointRoot,
    index: usize,
    part: &[u8],
    key: Option<&ArchiveKey>,
) -> Result<ValidatedCheckpointRoot, ProtocolError> {
    let mut changed = root.root.clone();
    changed.parts[index].size = WireInt::new(part.len() as u64).unwrap();
    changed.parts[index].sha256 = gramvault_protocol::sha256(part);
    match key {
        Some(key) => changed.seal(key),
        None => changed.encode(),
    }
}

fn remove_one_node(part: &[u8]) -> Vec<u8> {
    let mut lines: Vec<_> = part.split_inclusive(|&byte| byte == b'\n').collect();
    // Both fixtures start with the header, root node, then another node.
    let removed: Value = serde_json::from_slice(lines.remove(2)).unwrap();
    assert!(removed["node"]["parent_id"].is_string());
    lines.concat()
}

#[test]
fn malformed_events_and_inconsistent_checkpoints_are_rejected() {
    let corpus = Corpus::new();
    for (bytes, key) in [(EVENT_V1, None), (EVENT_V2, Some(&corpus.key))] {
        let mut spaced = bytes.to_vec();
        spaced.extend_from_slice(b" \n");
        let original: Value = serde_json::from_slice(bytes).unwrap();
        let mut missing = original.clone();
        missing.as_object_mut().unwrap().remove("event_id");
        let mut overflow = original.clone();
        overflow["seq"] = json!(i64::MAX as u64 + 1);
        let mut wrong_sum = original;
        wrong_sum["payload"]["blob"]["new_parts"]["size"] = json!(1);
        let mut duplicate = b"{\"seq\":1,".to_vec();
        duplicate.extend_from_slice(&bytes[1..]);
        let encode = |plain: Vec<u8>| match key {
            Some(key) => key.seal(&plain),
            None => plain,
        };
        check_event(&encode(spaced), key).unwrap();
        for invalid in [
            bytes[..bytes.len() / 2].to_vec(),
            duplicate,
            serde_json::to_vec(&missing).unwrap(),
            serde_json::to_vec(&overflow).unwrap(),
            serde_json::to_vec(&wrong_sum).unwrap(),
        ] {
            assert!(check_event(&encode(invalid), key).is_err());
        }
    }
    let key = Some(&corpus.key);
    let shorter_v1 = remove_one_node(PARTS_V1[0]);
    let v1 = with_part(&corpus.v1, 0, &shorter_v1, None).unwrap();
    let shorter_v2 = corpus.key.seal(&remove_one_node(PART_V2));
    let v2 = with_part(&corpus.v2, 0, &shorter_v2, key).unwrap();
    let parts_v1 = [&shorter_v1[..], PARTS_V1[1]];
    let parts_v2 = [&shorter_v2[..]];
    for (root, parts, key) in [
        (&v1, parts_v1.as_slice(), None),
        (&v2, parts_v2.as_slice(), key),
    ] {
        let result = read_parts(root, parts, key).unwrap().finish();
        assert!(
            matches!(
                result,
                Err(ProtocolError::CheckpointMismatch {
                    reason: "record counts differ from the root"
                })
            ),
            "{result:?}"
        );
    }
    assert!(
        read_parts(&corpus.v1, &PARTS_V1[..1], None)
            .unwrap()
            .finish()
            .is_err()
    );
    assert!(read_parts(&corpus.v1, &[PARTS_V1[1], PARTS_V1[0]], None).is_err());
    assert!(matches!(
        check_event(&vec![b' '; MAX_CONTROL_DOCUMENT_BYTES as usize + 1], None),
        Err(ProtocolError::TooLarge { .. })
    ));
    let line = vec![b' '; MAX_CHECKPOINT_RECORD_BYTES as usize + 1];
    let mut oversized = PARTS_V1[0].to_vec();
    oversized.extend(line);
    oversized.push(b'\n');
    let root = with_part(&corpus.v1, 0, &oversized, None).unwrap();
    assert!(matches!(
        read_parts(&root, &[&oversized, PARTS_V1[1]], None),
        Err(ProtocolError::PartFormat {
            reason: "record line exceeds 16 KiB"
        })
    ));
}

fn campaign(rounds: impl Iterator<Item = usize>, seed: u64) {
    let corpus = Corpus::new();
    let mut random = Generator(seed);
    let mut totals = Totals::default();
    let mut count = 0;
    for round in rounds {
        if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            corpus.round(&mut random, &mut totals);
        })) {
            eprintln!("protocol fixture mutations: seed={seed}, round={round}");
            std::panic::resume_unwind(panic);
        }
        count += 1;
    }
    println!("{count} rounds (10 checks each), seed={seed}: {totals:#?}");
}

#[test]
fn fixture_mutations_short() {
    campaign(0..16, 42);
}

/// Run with `cargo test --release -p gramvault-protocol --test document_fuzz fixture_mutations_timed -- --ignored --nocapture`.
#[test]
#[ignore = "time-bounded local campaign"]
fn fixture_mutations_timed() {
    let seconds = std::env::var("GRAMVAULT_PROTOCOL_FUZZ_SECONDS").map_or(30, |value| {
        value.parse::<u64>().expect("positive duration in seconds")
    });
    assert!(seconds > 0);
    let start = Instant::now();
    campaign(
        (0..).take_while(|_| start.elapsed() < Duration::from_secs(seconds)),
        20261210,
    );
}
