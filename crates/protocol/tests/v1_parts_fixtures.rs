//! Byte-level fixtures of files in parts (#87), an extension of protocol v1.
//!
//! `tests/fixtures/protocol/v1-parts` holds a small synthetic history: a
//! bootstrap, one `file_create_parts` whose blob is split into three parts
//! (the size of a 4.5 GiB file in parts of 1900 MiB), a one-part checkpoint
//! of the state after it with its `blob_part` records, and then a
//! `file_version_add_parts` with a second blob in two parts. The v1 fixtures
//! next to it stay as they are: archives without parts keep their exact
//! bytes, and files in parts travel only under the `_parts` kinds.
//!
//! Regenerate deliberately with
//! `GRAMVAULT_REGENERATE_FIXTURES=1 cargo test -p gramvault-protocol`.

use gramvault_protocol::checkpoint::*;
use gramvault_protocol::limits::CheckpointBudget;
use gramvault_protocol::scalars::*;
use gramvault_protocol::wire::*;
use gramvault_protocol::{Hash256, ProtocolError, sha256};
use serde_json::{Value, json};
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol/v1-parts")
}

fn id(role: u8, n: u64) -> WireId {
    WireId::parse(&format!("{role}{n:07x}-b000-4000-8000-{n:012x}")).unwrap()
}
const VAULT: u8 = 1;
const WRITER: u8 = 2;
const NODE: u8 = 3;
const VERSION: u8 = 4;
const BLOB: u8 = 5;
const EVENT: u8 = 6;
const OPERATION: u8 = 7;
const CHECKPOINT: u8 = 8;

fn int(value: u64) -> WireInt {
    WireInt::new(value).unwrap()
}
fn ts(second: u64) -> Timestamp {
    Timestamp::parse(&format!("2026-12-05T12:00:{second:02}Z")).unwrap()
}
const CHAT: i64 = -1001234567890;
fn remote(message: i64) -> RemoteLocator {
    RemoteLocator {
        chat_id: ChatId::new(CHAT).unwrap(),
        message_id: MessageId::new(message * 1_048_576).unwrap(),
    }
}

const MIB: u64 = 1 << 20;
const PART: u64 = 1900 * MIB;
const LAST: u64 = 808 * MIB;
const WHOLE: u64 = 2 * PART + LAST;

struct History {
    bootstrap: ValidatedBootstrap,
    event: ValidatedEvent,
    part: Vec<u8>,
    root: ValidatedCheckpointRoot,
    /// After the checkpoint: a second version of the same file, in parts.
    version_event: ValidatedEvent,
}

/// Parts of the given sizes, in documents numbered from `first_message`.
fn parts_of(sizes: &[u64], first_message: i64, label: &str) -> Vec<BlobPart> {
    sizes
        .iter()
        .enumerate()
        .map(|(index, &size)| BlobPart {
            size: int(size),
            sha256: sha256(format!("{label} {}", index + 1).as_bytes()),
            stored: None,
            remote: remote(first_message + index as i64),
        })
        .collect()
}

fn parts() -> Vec<BlobPart> {
    parts_of(&[PART, PART, LAST], 1, "part")
}

fn history() -> History {
    let (vault, writer, root_node, film) = (id(VAULT, 1), id(WRITER, 1), id(NODE, 1), id(NODE, 2));
    let blob = id(BLOB, 1);
    let bootstrap = Bootstrap::new(vault, root_node, writer, ts(0))
        .encode()
        .unwrap();
    let whole_hash = sha256(b"synthetic film bytes");
    let event = Event {
        vault_id: vault,
        writer_id: writer,
        seq: int(1),
        event_id: id(EVENT, 1),
        operation_id: id(OPERATION, 1),
        prev_event_hash: bootstrap.genesis_hash,
        created_at: ts(1),
        mutation: Mutation::FileCreate(FileCreate {
            node_id: film,
            parent_id: root_node,
            name: WireName::parse("film.mkv").unwrap(),
            version_id: id(VERSION, 1),
            blob: BlobRef::NewParts(NewPartsBlob {
                blob_id: blob,
                size: int(WHOLE),
                sha256: whole_hash,
                parts: parts(),
            }),
        }),
    }
    .encode()
    .unwrap();
    let event_remote = remote(10);

    let checkpoint_id = id(CHECKPOINT, 1);
    let mut nodes = vec![
        NodeRecord {
            node_id: root_node,
            parent_id: None,
            kind: NodeKind::Dir,
            name: None,
            revision: int(1),
            current_version_id: None,
            deleted_at: None,
        },
        NodeRecord {
            node_id: film,
            parent_id: Some(root_node),
            kind: NodeKind::File,
            name: Some(WireName::parse("film.mkv").unwrap()),
            revision: int(1),
            current_version_id: Some(id(VERSION, 1)),
            deleted_at: None,
        },
    ];
    nodes.sort_by_key(|n| n.node_id);
    let records = nodes
        .into_iter()
        .map(Record::Node)
        .chain([Record::Blob(BlobRecord {
            blob_id: blob,
            size: int(WHOLE),
            sha256: whole_hash,
            stored_size: None,
            stored_sha256: None,
        })])
        .chain([Record::Version(VersionRecord {
            version_id: id(VERSION, 1),
            node_id: film,
            blob_id: blob,
            created_at: ts(1),
        })])
        .chain(parts().into_iter().enumerate().map(|(index, part)| {
            Record::BlobPart(BlobPartRecord {
                blob_id: blob,
                index: int(index as u64 + 1),
                size: part.size,
                sha256: part.sha256,
                stored_size: None,
                stored_sha256: None,
                remote: part.remote,
            })
        }))
        .chain([Record::AppliedEvent(AppliedEventRecord {
            seq: int(1),
            event_id: event.event.event_id,
            operation_id: event.event.operation_id,
            event_hash: event.event_hash,
            prev_event_hash: bootstrap.genesis_hash,
            remote: event_remote,
        })]);
    let mut part = PartHeader {
        checkpoint_version: 1,
        vault_id: vault,
        checkpoint_id,
        part: int(0),
    }
    .encode_line();
    for record in records {
        part.extend(record.encode_line());
    }
    let b = &bootstrap.bootstrap;
    let root = CheckpointRoot {
        protocol_version: 1,
        checkpoint_version: 1,
        normalization_version: 1,
        vault_id: b.vault_id,
        root_node_id: b.root_node_id,
        writer_id: b.writer_id,
        checkpoint_id,
        created_at: ts(30),
        seq: int(1),
        head_hash: event.event_hash,
        genesis_hash: bootstrap.genesis_hash,
        counts: Counts {
            nodes: int(2),
            blobs: int(1),
            versions: int(1),
            remote_objects: int(0),
            blob_parts: int(3),
            applied_events: int(1),
        },
        parts: vec![PartRef {
            index: int(0),
            size: int(part.len() as u64),
            sha256: sha256(&part),
            remote: remote(20),
        }],
    }
    .encode()
    .unwrap();
    let version_event = Event {
        vault_id: vault,
        writer_id: writer,
        seq: int(2),
        event_id: id(EVENT, 2),
        operation_id: id(OPERATION, 2),
        prev_event_hash: event.event_hash,
        created_at: ts(40),
        mutation: Mutation::FileVersionAdd(FileVersionAdd {
            node_id: film,
            expected_revision: int(1),
            version_id: id(VERSION, 2),
            blob: BlobRef::NewParts(NewPartsBlob {
                blob_id: id(BLOB, 2),
                size: int(PART + LAST),
                sha256: sha256(b"synthetic film bytes, second cut"),
                parts: parts_of(&[PART, LAST], 4, "second cut part"),
            }),
        }),
    }
    .encode()
    .unwrap();
    History {
        bootstrap,
        event,
        part,
        root,
        version_event,
    }
}

fn valid_files(history: &History) -> Vec<(String, &'static str, Vec<u8>)> {
    vec![
        (
            "valid/bootstrap.json".to_owned(),
            "bootstrap",
            history.bootstrap.bytes.clone(),
        ),
        (
            "valid/event-01-file_create_parts.json".to_owned(),
            "event",
            history.event.bytes.clone(),
        ),
        (
            "valid/checkpoint-part-0.jsonl".to_owned(),
            "checkpoint_part",
            history.part.clone(),
        ),
        (
            "valid/checkpoint-root.json".to_owned(),
            "checkpoint_root",
            history.root.bytes.clone(),
        ),
        (
            "valid/event-02-file_version_add_parts.json".to_owned(),
            "event",
            history.version_event.bytes.clone(),
        ),
    ]
}

fn replace_once(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
    let text = std::str::from_utf8(bytes).unwrap();
    assert_eq!(
        text.matches(from).count(),
        1,
        "pattern {from:?} must be unique"
    );
    text.replacen(from, to, 1).into_bytes()
}

/// (file, parser, expected error code, bytes)
fn invalid_files(history: &History) -> Vec<(String, &'static str, &'static str, Vec<u8>)> {
    let event = &history.event.bytes;
    // The event with only the first `keep` parts and the whole size given.
    let with_parts = |keep: usize, size: u64| {
        let mut value: Value = serde_json::from_slice(event).unwrap();
        let blob = &mut value["payload"]["blob"]["new_parts"];
        blob["parts"] = Value::Array(blob["parts"].as_array().unwrap()[..keep].to_vec());
        blob["size"] = json!(size);
        serde_json::to_vec(&value).unwrap()
    };
    let first_message = remote(1).message_id.get().to_string();
    let second_message = remote(2).message_id.get().to_string();
    // The kind says a file in parts while the blob is an existing one.
    let without_parts = {
        let mut value: Value = serde_json::from_slice(event).unwrap();
        value["payload"]["blob"] = json!({"existing": {"blob_id": id(BLOB, 9).to_string()}});
        serde_json::to_vec(&value).unwrap()
    };
    let cases: Vec<(&str, &str, &str, Vec<u8>)> = vec![
        (
            "event-parts-under-file_create",
            "event",
            "invalid_field",
            replace_once(
                event,
                r#""kind":"file_create_parts""#,
                r#""kind":"file_create""#,
            ),
        ),
        (
            "event-parts-under-file_version_add",
            "event",
            "invalid_field",
            replace_once(
                &history.version_event.bytes,
                r#""kind":"file_version_add_parts""#,
                r#""kind":"file_version_add""#,
            ),
        ),
        (
            "event-file_create_parts-without-parts",
            "event",
            "invalid_field",
            without_parts,
        ),
        (
            "event-parts-only-one",
            "event",
            "invalid_field",
            with_parts(1, PART),
        ),
        (
            "event-parts-empty",
            "event",
            "invalid_field",
            with_parts(0, 0),
        ),
        (
            "event-parts-sizes-do-not-add-up",
            "event",
            "invalid_field",
            replace_once(
                event,
                &format!(r#""size":{WHOLE}"#),
                &format!(r#""size":{}"#, WHOLE + 1),
            ),
        ),
        (
            "event-parts-same-document-twice",
            "event",
            "identity_collision",
            replace_once(
                event,
                &format!(r#""message_id":"{second_message}""#),
                &format!(r#""message_id":"{first_message}""#),
            ),
        ),
        (
            "event-parts-empty-part",
            "event",
            "invalid_field",
            replace_once(
                &replace_once(event, &format!(r#""size":{LAST}"#), r#""size":0"#),
                &format!(r#""size":{WHOLE}"#),
                &format!(r#""size":{}"#, 2 * PART),
            ),
        ),
        (
            "event-parts-part-over-4000-mib",
            "event",
            "invalid_field",
            replace_once(
                &replace_once(
                    event,
                    &format!(r#""size":{LAST}"#),
                    &format!(r#""size":{}"#, 4001 * MIB),
                ),
                &format!(r#""size":{WHOLE}"#),
                &format!(r#""size":{}"#, 2 * PART + 4001 * MIB),
            ),
        ),
        (
            "event-parts-unknown-field",
            "event",
            "schema",
            replace_once(event, r#""parts":["#, r#""index":1,"parts":["#),
        ),
        (
            "event-parts-and-remote",
            "event",
            "schema",
            replace_once(
                event,
                r#""parts":["#,
                &format!(
                    r#""remote":{{"chat_id":"{CHAT}","message_id":"{first_message}"}},"parts":["#
                ),
            ),
        ),
        (
            "checkpoint-root-blob-parts-not-integer",
            "checkpoint_root",
            "non_integer_number",
            replace_once(
                &history.root.bytes,
                r#""blob_parts":3"#,
                r#""blob_parts":3.0"#,
            ),
        ),
    ];
    cases
        .into_iter()
        .map(|(file, parser, code, bytes)| (format!("invalid/{file}.json"), parser, code, bytes))
        .collect()
}

fn parse_with(parser: &str, bytes: &[u8]) -> Result<(), ProtocolError> {
    match parser {
        "bootstrap" => ValidatedBootstrap::parse(bytes).map(drop),
        "event" => ValidatedEvent::parse(bytes).map(drop),
        "checkpoint_root" => ValidatedCheckpointRoot::parse(bytes).map(drop),
        other => panic!("no parser {other}"),
    }
}

fn manifest(history: &History) -> Vec<u8> {
    let valid: Vec<Value> = valid_files(history)
        .iter()
        .map(|(file, kind, bytes)| json!({"file": file, "type": kind, "sha256": sha256(bytes).to_string()}))
        .collect();
    let invalid: Vec<Value> = invalid_files(history)
        .iter()
        .map(|(file, kind, code, _)| json!({"file": file, "type": kind, "error": code}))
        .collect();
    let mut bytes = serde_json::to_vec_pretty(&json!({
        "protocol_version": 1,
        "note": "Synthetic data: files in parts (#87). Generated by crates/protocol/tests/v1_parts_fixtures.rs; bytes are frozen.",
        "valid": valid,
        "invalid": invalid,
    }))
    .unwrap();
    bytes.push(b'\n');
    bytes
}

#[test]
fn parts_fixtures_are_frozen_byte_for_byte() {
    let history = history();
    let mut files: Vec<(String, Vec<u8>)> = valid_files(&history)
        .into_iter()
        .map(|(file, _, bytes)| (file, bytes))
        .collect();
    files.extend(
        invalid_files(&history)
            .into_iter()
            .map(|(file, _, _, bytes)| (file, bytes)),
    );
    files.push(("manifest.json".to_owned(), manifest(&history)));
    let regenerate = std::env::var_os("GRAMVAULT_REGENERATE_FIXTURES").is_some();
    for (file, bytes) in files {
        let path = dir().join(&file);
        if regenerate {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &bytes).unwrap();
        }
        let on_disk = std::fs::read(&path).unwrap_or_else(|_| panic!("missing fixture {file}"));
        assert!(
            on_disk == bytes,
            "fixture {file} differs from producer output"
        );
    }
}

#[test]
fn parts_manifest_outcomes_hold_for_every_file_on_disk() {
    let text = std::fs::read(dir().join("manifest.json")).unwrap();
    let manifest: Value = serde_json::from_slice(&text).unwrap();
    for entry in manifest["valid"].as_array().unwrap() {
        let bytes = std::fs::read(dir().join(entry["file"].as_str().unwrap())).unwrap();
        assert_eq!(sha256(&bytes).to_string(), entry["sha256"]);
        let kind = entry["type"].as_str().unwrap();
        if kind != "checkpoint_part" {
            parse_with(kind, &bytes).unwrap();
        }
    }
    for entry in manifest["invalid"].as_array().unwrap() {
        let file = entry["file"].as_str().unwrap();
        let bytes = std::fs::read(dir().join(file)).unwrap();
        let error = parse_with(entry["type"].as_str().unwrap(), &bytes).unwrap_err();
        assert_eq!(error.code(), entry["error"], "{file}: {error}");
    }
}

#[test]
fn a_file_in_parts_round_trips_and_binds_to_the_vault() {
    let history = history();
    let parsed = ValidatedEvent::parse(&history.event.bytes).unwrap();
    assert_eq!(parsed, history.event);
    parsed.check_vault(&history.bootstrap.bootstrap).unwrap();
    let Mutation::FileCreate(FileCreate {
        blob: BlobRef::NewParts(blob),
        ..
    }) = &parsed.event.mutation
    else {
        panic!("not a file in parts");
    };
    assert_eq!(blob.parts.len(), 3);
    assert_eq!(
        blob.parts.iter().map(|part| part.size.get()).sum::<u64>(),
        blob.size.get()
    );
    let text = String::from_utf8(history.event.bytes.clone()).unwrap();
    assert!(text.contains(r#""kind":"file_create_parts""#));
    assert!(text.contains(r#""blob":{"new_parts":{"blob_id":"#));

    // The second version follows in the chain, under its own kind.
    let version = ValidatedEvent::parse(&history.version_event.bytes).unwrap();
    assert_eq!(version, history.version_event);
    version.check_vault(&history.bootstrap.bootstrap).unwrap();
    assert_eq!(version.event.prev_event_hash, parsed.event_hash);
    assert_eq!(version.event.mutation.kind(), "file_version_add_parts");
}

#[test]
fn a_checkpoint_with_parts_assembles_and_one_without_keeps_its_bytes() {
    let history = history();
    let mut assembler =
        CheckpointAssembler::new(&history.root, &CheckpointBudget::default()).unwrap();
    let mut reader = assembler.begin_part(history.part.as_slice()).unwrap();
    let mut parts = 0;
    while let Some(record) = reader.next_record().unwrap() {
        if matches!(record, Record::BlobPart(_)) {
            parts += 1;
        }
        assembler.observe(&record).unwrap();
    }
    assembler.end_part(reader).unwrap();
    assembler.finish().unwrap();
    assert_eq!(parts, 3);

    // Without parts the count is not written at all, as before #87.
    let mut root = history.root.root.clone();
    root.counts.blob_parts = WireInt::ZERO;
    let text = String::from_utf8(serde_json::to_vec(&root).unwrap()).unwrap();
    assert!(!text.contains("blob_parts"));
}

#[test]
fn checkpoint_parts_out_of_order_or_miscounted_are_refused() {
    let history = history();
    // A root that counts two parts while three records follow.
    let mut root = history.root.root.clone();
    root.counts.blob_parts = int(2);
    let root = root.encode().unwrap();
    let mut assembler = CheckpointAssembler::new(&root, &CheckpointBudget::default()).unwrap();
    let mut reader = assembler.begin_part(history.part.as_slice()).unwrap();
    let mut outcome = Ok(());
    while let Some(record) = reader.next_record().unwrap() {
        outcome = assembler.observe(&record);
        if outcome.is_err() {
            break;
        }
    }
    assert!(matches!(
        outcome,
        Err(ProtocolError::CheckpointMismatch { .. })
    ));

    // Parts out of order (.002 before .001) break the record order (P3).
    let text = String::from_utf8(history.part.clone()).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    let first = lines
        .iter()
        .position(|line| line.starts_with(r#"{"blob_part""#))
        .unwrap();
    lines.swap(first, first + 1);
    let swapped = format!("{}\n", lines.join("\n")).into_bytes();
    assert_eq!(swapped.len(), history.part.len());
    let mut root = history.root.root.clone();
    root.parts[0].size = int(swapped.len() as u64);
    root.parts[0].sha256 = sha256(&swapped);
    let root = root.encode().unwrap();
    let mut assembler = CheckpointAssembler::new(&root, &CheckpointBudget::default()).unwrap();
    let mut reader = assembler.begin_part(swapped.as_slice()).unwrap();
    let mut outcome = Ok(());
    while let Some(record) = reader.next_record().unwrap() {
        outcome = assembler.observe(&record);
        if outcome.is_err() {
            break;
        }
    }
    assert!(outcome.is_err(), "parts out of order were accepted");

    // Index 0 is not a part: parts start at 1, like .001.
    let bad = Record::BlobPart(BlobPartRecord {
        blob_id: id(BLOB, 1),
        index: WireInt::ZERO,
        size: int(1),
        sha256: Hash256::from_bytes([0; 32]),
        stored_size: None,
        stored_sha256: None,
        remote: remote(1),
    });
    let mut assembler =
        CheckpointAssembler::new(&history.root, &CheckpointBudget::default()).unwrap();
    assert!(assembler.observe(&bad).is_err());
}
