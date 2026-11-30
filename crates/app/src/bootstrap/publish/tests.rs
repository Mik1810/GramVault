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
            caption: Caption::External,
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
                caption: Caption::External,
                file: None,
            }]);
        }
        if !self.file.exists() {
            return Ok(self.creation.then_some(creation).into_iter().collect());
        }
        let draft = ValidatedBootstrap::parse(&fs::read(&self.file).unwrap()).unwrap();
        Ok(vec![HistoryMessage {
            id,
            is_channel_creation: false,
            caption: Caption::Marker(Marker::Bootstrap {
                vault_id: draft.bootstrap.vault_id,
            }),
            file: Some(FileRef {
                id: 1,
                bytes: draft.bytes.len() as u64,
            }),
        }])
    }

    async fn head(&mut self) -> Result<Option<MessageId>, BootstrapError> {
        if self.file.exists() || self.occupied {
            return Ok(MessageId::new(99));
        }
        Ok(self.creation.then(|| MessageId::new(1).unwrap()))
    }

    async fn document(&mut self, file: FileRef) -> Result<Vec<u8>, BootstrapError> {
        assert_eq!(file.id, 1);
        Ok(fs::read(&self.file).unwrap())
    }
}

impl Publisher for Fake {
    async fn submit(&mut self, path: &Path, caption: &str) -> Result<(), BootstrapError> {
        let draft = ValidatedBootstrap::parse(&fs::read(path).unwrap()).unwrap();
        let marker = Marker::Bootstrap {
            vault_id: draft.bootstrap.vault_id,
        };
        assert_eq!(caption, marker.to_string());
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
