use super::*;
use gramvault_domain::VaultPolicy;
use gramvault_protocol::{scalars::Timestamp, wire::Bootstrap};
use std::collections::{BTreeMap, VecDeque};

struct FakeHistory {
    pages: VecDeque<(Option<i64>, Vec<HistoryMessage>)>,
    head: Option<MessageId>,
    files: BTreeMap<i32, Vec<u8>>,
    downloads: usize,
    messages: Vec<HistoryMessage>,
    pages_read: usize,
}

impl FakeHistory {
    fn new(
        pages: impl IntoIterator<Item = (Option<i64>, Vec<HistoryMessage>)>,
        head: Option<i64>,
    ) -> Self {
        Self {
            pages: pages.into_iter().collect(),
            head: head.map(id),
            files: BTreeMap::new(),
            downloads: 0,
            messages: Vec::new(),
            pages_read: 0,
        }
    }

    fn add(&mut self, file: i32, bootstrap: &ValidatedBootstrap) {
        self.files.insert(file, bootstrap.bytes.clone());
    }
}

impl History for FakeHistory {
    async fn page(
        &mut self,
        before: Option<MessageId>,
    ) -> Result<Vec<HistoryMessage>, BootstrapError> {
        self.pages_read += 1;
        let (expected, items) = self.pages.pop_front().expect("unexpected history request");
        assert_eq!(before.map(MessageId::get), expected);
        Ok(items)
    }
    async fn head(&mut self) -> Result<Option<MessageId>, BootstrapError> {
        Ok(self.head)
    }
    async fn document(&mut self, file: FileRef) -> Result<Vec<u8>, BootstrapError> {
        self.downloads += 1;
        self.files
            .get(&file.id)
            .cloned()
            .ok_or(BootstrapError::InvalidDocument)
    }
    async fn message(&mut self, id: MessageId) -> Result<Option<HistoryMessage>, BootstrapError> {
        Ok(self
            .messages
            .iter()
            .position(|message| message.id == id)
            .map(|index| self.messages.remove(index)))
    }
}

fn id(value: i64) -> MessageId {
    MessageId::new(value).unwrap()
}

fn message(message_id: i64, caption: Caption) -> HistoryMessage {
    HistoryMessage {
        id: id(message_id),
        is_channel_creation: false,
        caption: ArchiveCaption::Caption(caption),
        encrypted: false,
        file: None,
    }
}

fn body(vault_id: WireId) -> ValidatedBootstrap {
    Bootstrap::new(
        vault_id,
        NodeId::new_random().into(),
        WriterId::new_random().into(),
        Timestamp::parse("2026-11-07T12:00:00Z").unwrap(),
    )
    .encode()
    .unwrap()
}

fn candidate(message_id: i64, file: i32, bootstrap: &ValidatedBootstrap) -> HistoryMessage {
    HistoryMessage {
        id: id(message_id),
        is_channel_creation: false,
        caption: ArchiveCaption::Caption(Caption::Marker(Marker::Bootstrap {
            vault_id: bootstrap.bootstrap.vault_id,
        })),
        encrypted: bootstrap.bootstrap.encryption.is_some(),
        file: Some(FileRef {
            id: file,
            bytes: bootstrap.bytes.len() as u64,
        }),
    }
}

#[test]
fn encrypted_archive_accepts_its_password_and_recovery_key() {
    let archive_key = ArchiveKey::generate();
    let another_key = ArchiveKey::generate();
    let vault = WireId::new_random();
    let key_id = WireId::new_random();
    let created_at = Timestamp::parse("2026-12-08T10:00:00Z").unwrap();
    let bootstrap = Bootstrap::new_encrypted(
        vault,
        WireId::new_random(),
        WireId::new_random(),
        created_at.clone(),
        &archive_key,
    );
    let recovery = archive_key.recovery_key();
    let password = "synthetic archive password";
    let document = KeyDocument {
        vault_id: vault,
        key_id,
        created_at,
        key: archive_key,
    };
    let sealed = document.seal(SecretString::from(password.to_owned()));

    assert!(
        recovery_key(&bootstrap, recovery.expose_secret())
            .unwrap()
            .belongs_to(&bootstrap)
    );
    assert!(matches!(
        recovery_key(&bootstrap, another_key.recovery_key().expose_secret()),
        Err(CatalogError::WrongKey)
    ));
    assert!(
        password_key(
            &bootstrap,
            key_id,
            &sealed,
            SecretString::from(password.to_owned())
        )
        .unwrap()
        .belongs_to(&bootstrap)
    );
    assert!(matches!(
        password_key(
            &bootstrap,
            key_id,
            &sealed,
            SecretString::from("incorrect".to_owned())
        ),
        Err(CatalogError::WrongKey)
    ));
    assert!(matches!(
        password_key(
            &bootstrap,
            WireId::new_random(),
            &sealed,
            SecretString::from(password.to_owned())
        ),
        Err(CatalogError::WrongKey)
    ));
}

#[tokio::test]
async fn empty_requires_two_consistent_views_and_nonempty_external_history_is_occupied() {
    let vault = VaultId::new_random().into();
    let mut empty = FakeHistory::new([(None, vec![])], None);
    assert_eq!(
        scan(&mut empty, vault, 4).await.unwrap().report().state,
        BootstrapState::EmptyChannel
    );
    let mut changed = FakeHistory::new([(None, vec![])], Some(10));
    assert!(matches!(
        scan(&mut changed, vault, 4).await,
        Err(BootstrapError::HistoryChanged)
    ));
    let mut occupied = FakeHistory::new(
        [
            (None, vec![message(7, Caption::External)]),
            (Some(7), vec![]),
        ],
        Some(7),
    );
    let report = scan(&mut occupied, vault, 4).await.unwrap().report();
    assert_eq!(report.state, BootstrapState::OccupiedChannel);
    assert!(!report.write_authorized);
    assert_eq!(occupied.downloads, 0);
}

#[tokio::test]
async fn only_the_telegram_channel_creation_event_allows_initialization() {
    let vault = VaultId::new_random().into();
    let chat = ChatId::new(-100123).unwrap();
    for (content_type, expected) in [
        ("messageSupergroupChatCreate", BootstrapState::EmptyChannel),
        ("messageChatChangeTitle", BootstrapState::OccupiedChannel),
        ("messageText", BootstrapState::OccupiedChannel),
    ] {
        let item = decode_message(
            &json!({"@type":"message","id":7,"chat_id":chat.get(),"content":{"@type":content_type}}),
            chat,
        )
        .unwrap();
        let mut history = FakeHistory::new([(None, vec![item]), (Some(7), vec![])], Some(7));
        let scan = scan(&mut history, vault, 4).await.unwrap();
        assert_eq!(scan.head, Some(id(7)));
        assert_eq!(scan.report().scanned_messages, 1);
        assert_eq!(scan.report().state, expected);
    }
}

#[tokio::test]
async fn short_overlapping_pages_validate_identical_copies_and_keep_the_oldest_id() {
    let vault = VaultId::new_random().into();
    let bootstrap = body(vault);
    let mut history = FakeHistory::new(
        [
            (None, vec![candidate(20, 1, &bootstrap)]),
            (
                Some(20),
                vec![candidate(20, 1, &bootstrap), candidate(17, 2, &bootstrap)],
            ),
            (Some(17), vec![message(10, Caption::External)]),
            (Some(10), vec![]),
        ],
        Some(20),
    );
    history.add(1, &bootstrap);
    history.add(2, &bootstrap);
    let report = scan(&mut history, vault, 4).await.unwrap().report();
    assert_eq!(report.state, BootstrapState::PristineVault);
    assert_eq!(report.scanned_messages, 3);
    assert_eq!(report.message_id, Some(17));
    assert_eq!(report.genesis_hash, Some(bootstrap.genesis_hash.into()));
    assert_eq!(history.downloads, 2);
}

#[tokio::test]
async fn overlap_without_progress_and_exhausted_budget_do_not_prove_absence() {
    let vault = VaultId::new_random().into();
    let mut overlap = FakeHistory::new(
        [
            (None, vec![message(7, Caption::External)]),
            (Some(7), vec![message(7, Caption::External)]),
        ],
        Some(7),
    );
    assert!(matches!(
        scan(&mut overlap, vault, 2).await,
        Err(BootstrapError::IncompleteHistory)
    ));
    let mut budget = FakeHistory::new([(None, vec![message(7, Caption::External)])], Some(7));
    assert!(matches!(
        scan(&mut budget, vault, 1).await,
        Err(BootstrapError::IncompleteHistory)
    ));
}

#[tokio::test]
async fn rejects_foreign_invalid_oversized_and_conflicting_bootstraps() {
    let vault = VaultId::new_random().into();
    let first = body(vault);
    let second = body(vault);
    let foreign = body(VaultId::new_random().into());
    let mut history = FakeHistory::new(
        [(
            None,
            vec![candidate(20, 1, &first), candidate(19, 2, &second)],
        )],
        Some(20),
    );
    history.add(1, &first);
    history.add(2, &second);
    assert!(matches!(
        scan(&mut history, vault, 3).await,
        Err(BootstrapError::Conflict)
    ));
    let mut history = FakeHistory::new([(None, vec![candidate(20, 1, &foreign)])], Some(20));
    assert!(matches!(
        scan(&mut history, vault, 3).await,
        Err(BootstrapError::Conflict)
    ));
    assert_eq!(history.downloads, 0);
    // Future protocols are reported as newer.
    let mut history = FakeHistory::new(
        [(None, vec![message(20, Caption::UnknownVersion)])],
        Some(20),
    );
    assert!(matches!(
        scan(&mut history, vault, 3).await,
        Err(BootstrapError::NewerVersion)
    ));
    // A malformed v1 marker stays an archive that cannot be verified.
    let mut history = FakeHistory::new(
        [(None, vec![message(20, Caption::InvalidMarker)])],
        Some(20),
    );
    assert!(matches!(
        scan(&mut history, vault, 3).await,
        Err(BootstrapError::InvalidDocument)
    ));
    let mut oversized = candidate(20, 1, &first);
    oversized.file.as_mut().unwrap().bytes = MAX_CONTROL_DOCUMENT_BYTES + 1;
    let mut history = FakeHistory::new([(None, vec![oversized])], Some(20));
    assert!(matches!(
        scan(&mut history, vault, 3).await,
        Err(BootstrapError::InvalidDocument)
    ));
    assert_eq!(history.downloads, 0);
    let mut invalid = candidate(20, 1, &first);
    invalid.file.as_mut().unwrap().bytes = 3;
    let mut history = FakeHistory::new([(None, vec![invalid])], Some(20));
    history.files.insert(1, b"bad".to_vec());
    assert!(matches!(
        scan(&mut history, vault, 3).await,
        Err(BootstrapError::InvalidDocument)
    ));
}

#[tokio::test]
async fn data_and_events_cannot_make_a_vault_writable_before_replay() {
    let vault = VaultId::new_random().into();
    let bootstrap = body(vault);
    let marker = Caption::Marker(Marker::Event {
        vault_id: vault,
        operation_id: gramvault_domain::OperationId::new_random().into(),
        seq: gramvault_protocol::scalars::WireInt::new(1).unwrap(),
    });
    let mut missing = FakeHistory::new(
        [(None, vec![message(20, marker)]), (Some(20), vec![])],
        Some(20),
    );
    assert_eq!(
        scan(&mut missing, vault, 4).await.unwrap().report().state,
        BootstrapState::MissingBootstrap
    );
    let mut existing = FakeHistory::new(
        [
            (
                None,
                vec![message(20, marker), candidate(19, 1, &bootstrap)],
            ),
            (Some(19), vec![]),
        ],
        Some(20),
    );
    existing.add(1, &bootstrap);
    let report = scan(&mut existing, vault, 4).await.unwrap().report();
    assert_eq!(report.state, BootstrapState::ReplayRequired);
    assert!(!report.write_authorized);
}

/// PERF-02: «Ricostruisci» and the unlock both start the restore from the
/// checkpoint roots found by the scan, newest first, in the vault's chat.
#[tokio::test]
async fn the_scan_offers_its_checkpoints_newest_first() {
    let vault = VaultId::new_random().into();
    let bootstrap = body(vault);
    let root = |message_id| {
        message(
            message_id,
            Caption::Marker(Marker::Checkpoint {
                vault_id: vault,
                checkpoint_id: VaultId::new_random().into(),
            }),
        )
    };
    let part = message(
        25,
        Caption::Marker(Marker::CheckpointPart {
            vault_id: vault,
            checkpoint_id: VaultId::new_random().into(),
            part: gramvault_protocol::scalars::WireInt::new(0).unwrap(),
        }),
    );
    let mut history = FakeHistory::new(
        [
            (
                None,
                vec![root(30), part, root(22), candidate(19, 1, &bootstrap)],
            ),
            (Some(19), vec![]),
        ],
        Some(30),
    );
    history.add(1, &bootstrap);
    let chat = ChatId::new(-100_123).unwrap();
    let found = checkpoint_candidates(
        &scan(&mut history, vault, 4).await.unwrap().checkpoints,
        chat,
    );
    assert_eq!(
        found
            .iter()
            .map(|locator| (locator.chat_id, locator.message_id.get()))
            .collect::<Vec<_>>(),
        vec![(chat, 30), (chat, 22)]
    );
}

#[test]
fn authorization_requires_exact_local_genesis_and_identity() {
    let vault = VaultId::new_random();
    let verified = body(vault.into());
    let selection = Selection {
        account_id: 7,
        chat_id: -10042,
        vault_id: vault.as_uuid(),
    };
    let mut record = VaultRecord {
        vault_id: vault,
        account_id: selection.account_id,
        chat_id: selection.chat_id,
        root_id: verified.bootstrap.root_node_id.into(),
        writer_id: verified.bootstrap.writer_id.into(),
        policy: VaultPolicy::default(),
        head_seq: 0,
        head_hash: verified.genesis_hash.into(),
        read_only: None,
        recipient_sha256: None,
    };
    assert!(validate_local(&record, selection, &verified).is_ok());
    record.head_seq = 1;
    assert!(matches!(
        validate_local(&record, selection, &verified),
        Err(BootstrapError::CatalogMismatch)
    ));
    record.head_seq = 0;
    record.head_hash = Hash256::from_bytes([0; 32]);
    assert!(matches!(
        validate_local(&record, selection, &verified),
        Err(BootstrapError::CatalogMismatch)
    ));
    record.head_hash = verified.genesis_hash.into();
    record.chat_id -= 1;
    assert!(matches!(
        validate_local(&record, selection, &verified),
        Err(BootstrapError::CatalogMismatch)
    ));
}

#[tokio::test]
async fn reopening_accepts_an_advanced_head_but_never_another_identity() {
    let vault = VaultId::new_random();
    let verified = body(vault.into());
    let selection = Selection {
        account_id: 7,
        chat_id: -10042,
        vault_id: vault.as_uuid(),
    };
    let seed = seed_of(selection, &verified).unwrap();
    assert_eq!(seed.vault_id, vault);
    assert_eq!(seed.root_id, NodeId::from(verified.bootstrap.root_node_id));
    assert_eq!(seed.writer_id, WriterId::from(verified.bootstrap.writer_id));
    assert_eq!(seed.genesis_hash, Hash256::from(verified.genesis_hash));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.sqlite3");
    assert!(
        local_identity(&path, selection, &verified)
            .unwrap()
            .is_none()
    );
    let catalog = gramvault_catalog::Catalog::open_with_guard(
        gramvault_catalog::CatalogOptions::new(path.clone(), dir.path().join("backups")),
        WriterLock::acquire(dir.path()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        local_identity(&path, selection, &verified).unwrap(),
        Some(false),
        "a catalog without this vault is not the vault"
    );
    catalog.handle().create_local_vault(seed).await.unwrap();
    assert_eq!(
        local_identity(&path, selection, &verified).unwrap(),
        Some(true)
    );
    let mut record = catalog.handle().vault(vault).await.unwrap();
    record.head_seq = 12;
    record.head_hash = Hash256::from_bytes([9; 32]);
    assert!(validate_identity(&record, selection, &verified).is_ok());
    assert!(matches!(
        validate_local(&record, selection, &verified),
        Err(BootstrapError::CatalogMismatch)
    ));
    record.writer_id = WriterId::new_random();
    assert!(matches!(
        validate_identity(&record, selection, &verified),
        Err(BootstrapError::CatalogMismatch)
    ));
    let other = Selection {
        account_id: 8,
        ..selection
    };
    assert!(matches!(
        local_identity(&path, other, &verified),
        Err(BootstrapError::CatalogMismatch)
    ));
    catalog.close().unwrap();
}

#[test]
fn local_draft_survives_restart_and_cannot_be_reused_in_another_channel() {
    let dir = tempfile::tempdir().unwrap();
    let selection = Selection {
        account_id: 7,
        chat_id: -10042,
        vault_id: Uuid::new_v4(),
    };
    let paths = AppPaths::for_vault(dir.path(), selection.account_id, selection.vault_id).unwrap();
    let first = prepare_draft(
        &paths,
        selection,
        Timestamp::parse("2026-11-07T12:00:00Z").unwrap(),
        None,
    )
    .unwrap();
    let later = Timestamp::parse("2026-11-08T12:00:00Z").unwrap();
    assert_eq!(
        prepare_draft(&paths, selection, later.clone(), None).unwrap(),
        first
    );
    let other = Selection {
        chat_id: -10043,
        ..selection
    };
    assert!(matches!(
        prepare_draft(&paths, other, later.clone(), None),
        Err(BootstrapError::Draft)
    ));
    assert_eq!(
        prepare_draft(&paths, selection, later, None).unwrap(),
        first
    );
    assert!(!paths.catalog.join("catalog.sqlite3").exists());
}

#[test]
fn history_payload_requires_selected_channel_and_confirmed_document() {
    let chat = ChatId::new(-10042).unwrap();
    let bootstrap = body(VaultId::new_random().into());
    let caption = Marker::Bootstrap {
        vault_id: bootstrap.bootstrap.vault_id,
    }
    .to_string();
    let mut raw = json!({"@type":"message","id":17,"chat_id":chat.get(),"content":{"@type":"messageDocument",
        "caption":{"text":caption},"document":{"document":{"@type":"file","id":3,"size":bootstrap.bytes.len()}}}});
    assert!(decode_message(&raw, chat).is_ok());
    assert!(decode_message(&raw, ChatId::new(-10043).unwrap()).is_err());
    raw["sending_state"] = json!({"@type":"messageSendingStatePending"});
    assert!(decode_message(&raw, chat).is_err());
    raw["sending_state"] = Value::Null;
    raw["content"]["caption"]["text"] = json!(true);
    assert!(decode_message(&raw, chat).is_err());
}

#[test]
fn local_sends_are_not_part_of_the_channel_history() {
    let confirmed_message = json!({"@type":"message","id":3,"sending_state":null});
    let pending =
        json!({"@type":"message","id":9,"sending_state":{"@type":"messageSendingStatePending"}});
    let failed =
        json!({"@type":"message","id":8,"sending_state":{"@type":"messageSendingStateFailed"}});
    let page = [pending.clone(), failed.clone(), confirmed_message.clone()];
    let kept = confirmed(&page).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["id"], 3);
    // Only local sends: nothing proves where the history goes on.
    assert!(matches!(
        confirmed(&[pending, failed]),
        Err(BootstrapError::IncompleteHistory)
    ));
    assert!(confirmed(&[]).unwrap().is_empty());
}

#[tokio::test]
async fn the_known_bootstrap_is_verified_again_without_reading_the_history() {
    let vault: WireId = VaultId::new_random().into();
    let bootstrap = body(vault);
    let mut history = FakeHistory::new([], None);
    history.add(5, &bootstrap);
    history.messages.push(candidate(40, 5, &bootstrap));
    let verified = verify_at(&mut history, vault, id(40)).await.unwrap();
    assert_eq!(verified.bytes, bootstrap.bytes);
    assert_eq!((history.pages_read, history.downloads), (0, 1));
}

#[tokio::test]
async fn a_missing_changed_or_foreign_bootstrap_is_never_accepted_by_the_targeted_check() {
    let vault: WireId = VaultId::new_random().into();
    let other: WireId = VaultId::new_random().into();
    let mine = body(vault);
    let foreign = body(other);
    // Deleted: nothing at that id.
    let mut gone = FakeHistory::new([], None);
    assert!(matches!(
        verify_at(&mut gone, vault, id(40)).await,
        Err(BootstrapError::MissingBootstrapDocument)
    ));
    // Replaced by an ordinary message.
    let mut plain = FakeHistory::new([], None);
    plain.messages.push(message(40, Caption::External));
    assert!(matches!(
        verify_at(&mut plain, vault, id(40)).await,
        Err(BootstrapError::MissingBootstrapDocument)
    ));
    // Another vault's bootstrap.
    let mut other_vault = FakeHistory::new([], None);
    other_vault.add(6, &foreign);
    other_vault.messages.push(candidate(40, 6, &foreign));
    assert!(matches!(
        verify_at(&mut other_vault, vault, id(40)).await,
        Err(BootstrapError::Conflict)
    ));
    // Our caption over another vault's bytes.
    let mut swapped = FakeHistory::new([], None);
    swapped.add(7, &foreign);
    let mut item = candidate(40, 7, &mine);
    item.file = Some(FileRef {
        id: 7,
        bytes: foreign.bytes.len() as u64,
    });
    swapped.messages.push(item);
    assert!(verify_at(&mut swapped, vault, id(40)).await.is_err());
    // Bytes that do not parse.
    let mut broken = FakeHistory::new([], None);
    broken.files.insert(8, vec![b'x'; mine.bytes.len()]);
    let mut item = candidate(40, 8, &mine);
    item.file = Some(FileRef {
        id: 8,
        bytes: mine.bytes.len() as u64,
    });
    broken.messages.push(item);
    assert!(matches!(
        verify_at(&mut broken, vault, id(40)).await,
        Err(BootstrapError::InvalidDocument)
    ));
}
