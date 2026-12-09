//! Byte-level fixtures of protocol v1.
//!
//! `tests/fixtures/protocol/v1` holds a coherent synthetic history: one
//! bootstrap, one event per mutation kind chained from genesis, and a
//! two-part checkpoint of the resulting state, plus a negative corpus with
//! the expected error code of each file in `manifest.json`.
//!
//! The files are frozen: this test fails if the producer would write
//! different bytes. Regenerate deliberately with
//! `GRAMVAULT_REGENERATE_FIXTURES=1 cargo test -p gramvault-protocol`,
//! which is a format change requiring review of every diff.

use gramvault_protocol::caption::{Caption, Marker};
use gramvault_protocol::checkpoint::*;
use gramvault_protocol::limits::CheckpointBudget;
use gramvault_protocol::scalars::*;
use gramvault_protocol::wire::*;
use gramvault_protocol::{Hash256, ProtocolError, sha256};
use serde_json::{Value, json};
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol/v1")
}

/// Role digit + counter, with hex letters so case checks are meaningful.
fn id(role: u8, n: u64) -> WireId {
    WireId::parse(&format!("{role}{n:07x}-a000-4000-8000-{n:012x}")).unwrap()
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
    Timestamp::parse(&format!("2026-11-06T12:00:{second:02}Z")).unwrap()
}
fn name(text: &str) -> WireName {
    WireName::parse(text).unwrap()
}
const CHAT: i64 = -1001234567890;
fn remote(message: i64) -> RemoteLocator {
    RemoteLocator {
        chat_id: ChatId::new(CHAT).unwrap(),
        message_id: MessageId::new(message * 1_048_576).unwrap(),
    }
}

struct History {
    bootstrap: ValidatedBootstrap,
    events: Vec<ValidatedEvent>,
    event_remotes: Vec<RemoteLocator>,
    parts: Vec<Vec<u8>>,
    root: ValidatedCheckpointRoot,
}

fn history() -> History {
    let (vault, writer, root_node) = (id(VAULT, 1), id(WRITER, 1), id(NODE, 1));
    let (docs, thesis, copy) = (id(NODE, 2), id(NODE, 3), id(NODE, 4));
    let (b1, b2) = (id(BLOB, 1), id(BLOB, 2));
    let bootstrap = Bootstrap::new(vault, root_node, writer, ts(0))
        .encode()
        .unwrap();
    let b1_hash = sha256(b"synthetic thesis bytes");
    let mutations = vec![
        Mutation::DirCreate(DirCreate {
            node_id: docs,
            parent_id: root_node,
            name: name("Documenti"),
        }),
        Mutation::FileCreate(FileCreate {
            node_id: thesis,
            parent_id: docs,
            name: name("tesi.pdf"),
            version_id: id(VERSION, 1),
            blob: BlobRef::New(NewBlob {
                blob_id: b1,
                size: int(22),
                sha256: b1_hash,
                stored: None,
                remote: remote(1),
            }),
        }),
        Mutation::FileCreate(FileCreate {
            node_id: copy,
            parent_id: root_node,
            name: name("copia tesi.pdf"),
            version_id: id(VERSION, 2),
            blob: BlobRef::Existing { blob_id: b1 },
        }),
        Mutation::NodeRename(NodeRename {
            node_id: copy,
            expected_revision: int(1),
            name: name("Tesi — copia ✓.pdf"),
        }),
        Mutation::NodeMove(NodeMove {
            node_id: copy,
            expected_revision: int(2),
            parent_id: docs,
        }),
        Mutation::FileVersionAdd(FileVersionAdd {
            node_id: thesis,
            expected_revision: int(1),
            version_id: id(VERSION, 3),
            blob: BlobRef::New(NewBlob {
                blob_id: b2,
                size: int(0),
                sha256: sha256(b""),
                stored: None,
                remote: remote(2),
            }),
        }),
        Mutation::NodeTrash(NodeTrash {
            node_id: copy,
            expected_revision: int(3),
            deleted_at: ts(7),
        }),
        Mutation::NodeRestore(NodeRestore {
            node_id: copy,
            expected_revision: int(4),
            parent_id: root_node,
            name: name("Tesi ripristinata.pdf"),
        }),
    ];
    let mut prev = bootstrap.genesis_hash;
    let mut events = Vec::new();
    for (index, mutation) in mutations.into_iter().enumerate() {
        let seq = index as u64 + 1;
        let event = Event {
            vault_id: vault,
            writer_id: writer,
            seq: int(seq),
            event_id: id(EVENT, seq),
            operation_id: id(OPERATION, seq),
            prev_event_hash: prev,
            created_at: ts(seq),
            mutation,
        }
        .encode()
        .unwrap();
        prev = event.event_hash;
        events.push(event);
    }
    let event_remotes: Vec<_> = (0..events.len()).map(|i| remote(3 + i as i64)).collect();

    // State after replaying the eight events, written by hand: the reducer
    // (GV-11) must reach the same snapshot.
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
            node_id: docs,
            parent_id: Some(root_node),
            kind: NodeKind::Dir,
            name: Some(name("Documenti")),
            revision: int(1),
            current_version_id: None,
            deleted_at: None,
        },
        NodeRecord {
            node_id: thesis,
            parent_id: Some(docs),
            kind: NodeKind::File,
            name: Some(name("tesi.pdf")),
            revision: int(2),
            current_version_id: Some(id(VERSION, 3)),
            deleted_at: None,
        },
        NodeRecord {
            node_id: copy,
            parent_id: Some(root_node),
            kind: NodeKind::File,
            name: Some(name("Tesi ripristinata.pdf")),
            revision: int(5),
            current_version_id: Some(id(VERSION, 2)),
            deleted_at: None,
        },
    ];
    nodes.sort_by_key(|n| n.node_id);
    let blobs = vec![
        BlobRecord {
            blob_id: b1,
            size: int(22),
            sha256: b1_hash,
            stored_size: None,
            stored_sha256: None,
        },
        BlobRecord {
            blob_id: b2,
            size: int(0),
            sha256: sha256(b""),
            stored_size: None,
            stored_sha256: None,
        },
    ];
    let versions = vec![
        VersionRecord {
            version_id: id(VERSION, 1),
            node_id: thesis,
            blob_id: b1,
            created_at: ts(2),
        },
        VersionRecord {
            version_id: id(VERSION, 2),
            node_id: copy,
            blob_id: b1,
            created_at: ts(3),
        },
        VersionRecord {
            version_id: id(VERSION, 3),
            node_id: thesis,
            blob_id: b2,
            created_at: ts(6),
        },
    ];
    let remotes = vec![
        RemoteObjectRecord {
            blob_id: b1,
            remote: remote(1),
        },
        RemoteObjectRecord {
            blob_id: b2,
            remote: remote(2),
        },
    ];
    let mut applied = Vec::new();
    let mut prev = bootstrap.genesis_hash;
    for (event, locator) in events.iter().zip(&event_remotes) {
        applied.push(AppliedEventRecord {
            seq: event.event.seq,
            event_id: event.event.event_id,
            operation_id: event.event.operation_id,
            event_hash: event.event_hash,
            prev_event_hash: prev,
            remote: *locator,
        });
        prev = event.event_hash;
    }
    let checkpoint_id = id(CHECKPOINT, 1);
    let header = |part| PartHeader {
        checkpoint_version: 1,
        vault_id: vault,
        checkpoint_id,
        part: int(part),
    };
    let mut part0 = header(0).encode_line();
    for record in nodes
        .into_iter()
        .map(Record::Node)
        .chain(blobs.into_iter().map(Record::Blob))
    {
        part0.extend(record.encode_line());
    }
    let mut part1 = header(1).encode_line();
    for record in versions
        .into_iter()
        .map(Record::Version)
        .chain(remotes.into_iter().map(Record::RemoteObject))
        .chain(applied.into_iter().map(Record::AppliedEvent))
    {
        part1.extend(record.encode_line());
    }
    let parts = vec![part0, part1];
    let root = make_root(&bootstrap, prev, &parts, 4, 2, 3, 2, 8);
    History {
        bootstrap,
        events,
        event_remotes,
        parts,
        root,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_root(
    bootstrap: &ValidatedBootstrap,
    head: Hash256,
    parts: &[Vec<u8>],
    nodes: u64,
    blobs: u64,
    versions: u64,
    remote_objects: u64,
    applied_events: u64,
) -> ValidatedCheckpointRoot {
    let b = &bootstrap.bootstrap;
    CheckpointRoot {
        protocol_version: 1,
        checkpoint_version: 1,
        normalization_version: 1,
        vault_id: b.vault_id,
        root_node_id: b.root_node_id,
        writer_id: b.writer_id,
        checkpoint_id: id(CHECKPOINT, 1),
        created_at: ts(30),
        seq: int(applied_events),
        head_hash: head,
        genesis_hash: bootstrap.genesis_hash,
        counts: Counts {
            nodes: int(nodes),
            blobs: int(blobs),
            versions: int(versions),
            remote_objects: int(remote_objects),
            blob_parts: int(0),
            applied_events: int(applied_events),
        },
        parts: parts
            .iter()
            .enumerate()
            .map(|(index, bytes)| PartRef {
                index: int(index as u64),
                size: int(bytes.len() as u64),
                sha256: sha256(bytes),
                remote: remote(20 + index as i64),
            })
            .collect(),
    }
    .encode()
    .unwrap()
}

fn valid_files(history: &History) -> Vec<(String, &'static str, Vec<u8>)> {
    let mut files = vec![(
        "valid/bootstrap.json".to_owned(),
        "bootstrap",
        history.bootstrap.bytes.clone(),
    )];
    for event in &history.events {
        files.push((
            format!(
                "valid/event-{:02}-{}.json",
                event.event.seq.get(),
                event.event.mutation.kind()
            ),
            "event",
            event.bytes.clone(),
        ));
    }
    for (index, part) in history.parts.iter().enumerate() {
        files.push((
            format!("valid/checkpoint-part-{index}.jsonl"),
            "checkpoint_part",
            part.clone(),
        ));
    }
    files.push((
        "valid/checkpoint-root.json".to_owned(),
        "checkpoint_root",
        history.root.bytes.clone(),
    ));
    files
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
    let boot = &history.bootstrap.bytes;
    let event = &history.events[1].bytes; // file_create with a new blob
    let root = &history.root.bytes;
    let event_id = history.events[1].event.event_id.to_string();
    let operation_id = history.events[1].event.operation_id.to_string();
    let b1 = id(BLOB, 1).to_string();
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend(boot);
    let mut trailing = event.clone();
    trailing.extend(b"{}");
    let cases: Vec<(&str, &str, &str, Vec<u8>)> = vec![
        ("bootstrap-bom", "bootstrap", "byte_order_mark", bom),
        (
            "bootstrap-duplicate-key",
            "bootstrap",
            "duplicate_key",
            replace_once(
                boot,
                r#""created_at":"#,
                r#""created_at":"x","created_at":"#,
            ),
        ),
        (
            "bootstrap-unknown-field",
            "bootstrap",
            "schema",
            replace_once(boot, r#""policy":"#, r#""extra":true,"policy":"#),
        ),
        (
            "bootstrap-missing-created-at",
            "bootstrap",
            "schema",
            replace_once(boot, r#""created_at":"2026-11-06T12:00:00Z","#, ""),
        ),
        (
            "bootstrap-protocol-2",
            "bootstrap",
            "unknown_protocol_version",
            replace_once(boot, r#""protocol_version":1"#, r#""protocol_version":2"#),
        ),
        (
            "bootstrap-normalization-2",
            "bootstrap",
            "unknown_normalization_version",
            replace_once(
                boot,
                r#""normalization_version":1"#,
                r#""normalization_version":2"#,
            ),
        ),
        (
            "bootstrap-max-depth-0",
            "bootstrap",
            "invalid_field",
            replace_once(boot, r#""max_depth":256"#, r#""max_depth":0"#),
        ),
        (
            "bootstrap-timezone-offset",
            "bootstrap",
            "schema",
            replace_once(boot, "12:00:00Z", "12:00:00+00:00"),
        ),
        (
            "event-seq-float",
            "event",
            "non_integer_number",
            replace_once(event, r#""seq":2"#, r#""seq":2.0"#),
        ),
        (
            "event-seq-0",
            "event",
            "invalid_field",
            replace_once(event, r#""seq":2"#, r#""seq":0"#),
        ),
        (
            "event-uppercase-uuid",
            "event",
            "schema",
            replace_once(event, &event_id, &event_id.to_uppercase()),
        ),
        (
            "event-unknown-kind",
            "event",
            "unknown_event_kind",
            replace_once(event, r#""kind":"file_create""#, r#""kind":"file_delete""#),
        ),
        (
            "event-protocol-2-new-field",
            "event",
            "unknown_protocol_version",
            replace_once(
                event,
                r#"{"protocol_version":1,"#,
                r#"{"protocol_version":2,"future":true,"#,
            ),
        ),
        (
            "event-self-hash-field",
            "event",
            "schema",
            replace_once(
                event,
                r#""kind":"#,
                &format!(r#""event_hash":"{}","kind":"#, "0".repeat(64)),
            ),
        ),
        (
            "event-both-blob-variants",
            "event",
            "schema",
            replace_once(
                event,
                r#""blob":{"new":"#,
                &format!(r#""blob":{{"existing":{{"blob_id":"{b1}"}},"new":"#),
            ),
        ),
        (
            "event-name-slash",
            "event",
            "schema",
            replace_once(event, r#""name":"tesi.pdf""#, r#""name":"tesi/pdf""#),
        ),
        (
            "event-name-dotdot",
            "event",
            "schema",
            replace_once(event, r#""name":"tesi.pdf""#, r#""name":"..""#),
        ),
        (
            "event-name-null",
            "event",
            "schema",
            replace_once(event, r#""name":"tesi.pdf""#, r#""name":null"#),
        ),
        (
            "event-name-256-bytes",
            "event",
            "schema",
            replace_once(
                event,
                r#""name":"tesi.pdf""#,
                &format!(r#""name":"{}""#, "a".repeat(256)),
            ),
        ),
        (
            "event-chat-id-number",
            "event",
            "schema",
            replace_once(
                event,
                r#""chat_id":"-1001234567890""#,
                r#""chat_id":-1001234567890"#,
            ),
        ),
        (
            "event-message-id-leading-zero",
            "event",
            "schema",
            replace_once(
                event,
                r#""message_id":"1048576""#,
                r#""message_id":"01048576""#,
            ),
        ),
        (
            "event-size-above-sqlite-range",
            "event",
            "schema",
            replace_once(event, r#""size":22"#, r#""size":9223372036854775808"#),
        ),
        (
            "event-operation-equals-event",
            "event",
            "identity_collision",
            replace_once(event, &operation_id, &event_id),
        ),
        ("event-trailing-data", "event", "syntax", trailing),
        (
            "checkpoint-root-version-2",
            "checkpoint_root",
            "unknown_checkpoint_version",
            replace_once(
                root,
                r#""checkpoint_version":1"#,
                r#""checkpoint_version":2"#,
            ),
        ),
        (
            "checkpoint-root-registry-count",
            "checkpoint_root",
            "invalid_field",
            replace_once(root, r#""applied_events":8"#, r#""applied_events":7"#),
        ),
        (
            "checkpoint-root-part-gap",
            "checkpoint_root",
            "invalid_field",
            replace_once(root, r#""index":1"#, r#""index":2"#),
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
        "note": "Synthetic data. Generated by crates/protocol/tests/v1_fixtures.rs; bytes are frozen.",
        "valid": valid,
        "invalid": invalid,
    }))
    .unwrap();
    bytes.push(b'\n');
    bytes
}

#[test]
fn fixtures_are_frozen_byte_for_byte() {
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
fn manifest_outcomes_hold_for_every_file_on_disk() {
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
    let invalid = manifest["invalid"].as_array().unwrap();
    assert!(invalid.len() >= 25);
    for entry in invalid {
        let file = entry["file"].as_str().unwrap();
        let bytes = std::fs::read(dir().join(file)).unwrap();
        let error = parse_with(entry["type"].as_str().unwrap(), &bytes).unwrap_err();
        assert_eq!(error.code(), entry["error"], "{file}: {error}");
    }
}

#[test]
fn purge_event_round_trips_and_binds_to_the_vault() {
    let history = history();
    let bootstrap = &history.bootstrap.bootstrap;
    let last = history.events.last().unwrap();
    let event = Event {
        vault_id: bootstrap.vault_id,
        writer_id: bootstrap.writer_id,
        seq: int(last.event.seq.get() + 1),
        event_id: id(EVENT, 99),
        operation_id: id(OPERATION, 99),
        prev_event_hash: last.event_hash,
        created_at: ts(30),
        mutation: Mutation::NodePurge(NodePurge {
            node_id: id(NODE, 4),
            expected_revision: int(6),
            delete_remote: true,
        }),
    }
    .encode()
    .unwrap();
    assert_eq!(event.event.mutation.kind(), "node_purge");
    event.check_vault(bootstrap).unwrap();
    assert_eq!(ValidatedEvent::parse(&event.bytes).unwrap(), event);
    let text = String::from_utf8(event.bytes.clone()).unwrap();
    assert!(text.contains(r#""kind":"node_purge""#));
    // The first purge events had no delete_remote: read as data kept.
    let older = text.replace(r#","delete_remote":true"#, "");
    let parsed = ValidatedEvent::parse(older.as_bytes()).unwrap();
    assert!(matches!(
        parsed.event.mutation,
        Mutation::NodePurge(NodePurge {
            delete_remote: false,
            ..
        })
    ));
    // Revision 0 is refused like for the other kinds.
    let zero = text.replace(r#""expected_revision":6"#, r#""expected_revision":0"#);
    assert!(ValidatedEvent::parse(zero.as_bytes()).is_err());
}

#[test]
fn events_chain_from_genesis_and_bind_to_the_vault() {
    let history = history();
    let bootstrap = &history.bootstrap.bootstrap;
    assert_eq!(
        history.bootstrap.genesis_hash,
        sha256(&history.bootstrap.bytes)
    );
    let mut prev = history.bootstrap.genesis_hash;
    let kinds: Vec<_> = history
        .events
        .iter()
        .map(|e| e.event.mutation.kind())
        .collect();
    // node_purge and the kinds of files in parts (#87) came after these
    // fixtures were pinned; they have their own tests and fixtures.
    assert!(
        Mutation::KINDS
            .iter()
            .filter(|kind| !matches!(
                **kind,
                "node_purge" | "file_create_parts" | "file_version_add_parts"
            ))
            .all(|kind| kinds.contains(kind))
    );
    for (index, event) in history.events.iter().enumerate() {
        assert_eq!(event.event.seq.get(), index as u64 + 1);
        assert_eq!(event.event.prev_event_hash, prev);
        event.check_vault(bootstrap).unwrap();
        let reparsed = ValidatedEvent::parse(&event.bytes).unwrap();
        assert_eq!(reparsed, *event);
        let caption = Marker::Event {
            vault_id: bootstrap.vault_id,
            operation_id: event.event.operation_id,
            seq: event.event.seq,
        }
        .to_string();
        assert!(matches!(Caption::classify(&caption), Caption::Marker(_)));
        prev = event.event_hash;
    }
    assert_eq!(history.root.root.head_hash, prev);
    assert_eq!(history.event_remotes.len(), history.events.len());
}

#[test]
fn hash_covers_exact_bytes_without_canonicalization() {
    let history = history();
    let compact = &history.events[0];
    let value: Value = serde_json::from_slice(&compact.bytes).unwrap();
    let pretty = serde_json::to_vec_pretty(&value).unwrap();
    let reparsed = ValidatedEvent::parse(&pretty).unwrap();
    assert_eq!(reparsed.event, compact.event);
    assert_ne!(reparsed.event_hash, compact.event_hash);
    assert_eq!(reparsed.event_hash, sha256(&pretty));
    assert_eq!(reparsed.bytes, pretty);
}

#[test]
fn context_and_size_limits() {
    let history = history();
    let event = &history.events[1];
    let mut other = history.bootstrap.bootstrap.clone();
    other.vault_id = id(VAULT, 2);
    assert_eq!(
        event.check_vault(&other).unwrap_err().code(),
        "context_mismatch"
    );
    let mut other = history.bootstrap.bootstrap.clone();
    other.writer_id = id(WRITER, 2);
    assert_eq!(
        event.check_vault(&other).unwrap_err().code(),
        "context_mismatch"
    );
    let mut strict = history.bootstrap.bootstrap.clone();
    strict.policy.max_name_utf8_bytes = int(4);
    assert_eq!(
        event.check_vault(&strict).unwrap_err().code(),
        "context_mismatch"
    );
    let mut padded = event.bytes.clone();
    padded.resize(1_048_577, b' ');
    assert_eq!(
        ValidatedEvent::parse(&padded),
        Err(ProtocolError::TooLarge {
            limit: 1_048_576,
            actual: 1_048_577
        })
    );
    padded.truncate(1_048_576);
    assert!(ValidatedEvent::parse(&padded).is_ok());
    assert!(ProtocolError::UnknownEventKind { kind: "x".into() }.is_unknown_protocol());
    assert!(!ProtocolError::UnknownCheckpointVersion { found: 2 }.is_unknown_protocol());
}

// --------------------------------------------------------------- checkpoint

fn read_checkpoint(
    root: &ValidatedCheckpointRoot,
    parts: &[Vec<u8>],
    budget: &CheckpointBudget,
) -> Result<Vec<Record>, ProtocolError> {
    let mut assembler = CheckpointAssembler::new(root, budget)?;
    let mut records = Vec::new();
    for part in parts {
        let mut reader = assembler.begin_part(part.as_slice())?;
        while let Some(record) = reader.next_record()? {
            assembler.observe(&record)?;
            records.push(record);
        }
        assembler.end_part(reader)?;
    }
    assembler.finish()?;
    Ok(records)
}

fn checkpoint_error(history: &History, parts: Vec<Vec<u8>>, counts: [u64; 5]) -> &'static str {
    let head = history.root.root.head_hash;
    let [n, b, v, r, a] = counts;
    let root = make_root(&history.bootstrap, head, &parts, n, b, v, r, a);
    read_checkpoint(&root, &parts, &CheckpointBudget::default())
        .unwrap_err()
        .code()
}

const COUNTS: [u64; 5] = [4, 2, 3, 2, 8];

#[test]
fn checkpoint_reads_back_in_streaming_order() {
    let history = history();
    let records =
        read_checkpoint(&history.root, &history.parts, &CheckpointBudget::default()).unwrap();
    assert_eq!(records.len(), 19);
    let mut reencoded = Vec::new();
    for record in &records {
        reencoded.extend(record.encode_line());
    }
    let without_headers: Vec<u8> = history
        .parts
        .iter()
        .flat_map(|part| part.splitn(2, |b| *b == b'\n').nth(1).unwrap().to_vec())
        .collect();
    assert_eq!(reencoded, without_headers);
}

#[test]
fn checkpoint_rejects_damaged_or_incomplete_parts() {
    let history = history();
    let parts = &history.parts;

    // Byte flipped after the root was published: hash mismatch.
    let mut damaged = parts.clone();
    damaged[0] = replace_once(&damaged[0], "Documenti", "Documenta");
    let mut assembler =
        CheckpointAssembler::new(&history.root, &CheckpointBudget::default()).unwrap();
    let mut reader = assembler.begin_part(damaged[0].as_slice()).unwrap();
    while let Some(record) = reader.next_record().unwrap() {
        assembler.observe(&record).unwrap();
    }
    assert_eq!(
        assembler.end_part(reader).unwrap_err().code(),
        "checkpoint_mismatch"
    );

    // Missing part.
    let mut assembler =
        CheckpointAssembler::new(&history.root, &CheckpointBudget::default()).unwrap();
    let mut reader = assembler.begin_part(parts[0].as_slice()).unwrap();
    while let Some(record) = reader.next_record().unwrap() {
        assembler.observe(&record).unwrap();
    }
    assembler.end_part(reader).unwrap();
    assert_eq!(
        assembler.finish().unwrap_err().code(),
        "checkpoint_mismatch"
    );

    // Budget chosen by the restoring client.
    let tight = CheckpointBudget {
        max_parts: 1,
        ..CheckpointBudget::default()
    };
    assert_eq!(
        read_checkpoint(&history.root, parts, &tight)
            .unwrap_err()
            .code(),
        "budget_exceeded"
    );
}

fn lines(part: &[u8]) -> Vec<Vec<u8>> {
    part.split_inclusive(|b| *b == b'\n')
        .map(<[u8]>::to_vec)
        .collect()
}

#[test]
fn checkpoint_rejects_format_violations_even_with_matching_hashes() {
    let history = history();
    let p0 = lines(&history.parts[0]);
    let p1 = lines(&history.parts[1]);
    let join = |lines: &[Vec<u8>]| lines.concat();

    // Duplicate node record.
    let mut dup = p0.clone();
    dup.insert(2, p0[1].clone());
    assert_eq!(
        checkpoint_error(
            &history,
            vec![join(&dup), history.parts[1].clone()],
            [5, 2, 3, 2, 8]
        ),
        "part_format"
    );

    // Sections out of order: blob before nodes.
    let mut swapped = p0.clone();
    let blob = swapped.remove(5);
    swapped.insert(1, blob);
    assert_eq!(
        checkpoint_error(
            &history,
            vec![join(&swapped), history.parts[1].clone()],
            COUNTS
        ),
        "part_format"
    );

    // CRLF line ending.
    let crlf = replace_once(
        &history.parts[1],
        "Z\"}}\n{\"remote_object\"",
        "Z\"}}\r\n{\"remote_object\"",
    );
    assert_eq!(
        checkpoint_error(&history, vec![history.parts[0].clone(), crlf], COUNTS),
        "part_format"
    );

    // Last record without LF.
    let mut cut = history.parts[1].clone();
    cut.pop();
    assert_eq!(
        checkpoint_error(&history, vec![history.parts[0].clone(), cut], COUNTS),
        "part_format"
    );

    // Header of another part index.
    let wrong = replace_once(&history.parts[1], r#""part":1"#, r#""part":0"#);
    assert_eq!(
        checkpoint_error(&history, vec![history.parts[0].clone(), wrong], COUNTS),
        "checkpoint_mismatch"
    );

    // Applied-event registry with a gap.
    let mut gap = p1.clone();
    gap.remove(6);
    assert_eq!(
        checkpoint_error(
            &history,
            vec![history.parts[0].clone(), join(&gap)],
            [4, 2, 3, 2, 7]
        ),
        "checkpoint_mismatch"
    );

    // Root counts lie about versions.
    assert_eq!(
        checkpoint_error(&history, history.parts.clone(), [4, 2, 2, 2, 8]),
        "checkpoint_mismatch"
    );

    // Unknown record type.
    let mut unknown = p1.clone();
    unknown.insert(1, b"{\"cache_entry\":{}}\n".to_vec());
    assert_eq!(
        checkpoint_error(
            &history,
            vec![history.parts[0].clone(), join(&unknown)],
            COUNTS
        ),
        "unknown_record_type"
    );

    // Root node without null parent.
    let root_line = String::from_utf8(p0[1].clone()).unwrap();
    assert!(root_line.contains(r#""parent_id":null"#));
    let mut no_root = p0.clone();
    no_root[1] = root_line
        .replace(
            r#""parent_id":null"#,
            &format!(r#""parent_id":"{}""#, id(NODE, 2)),
        )
        .into_bytes();
    assert_eq!(
        checkpoint_error(
            &history,
            vec![join(&no_root), history.parts[1].clone()],
            COUNTS
        ),
        "invalid_field"
    );
}

#[test]
fn checkpoint_chain_must_reach_the_declared_head() {
    let history = history();
    let mut fake_head = *history.root.root.head_hash.as_bytes();
    fake_head[0] ^= 1;
    let root = make_root(
        &history.bootstrap,
        Hash256::from_bytes(fake_head),
        &history.parts,
        4,
        2,
        3,
        2,
        8,
    );
    assert_eq!(
        read_checkpoint(&root, &history.parts, &CheckpointBudget::default())
            .unwrap_err()
            .code(),
        "checkpoint_mismatch"
    );
}
