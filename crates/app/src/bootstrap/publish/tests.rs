use super::*;

struct Fixture {
    root: tempfile::TempDir,
    paths: AppPaths,
    scope: Scope,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let selection = Selection {
            account_id: 42,
            chat_id: -100123,
            vault_id: Uuid::new_v4(),
        };
        let (paths, scope) = draft_at(root.path(), selection);
        Self { root, paths, scope }
    }

    fn open(&self) -> Publication {
        Publication::open(self.root.path(), self.scope).unwrap()
    }

    fn remote(&self, store_then_timeout: bool) -> Fake {
        Fake {
            file: self.root.path().join("server.json"),
            key: None,
            delay_key: false,
            requests: 0,
            store_then_timeout,
            occupied: false,
            creation: false,
        }
    }
}

fn draft_at(root: &Path, selection: Selection) -> (AppPaths, Scope) {
    let paths = AppPaths::for_vault(root, selection.account_id, selection.vault_id).unwrap();
    let draft = prepare_draft(
        &paths,
        selection,
        Timestamp::parse("2026-11-07T10:00:00Z").unwrap(),
        None,
    )
    .unwrap();
    (
        paths,
        Scope {
            selection,
            genesis_hash: draft.genesis_hash.into(),
        },
    )
}

/// The file represents Telegram's durable state independently of the local
/// attempt marker. The send future can fail after that state has changed.
struct Fake {
    file: PathBuf,
    key: Option<(WireId, WireId, Vec<u8>)>,
    delay_key: bool,
    requests: usize,
    store_then_timeout: bool,
    occupied: bool,
    creation: bool,
}

impl History for Fake {
    async fn message(&mut self, _: MessageId) -> Result<Option<HistoryMessage>, BootstrapError> {
        unreachable!("publication never checks a single message")
    }

    async fn page(
        &mut self,
        before: Option<MessageId>,
    ) -> Result<Vec<HistoryMessage>, BootstrapError> {
        let creation = HistoryMessage {
            id: MessageId::new(1).unwrap(),
            is_channel_creation: true,
            caption: ArchiveCaption::Caption(Caption::External),
            encrypted: false,
            file: None,
        };
        if let Some(before) = before {
            return Ok((self.creation && before.get() > 1)
                .then_some(creation)
                .into_iter()
                .collect());
        }
        let id = MessageId::new(99).unwrap();
        if self.occupied {
            return Ok(vec![HistoryMessage {
                id,
                is_channel_creation: false,
                caption: ArchiveCaption::Caption(Caption::External),
                encrypted: false,
                file: None,
            }]);
        }
        if !self.file.exists() {
            return Ok(self.creation.then_some(creation).into_iter().collect());
        }
        let draft = ValidatedBootstrap::parse_any(&fs::read(&self.file).unwrap()).unwrap();
        let mut page = vec![HistoryMessage {
            id,
            is_channel_creation: false,
            caption: ArchiveCaption::Caption(Caption::Marker(Marker::Bootstrap {
                vault_id: draft.bootstrap.vault_id,
            })),
            encrypted: draft.bootstrap.encryption.is_some(),
            file: Some(FileRef {
                id: 1,
                bytes: draft.bytes.len() as u64,
            }),
        }];
        if let Some((vault_id, key_id, bytes)) = &self.key {
            page.insert(
                0,
                HistoryMessage {
                    id: MessageId::new(100).unwrap(),
                    is_channel_creation: false,
                    caption: ArchiveCaption::Key {
                        vault_id: *vault_id,
                        key_id: *key_id,
                    },
                    encrypted: true,
                    file: Some(FileRef {
                        id: 2,
                        bytes: bytes.len() as u64,
                    }),
                },
            );
        }
        Ok(page)
    }

    async fn head(&mut self) -> Result<Option<MessageId>, BootstrapError> {
        if self.key.is_some() {
            return Ok(MessageId::new(100));
        }
        if self.file.exists() || self.occupied {
            return Ok(MessageId::new(99));
        }
        Ok(self.creation.then(|| MessageId::new(1).unwrap()))
    }

    async fn document(&mut self, file: FileRef) -> Result<Vec<u8>, BootstrapError> {
        match file.id {
            1 => Ok(fs::read(&self.file).unwrap()),
            2 => Ok(self.key.as_ref().unwrap().2.clone()),
            _ => panic!("unexpected remote file"),
        }
    }
}

impl Publisher for Fake {
    async fn submit(&mut self, path: &Path, caption: &str) -> Result<(), BootstrapError> {
        if let Some(MarkerV2::Key { vault_id, key_id }) = Caption::classify_v2(caption) {
            self.requests += 1;
            assert!(path.parent().unwrap().join("key-send-attempt").is_file());
            if !self.delay_key {
                self.key = Some((vault_id, key_id, fs::read(path).unwrap()));
            }
            return Err(RemoteError::Unavailable.into());
        }
        let draft = ValidatedBootstrap::parse_any(&fs::read(path).unwrap()).unwrap();
        let marker = Marker::Bootstrap {
            vault_id: draft.bootstrap.vault_id,
        };
        assert_eq!(
            caption,
            marker.caption(draft.bootstrap.encryption.is_some())
        );
        assert!(
            self.file
                .parent()
                .unwrap()
                .join("bootstrap-locks/-100123/bootstrap-send-attempt.json")
                .is_file()
        );
        self.requests += 1;
        if self.store_then_timeout {
            fs::write(&self.file, draft.bytes).unwrap();
        }
        Err(RemoteError::Unavailable.into())
    }

    async fn refresh(&mut self) -> Result<(), BootstrapError> {
        Ok(())
    }
}

#[tokio::test]
async fn encrypted_publication_reconciles_the_original_key_without_resending() {
    let fixture = Fixture::new();
    let mut publication = fixture.open();
    let vault = publication.draft.bootstrap.vault_id;
    let key_id = WireId::new_random();
    let key = ArchiveKey::generate();
    let created_at = publication.draft.bootstrap.created_at.clone();
    publication.draft = Bootstrap::new_encrypted(
        vault,
        NodeId::new_random().into(),
        WriterId::new_random().into(),
        created_at.clone(),
        &key,
    )
    .encode()
    .unwrap();
    publication.scope.genesis_hash = publication.draft.genesis_hash.into();
    let password = "example-archive-password-123";
    let sealed = KeyDocument {
        vault_id: vault,
        key_id,
        created_at,
        key,
    }
    .seal(SecretString::from(password.to_owned()));
    publication.key_document = Some(PreparedKey {
        id: key_id,
        sealed: sealed.clone(),
    });
    let mut remote = fixture.remote(true);
    remote.delay_key = true;
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::PublicationPending)
    ));
    assert_eq!(remote.requests, 2);
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::PublicationPending)
    ));
    assert_eq!(remote.requests, 2);
    remote.key = Some((vault, key_id, sealed.clone()));
    let receipt = publish_or_reconcile(&mut remote, &publication)
        .await
        .unwrap();
    assert_eq!(receipt.get(), 99);
    assert_eq!(remote.requests, 2);
    assert!(
        KeyDocument::open(
            &sealed,
            SecretString::from(password.to_owned()),
            &publication.draft.bootstrap,
            key_id,
        )
        .is_ok()
    );
    remote.key.as_mut().unwrap().2[0] ^= 1;
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::Conflict)
    ));
}

#[tokio::test]
async fn published_bootstrap_with_lost_response_is_reread_and_seeded_once_across_restart() {
    let fixture = Fixture::new();
    let mut remote = fixture.remote(true);
    remote.creation = true;
    let publication = fixture.open();
    let path = fixture.paths.catalog.join("catalog.sqlite3");
    let message = publish_or_reconcile(&mut remote, &publication)
        .await
        .unwrap();
    assert_eq!(message.get(), 99);
    assert!(!path.exists());
    assert_eq!(remote.requests, 1);
    drop(publication); // Cut after the remote receipt and before any local seed.

    let publication = fixture.open();
    let message = publish_or_reconcile(&mut remote, &publication)
        .await
        .unwrap();
    let verified = publication.draft.clone();
    publication.seed_catalog(message).await.unwrap();
    let reader = CatalogReader::open(&path).unwrap();
    let vault = reader.vault(verified.bootstrap.vault_id.into()).unwrap();
    assert_eq!(vault.head_seq, 0);
    assert_eq!(vault.head_hash, fixture.scope.genesis_hash);
    assert_eq!(vault.root_id, verified.bootstrap.root_node_id.into());
    assert!(
        fixture
            .paths
            .config
            .join("bootstrap-receipt.json")
            .is_file()
    );
    drop(reader);

    let publication = fixture.open();
    let message = publish_or_reconcile(&mut remote, &publication)
        .await
        .unwrap();
    publication.seed_catalog(message).await.unwrap();
    assert_eq!(remote.requests, 1);
}

#[tokio::test]
async fn empty_history_after_timeout_never_resends_even_under_another_vault_id() {
    let fixture = Fixture::new();
    let mut remote = fixture.remote(false);
    let publication = fixture.open();
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::PublicationPending)
    ));
    drop(publication);
    let publication = fixture.open();
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::PublicationPending)
    ));
    drop(publication);
    let other = Selection {
        vault_id: Uuid::new_v4(),
        ..fixture.scope.selection
    };
    let (_, scope) = draft_at(fixture.root.path(), other);
    let other = Publication::open(fixture.root.path(), scope).unwrap();
    assert!(matches!(
        publish_or_reconcile(&mut remote, &other).await,
        Err(BootstrapError::Conflict)
    ));
    assert_eq!(remote.requests, 1);
    assert!(!fixture.paths.catalog.join("catalog.sqlite3").exists());
}

#[tokio::test]
async fn refuses_wrong_confirmation_occupied_history_and_conflicting_bootstrap() {
    let fixture = Fixture::new();
    let incorrect = Scope {
        genesis_hash: Hash256::from_bytes([0; 32]),
        ..fixture.scope
    };
    assert!(matches!(
        Publication::open(fixture.root.path(), incorrect),
        Err(BootstrapError::ConfirmationMismatch)
    ));
    let mut remote = fixture.remote(false);
    let publication = fixture.open();
    remote.occupied = true;
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::ChannelNotEmpty)
    ));
    remote.occupied = false;
    let foreign = Bootstrap::new(
        publication.draft.bootstrap.vault_id,
        NodeId::new_random().into(),
        WriterId::new_random().into(),
        Timestamp::parse("2026-11-07T10:00:00Z").unwrap(),
    )
    .encode()
    .unwrap();
    fs::write(&remote.file, foreign.bytes).unwrap();
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::Conflict)
    ));
    assert!(!publication.attempted().unwrap());
    assert_eq!(remote.requests, 0);
}

#[tokio::test]
async fn cut_after_recording_attempt_before_dispatch_holds_channel_for_reconciliation() {
    let fixture = Fixture::new();
    let mut remote = fixture.remote(false);
    let publication = fixture.open();
    publication.stage().unwrap();
    publication.begin_attempt().unwrap();
    drop(publication);
    let publication = fixture.open();
    assert!(matches!(
        publish_or_reconcile(&mut remote, &publication).await,
        Err(BootstrapError::PublicationPending)
    ));
    assert_eq!(remote.requests, 0);
}
