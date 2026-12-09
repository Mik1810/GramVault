//! Fixtures of protocol v2, the encrypted archive (#90, docs/PROTOCOL_V2.md).
//!
//! `tests/fixtures/protocol/v2` holds a small synthetic history: the clear
//! bootstrap, a key document, a whole file sealed with its `file_create`, a
//! file cut into two parts, each sealed on its own, with its
//! `file_create_parts`, and a sealed checkpoint at seq 2. Identity and passphrase are synthetic, for
//! tests only. age seals with random file keys, so sealed documents cannot
//! be produced again byte for byte: they are generated once, the manifest
//! freezes every file's SHA-256, and the tests check that each document
//! opens into its expected plaintext and that the chain holds.
//!
//! Regenerate deliberately (new identity, new bytes) with
//! `GRAMVAULT_REGENERATE_FIXTURES=1 cargo test -p gramvault-protocol --test v2_fixtures`.

use gramvault_protocol::caption::{Caption, Marker, MarkerV2};
use gramvault_protocol::checkpoint::*;
use gramvault_protocol::crypto::{ArchiveKey, ExposeSecret, KeyDocument, SecretString};
use gramvault_protocol::limits::{CheckpointBudget, MAX_CONTROL_DOCUMENT_BYTES};
use gramvault_protocol::scalars::*;
use gramvault_protocol::wire::*;
use gramvault_protocol::{ProtocolError, sha256};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol/v2")
}

fn id(role: u8, n: u64) -> WireId {
    WireId::parse(&format!("{role}{n:07x}-c000-4000-8000-{n:012x}")).unwrap()
}
const VAULT: u8 = 1;
const WRITER: u8 = 2;
const NODE: u8 = 3;
const VERSION: u8 = 4;
const BLOB: u8 = 5;
const EVENT: u8 = 6;
const OPERATION: u8 = 7;
const CHECKPOINT: u8 = 8;
const KEY: u8 = 9;

fn int(value: u64) -> WireInt {
    WireInt::new(value).unwrap()
}
fn ts(second: u64) -> Timestamp {
    Timestamp::parse(&format!("2026-12-06T12:00:{second:02}Z")).unwrap()
}
const CHAT: i64 = -1001234567890;
fn remote(message: i64) -> RemoteLocator {
    RemoteLocator {
        chat_id: ChatId::new(CHAT).unwrap(),
        message_id: MessageId::new(message * 1_048_576).unwrap(),
    }
}
fn passphrase() -> SecretString {
    SecretString::from("synthetic passphrase, for tests only".to_owned())
}

/// The plaintext of the whole file.
const NOTE: &[u8] = b"synthetic secret note, for tests only\n";
/// The plaintext of the file in parts: 300 KiB of varied bytes.
fn film() -> Vec<u8> {
    (0..300 * 1024_u32).map(|i| (i % 253) as u8).collect()
}
/// Where the film is cut: its first part holds 200 KiB of it.
const CUT: usize = 200 * 1024;

fn file(name: &str) -> Vec<u8> {
    fs::read(dir().join(name)).unwrap_or_else(|_| panic!("missing fixture {name}"))
}

/// (file, what it is): every fixture, as listed in the manifest.
const FILES: &[(&str, &str)] = &[
    ("identity.txt", "synthetic recovery key"),
    ("bootstrap.json", "clear v2 bootstrap"),
    ("key-01.age", "key document, sealed with the passphrase"),
    ("note.age", "the note, sealed"),
    ("event-01-file_create.age", "event 1, sealed"),
    ("event-01-file_create.json", "event 1, plaintext"),
    ("film.001.age", "part 1 of the film, sealed on its own"),
    ("film.002.age", "part 2 of the film, sealed on its own"),
    ("event-02-file_create_parts.age", "event 2, sealed"),
    ("event-02-file_create_parts.json", "event 2, plaintext"),
    ("checkpoint-part-0.age", "checkpoint part 0, sealed"),
    ("checkpoint-part-0.jsonl", "checkpoint part 0, plaintext"),
    ("checkpoint-root.age", "checkpoint root, sealed"),
    ("checkpoint-root.json", "checkpoint root, plaintext"),
];

fn generate() {
    let key = ArchiveKey::generate();
    let (vault, writer, root_node) = (id(VAULT, 1), id(WRITER, 1), id(NODE, 1));
    let bootstrap = Bootstrap::new_encrypted(vault, root_node, writer, ts(0), &key)
        .encode()
        .unwrap();
    let key_document = KeyDocument {
        vault_id: vault,
        key_id: id(KEY, 1),
        created_at: ts(1),
        key: ArchiveKey::from_recovery_key(key.recovery_key().expose_secret()).unwrap(),
    }
    .seal(passphrase());

    let note = key.seal(NOTE);
    let stored = |bytes: &[u8]| Stored {
        size: int(bytes.len() as u64),
        sha256: sha256(bytes),
    };
    let event = |seq: u64, prev, mutation| Event {
        vault_id: vault,
        writer_id: writer,
        seq: int(seq),
        event_id: id(EVENT, seq),
        operation_id: id(OPERATION, seq),
        prev_event_hash: prev,
        created_at: ts(seq + 1),
        mutation,
    };
    let one = event(
        1,
        bootstrap.genesis_hash,
        Mutation::FileCreate(FileCreate {
            node_id: id(NODE, 2),
            parent_id: root_node,
            name: WireName::parse("note.txt").unwrap(),
            version_id: id(VERSION, 1),
            blob: BlobRef::New(NewBlob {
                blob_id: id(BLOB, 1),
                size: int(NOTE.len() as u64),
                sha256: sha256(NOTE),
                stored: Some(stored(&note)),
                remote: remote(1),
            }),
        }),
    )
    .seal(&key)
    .unwrap();

    let film = film();
    let (first, second) = film.split_at(CUT);
    // (plaintext, its age file, message): each part sealed on its own.
    let pieces = [(first, key.seal(first), 2), (second, key.seal(second), 3)];
    let two = event(
        2,
        one.event_hash,
        Mutation::FileCreate(FileCreate {
            node_id: id(NODE, 3),
            parent_id: root_node,
            name: WireName::parse("film.mkv").unwrap(),
            version_id: id(VERSION, 2),
            blob: BlobRef::NewParts(NewPartsBlob {
                blob_id: id(BLOB, 2),
                size: int(film.len() as u64),
                sha256: sha256(&film),
                parts: pieces
                    .iter()
                    .map(|(plain, sealed, message)| BlobPart {
                        size: int(plain.len() as u64),
                        sha256: sha256(plain),
                        stored: Some(stored(sealed)),
                        remote: remote(*message),
                    })
                    .collect(),
            }),
        }),
    )
    .seal(&key)
    .unwrap();

    // The checkpoint of the state at seq 2.
    let checkpoint = id(CHECKPOINT, 1);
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
            node_id: id(NODE, 2),
            parent_id: Some(root_node),
            kind: NodeKind::File,
            name: Some(WireName::parse("note.txt").unwrap()),
            revision: int(1),
            current_version_id: Some(id(VERSION, 1)),
            deleted_at: None,
        },
        NodeRecord {
            node_id: id(NODE, 3),
            parent_id: Some(root_node),
            kind: NodeKind::File,
            name: Some(WireName::parse("film.mkv").unwrap()),
            revision: int(1),
            current_version_id: Some(id(VERSION, 2)),
            deleted_at: None,
        },
    ];
    nodes.sort_by_key(|n| n.node_id);
    // A whole blob names its sealed document; a blob in parts, none.
    let blob = |n, plain: &[u8], sealed: Option<&[u8]>| {
        Record::Blob(BlobRecord {
            blob_id: id(BLOB, n),
            size: int(plain.len() as u64),
            sha256: sha256(plain),
            stored_size: sealed.map(|bytes| int(bytes.len() as u64)),
            stored_sha256: sealed.map(sha256),
        })
    };
    let version = |n, node, at| {
        Record::Version(VersionRecord {
            version_id: id(VERSION, n),
            node_id: id(NODE, node),
            blob_id: id(BLOB, n),
            created_at: ts(at),
        })
    };
    let applied = |event: &ValidatedEvent, message| {
        Record::AppliedEvent(AppliedEventRecord {
            seq: event.event.seq,
            event_id: event.event.event_id,
            operation_id: event.event.operation_id,
            event_hash: event.event_hash,
            prev_event_hash: event.event.prev_event_hash,
            remote: remote(message),
        })
    };
    let records: Vec<Record> = nodes
        .into_iter()
        .map(Record::Node)
        .chain([blob(1, NOTE, Some(&note)), blob(2, &film, None)])
        .chain([version(1, 2, 2), version(2, 3, 3)])
        .chain([Record::RemoteObject(RemoteObjectRecord {
            blob_id: id(BLOB, 1),
            remote: remote(1),
        })])
        .chain(
            pieces
                .iter()
                .zip(1..)
                .map(|((plain, sealed, message), index)| {
                    Record::BlobPart(BlobPartRecord {
                        blob_id: id(BLOB, 2),
                        index: int(index),
                        size: int(plain.len() as u64),
                        sha256: sha256(plain),
                        stored_size: Some(int(sealed.len() as u64)),
                        stored_sha256: Some(sha256(sealed)),
                        remote: remote(*message),
                    })
                }),
        )
        .chain([applied(&one, 10), applied(&two, 11)])
        .collect();
    let mut part = PartHeader {
        checkpoint_version: 1,
        vault_id: vault,
        checkpoint_id: checkpoint,
        part: int(0),
    }
    .encode_line();
    for record in &records {
        part.extend(record.encode_line());
    }
    let sealed_part = key.seal(&part);
    let root = CheckpointRoot {
        protocol_version: 2,
        checkpoint_version: 1,
        normalization_version: 1,
        vault_id: vault,
        root_node_id: root_node,
        writer_id: writer,
        checkpoint_id: checkpoint,
        created_at: ts(30),
        seq: int(2),
        head_hash: two.event_hash,
        genesis_hash: bootstrap.genesis_hash,
        counts: Counts {
            nodes: int(3),
            blobs: int(2),
            versions: int(2),
            remote_objects: int(1),
            blob_parts: int(2),
            applied_events: int(2),
        },
        parts: vec![PartRef {
            index: int(0),
            size: int(sealed_part.len() as u64),
            sha256: sha256(&sealed_part),
            remote: remote(20),
        }],
    }
    .seal(&key)
    .unwrap();

    let open = |bytes: &[u8]| key.open(bytes, MAX_CONTROL_DOCUMENT_BYTES).unwrap();
    let contents: Vec<(&str, Vec<u8>)> = vec![
        (
            "identity.txt",
            format!("{}\n", key.recovery_key().expose_secret()).into_bytes(),
        ),
        ("bootstrap.json", bootstrap.bytes.clone()),
        ("key-01.age", key_document),
        ("note.age", note.clone()),
        ("event-01-file_create.age", one.bytes.clone()),
        ("event-01-file_create.json", open(&one.bytes)),
        ("film.001.age", pieces[0].1.clone()),
        ("film.002.age", pieces[1].1.clone()),
        ("event-02-file_create_parts.age", two.bytes.clone()),
        ("event-02-file_create_parts.json", open(&two.bytes)),
        ("checkpoint-part-0.age", sealed_part),
        ("checkpoint-part-0.jsonl", part),
        ("checkpoint-root.age", root.bytes.clone()),
        ("checkpoint-root.json", open(&root.bytes)),
    ];
    fs::create_dir_all(dir()).unwrap();
    let mut listed = Vec::new();
    for (name, bytes) in &contents {
        fs::write(dir().join(name), bytes).unwrap();
        let what = FILES.iter().find(|(file, _)| file == name).unwrap().1;
        listed.push(json!({"file": name, "what": what, "sha256": sha256(bytes).to_string()}));
    }
    let mut manifest = serde_json::to_vec_pretty(&json!({
        "protocol_version": 2,
        "note": "Synthetic encrypted archive (#90): identity and passphrase are for tests only. Generated by crates/protocol/tests/v2_fixtures.rs; sealed bytes cannot be produced again, so they are frozen here.",
        "passphrase": passphrase().expose_secret(),
        "files": listed,
    }))
    .unwrap();
    manifest.push(b'\n');
    fs::write(dir().join("manifest.json"), manifest).unwrap();
}

struct History {
    key: ArchiveKey,
    bootstrap: ValidatedBootstrap,
    one: ValidatedEvent,
    two: ValidatedEvent,
}

/// Tests run in parallel: the fixtures are generated at most once per run.
static GENERATE: std::sync::Once = std::sync::Once::new();

fn history() -> History {
    if std::env::var_os("GRAMVAULT_REGENERATE_FIXTURES").is_some() {
        GENERATE.call_once(generate);
    }
    let key =
        ArchiveKey::from_recovery_key(&String::from_utf8(file("identity.txt")).unwrap()).unwrap();
    History {
        bootstrap: ValidatedBootstrap::parse_any(&file("bootstrap.json")).unwrap(),
        one: ValidatedEvent::open(&file("event-01-file_create.age"), &key).unwrap(),
        two: ValidatedEvent::open(&file("event-02-file_create_parts.age"), &key).unwrap(),
        key,
    }
}

#[test]
fn every_fixture_matches_the_manifest() {
    let _ = history();
    let manifest: Value = serde_json::from_slice(&file("manifest.json")).unwrap();
    let listed = manifest["files"].as_array().unwrap();
    assert_eq!(listed.len(), FILES.len());
    for (entry, (name, _)) in listed.iter().zip(FILES) {
        assert_eq!(entry["file"], *name);
        assert_eq!(
            entry["sha256"],
            sha256(&file(name)).to_string(),
            "fixture {name} changed"
        );
    }
    assert_eq!(manifest["passphrase"], passphrase().expose_secret());
}

#[test]
fn the_bootstrap_stays_clear_and_names_the_key_only_by_fingerprint() {
    let h = history();
    let bootstrap = &h.bootstrap.bootstrap;
    assert_eq!(bootstrap.protocol_version, 2);
    assert!(h.key.belongs_to(bootstrap));
    let text = String::from_utf8(h.bootstrap.bytes.clone()).unwrap();
    assert!(text.contains(
        r#""encryption":{"format":"age-v1","recipient_type":"mlkem768x25519","recipient_sha256":"#
    ));
    assert!(
        !text.contains("age1pq"),
        "the recipient itself is not published"
    );
    // A reader of protocol 1 only reports a newer version.
    assert!(matches!(
        ValidatedBootstrap::parse(&h.bootstrap.bytes),
        Err(ProtocolError::UnknownProtocolVersion { found: 2 })
    ));
    // Another key does not belong to it.
    assert!(!ArchiveKey::generate().belongs_to(bootstrap));
}

#[test]
fn the_key_document_opens_only_with_its_passphrase_for_its_archive() {
    let h = history();
    let sealed = file("key-01.age");
    let opened =
        KeyDocument::open(&sealed, passphrase(), &h.bootstrap.bootstrap, id(KEY, 1)).unwrap();
    assert_eq!(
        opened.key.recovery_key().expose_secret(),
        h.key.recovery_key().expose_secret()
    );
    assert_eq!(opened.vault_id, h.bootstrap.bootstrap.vault_id);
    let wrong = SecretString::from("wrong passphrase".to_owned());
    assert!(matches!(
        KeyDocument::open(&sealed, wrong, &h.bootstrap.bootstrap, id(KEY, 1)),
        Err(ProtocolError::Sealed { .. })
    ));
    assert!(matches!(
        KeyDocument::open(
            &sealed[..sealed.len() - 1],
            passphrase(),
            &h.bootstrap.bootstrap,
            id(KEY, 1)
        ),
        Err(ProtocolError::Sealed { .. })
    ));
    // Named by another caption, it is refused.
    assert!(matches!(
        KeyDocument::open(&sealed, passphrase(), &h.bootstrap.bootstrap, id(KEY, 2)),
        Err(ProtocolError::ContextMismatch { .. })
    ));
}

#[test]
fn sealed_events_open_into_their_plaintexts_and_chain_over_sealed_bytes() {
    let h = history();
    for (sealed, plain) in [
        ("event-01-file_create.age", "event-01-file_create.json"),
        (
            "event-02-file_create_parts.age",
            "event-02-file_create_parts.json",
        ),
    ] {
        assert_eq!(
            h.key
                .open(&file(sealed), MAX_CONTROL_DOCUMENT_BYTES)
                .unwrap(),
            file(plain)
        );
        let text = String::from_utf8(file(plain)).unwrap();
        assert!(text.starts_with(r#"{"protocol_version":2,"#), "{text}");
    }
    assert_eq!(h.one.event.prev_event_hash, h.bootstrap.genesis_hash);
    assert_eq!(h.one.event_hash, sha256(&file("event-01-file_create.age")));
    assert_eq!(h.two.event.prev_event_hash, h.one.event_hash);
    assert_eq!(h.two.event.mutation.kind(), "file_create_parts");
    for event in [&h.one, &h.two] {
        event.check_vault(&h.bootstrap.bootstrap).unwrap();
    }
    // A reader of protocol 1 cannot take a plaintext v2 event for its own.
    assert!(matches!(
        ValidatedEvent::parse(&file("event-01-file_create.json")),
        Err(ProtocolError::UnknownProtocolVersion { found: 2 })
    ));
}

#[test]
fn sealed_data_opens_into_the_file_and_each_part_into_its_piece() {
    let h = history();
    let read_all = |sealed: &[u8]| {
        let mut plain = Vec::new();
        h.key
            .open_stream(sealed)
            .unwrap()
            .read_to_end(&mut plain)
            .unwrap();
        plain
    };
    let Mutation::FileCreate(FileCreate {
        blob: BlobRef::New(note),
        ..
    }) = &h.one.event.mutation
    else {
        panic!("event 1 is not a whole file");
    };
    let sealed_note = file("note.age");
    assert_eq!(read_all(&sealed_note), NOTE);
    assert_eq!(note.size.get(), NOTE.len() as u64);
    assert_eq!(note.sha256, sha256(NOTE));
    let stored = note.stored.unwrap();
    assert_eq!(stored.size.get(), sealed_note.len() as u64);
    assert_eq!(stored.sha256, sha256(&sealed_note));

    let Mutation::FileCreate(FileCreate {
        blob: BlobRef::NewParts(film_blob),
        ..
    }) = &h.two.event.mutation
    else {
        panic!("event 2 is not a file in parts");
    };
    // Each part is an age file of its own: it opens alone into its piece,
    // and the pieces joined in order are the file.
    let mut joined = Vec::new();
    for (name, wire) in ["film.001.age", "film.002.age"]
        .iter()
        .zip(&film_blob.parts)
    {
        let sealed = file(name);
        let stored = wire.stored.unwrap();
        assert_eq!(stored.size.get(), sealed.len() as u64);
        assert_eq!(stored.sha256, sha256(&sealed));
        let piece = read_all(&sealed);
        assert_eq!(wire.size.get(), piece.len() as u64);
        assert_eq!(wire.sha256, sha256(&piece));
        joined.extend(piece);
    }
    assert_eq!(joined, film());
    assert_eq!(film_blob.size.get(), film().len() as u64);
    assert_eq!(film_blob.sha256, sha256(&film()));
}

#[test]
fn the_sealed_checkpoint_assembles_and_rejects_a_part_that_differs() {
    let h = history();
    let root = ValidatedCheckpointRoot::open(&file("checkpoint-root.age"), &h.key).unwrap();
    assert_eq!(
        h.key
            .open(&file("checkpoint-root.age"), MAX_CONTROL_DOCUMENT_BYTES)
            .unwrap(),
        file("checkpoint-root.json")
    );
    assert_eq!(root.root.protocol_version, 2);
    assert_eq!(root.root.head_hash, h.two.event_hash);
    let mut assembler = CheckpointAssembler::new(&root, &CheckpointBudget::default()).unwrap();
    let mut reader = assembler
        .begin_sealed_part(&file("checkpoint-part-0.age"), &h.key)
        .unwrap();
    let mut records = 0;
    while let Some(record) = reader.next_record().unwrap() {
        assembler.observe(&record).unwrap();
        records += 1;
    }
    assembler.end_part(reader).unwrap();
    assembler.finish().unwrap();
    assert_eq!(records, 12);
    assert_eq!(
        h.key
            .open(&file("checkpoint-part-0.age"), 16 << 20)
            .unwrap(),
        file("checkpoint-part-0.jsonl")
    );

    // A sealed part with one byte changed differs from the root.
    let mut altered = file("checkpoint-part-0.age");
    let last = altered.len() - 1;
    altered[last] ^= 1;
    let assembler = CheckpointAssembler::new(&root, &CheckpointBudget::default()).unwrap();
    assert!(matches!(
        assembler.begin_sealed_part(&altered, &h.key),
        Err(ProtocolError::CheckpointMismatch { .. })
    ));
    // A protocol 1 root cannot read sealed parts, nor open as a v2 one.
    assert!(ValidatedCheckpointRoot::parse(&file("checkpoint-root.json")).is_err());

    // In protocol 2 a part of a file names its own age file; a blob may
    // name its sealed document or not (then it is a file in parts), but
    // never only half of it.
    let records = String::from_utf8(file("checkpoint-part-0.jsonl")).unwrap();
    let line = |kind: &str| {
        records
            .lines()
            .find(|line| line.starts_with(&format!("{{\"{kind}\"")))
            .unwrap()
            .to_owned()
    };
    let part = line("blob_part");
    let blob = line("blob");
    let without = |line: &str, field: &str| {
        let mut value: Value = serde_json::from_str(line).unwrap();
        let record = value.as_object_mut().unwrap().values_mut().next().unwrap();
        record.as_object_mut().unwrap().remove(field);
        serde_json::from_value::<Record>(value).unwrap()
    };
    for (record, field) in [
        (without(&part, "stored_size"), "blob_part.stored_size"),
        (without(&blob, "stored_sha256"), "blob.stored_size"),
    ] {
        let mut assembler = CheckpointAssembler::new(&root, &CheckpointBudget::default()).unwrap();
        assert!(matches!(
            assembler.observe(&record),
            Err(ProtocolError::InvalidField { field: f, .. }) if f == field
        ));
    }
}

#[test]
fn documents_for_another_key_or_damaged_are_invalid_not_newer() {
    let h = history();
    let sealed = file("event-01-file_create.age");
    let other = ArchiveKey::generate();
    assert!(matches!(
        ValidatedEvent::open(&sealed, &other),
        Err(ProtocolError::Sealed { .. })
    ));
    let mut damaged = sealed.clone();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0x40;
    let error = ValidatedEvent::open(&damaged, &h.key).unwrap_err();
    assert!(matches!(error, ProtocolError::Sealed { .. }), "{error}");
    assert!(!error.is_unknown_protocol());
    // Truncated: age authenticates the end of the file too.
    assert!(matches!(
        ValidatedEvent::open(&sealed[..sealed.len() - 10], &h.key),
        Err(ProtocolError::Sealed { .. })
    ));
}

/// The whole-file blob of `event`, to change its `stored` in a test.
fn whole_blob(event: &mut Event) -> &mut NewBlob {
    let Mutation::FileCreate(FileCreate {
        blob: BlobRef::New(blob),
        ..
    }) = &mut event.mutation
    else {
        panic!("not a whole file");
    };
    blob
}

/// The parts of the file in parts of `event`, to change them in a test.
fn parts(event: &mut Event) -> &mut Vec<BlobPart> {
    let Mutation::FileCreate(FileCreate {
        blob: BlobRef::NewParts(blob),
        ..
    }) = &mut event.mutation
    else {
        panic!("not a file in parts");
    };
    &mut blob.parts
}

#[test]
fn stored_is_required_in_v2_and_refused_in_v1() {
    let h = history();
    let mut event = h.one.event.clone();
    let stored = whole_blob(&mut event).stored.take();
    // v2 without stored, v1 with it: both refused before anything is sealed.
    assert!(matches!(
        event.seal(&h.key),
        Err(ProtocolError::InvalidField { .. })
    ));
    whole_blob(&mut event).stored = stored;
    assert!(matches!(
        event.encode(),
        Err(ProtocolError::InvalidField { .. })
    ));
    // A stored size not larger than the plaintext is impossible for age.
    let blob = whole_blob(&mut event);
    blob.stored = Some(Stored {
        size: blob.size,
        sha256: blob.sha256,
    });
    assert!(event.seal(&h.key).is_err());
    // A file in parts: every part has its own stored in v2, none in v1,
    // and a sealed part fits in one Telegram document.
    let mut event = h.two.event.clone();
    let second = parts(&mut event)[1].stored.take();
    assert!(matches!(
        event.seal(&h.key),
        Err(ProtocolError::InvalidField {
            field: "payload.blob.new_parts.parts.stored",
            ..
        })
    ));
    parts(&mut event)[1].stored = second;
    assert!(matches!(
        event.encode(),
        Err(ProtocolError::InvalidField {
            field: "payload.blob.new_parts.parts.stored",
            ..
        })
    ));
    parts(&mut event)[1].stored = Some(Stored {
        size: int(4000 * 1024 * 1024 + 1),
        sha256: second.unwrap().sha256,
    });
    assert!(matches!(
        event.seal(&h.key),
        Err(ProtocolError::InvalidField {
            field: "payload.blob.new_parts.parts.stored.size",
            ..
        })
    ));
    // A v1 bootstrap never carries encryption, a v2 one always does.
    let mut bootstrap = h.bootstrap.bootstrap.clone();
    bootstrap.protocol_version = 1;
    assert!(bootstrap.encode().is_err());
    bootstrap.protocol_version = 2;
    bootstrap.encryption = None;
    assert!(bootstrap.encode().is_err());
}

#[test]
fn v2_captions_name_the_documents_of_this_history() {
    let h = history();
    let vault = h.bootstrap.bootstrap.vault_id;
    let caption = MarkerV2::Document(Marker::Event {
        vault_id: vault,
        operation_id: h.two.event.operation_id,
        seq: h.two.event.seq,
    })
    .to_string();
    assert_eq!(
        Caption::classify_v2(&caption),
        Some(MarkerV2::Document(Marker::Event {
            vault_id: vault,
            operation_id: h.two.event.operation_id,
            seq: int(2),
        }))
    );
    let key = MarkerV2::Key {
        vault_id: vault,
        key_id: id(KEY, 1),
    }
    .to_string();
    assert_eq!(key, format!("GV2 KEY vault={vault} key={}", id(KEY, 1)));
    assert_eq!(Caption::classify(&key), Caption::UnknownVersion);
}

#[test]
fn a_stream_sealed_in_pieces_is_one_age_file() {
    // Data documents are sealed as a stream, as an upload would: the same
    // key opens it, whatever the write sizes.
    let h = history();
    let mut sealed = Vec::new();
    let mut writer = h.key.seal_stream(&mut sealed).unwrap();
    for chunk in film().chunks(7_000) {
        writer.write_all(chunk).unwrap();
    }
    writer.finish().unwrap();
    let mut plain = Vec::new();
    h.key
        .open_stream(&sealed[..])
        .unwrap()
        .read_to_end(&mut plain)
        .unwrap();
    assert_eq!(plain, film());
    assert!(sealed.len() > film().len());
}
