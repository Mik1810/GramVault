use super::*;
use gramvault_domain::{NodeId, WriterId};

struct Fake {
    bootstrap: ValidatedBootstrap,
    keys: Vec<(i32, WireId, Vec<u8>)>,
    confirm_send: bool,
    fail_delete: bool,
    submitted: usize,
    deleted: Vec<i64>,
}

impl History for Fake {
    async fn page(
        &mut self,
        before: Option<MessageId>,
    ) -> Result<Vec<HistoryMessage>, BootstrapError> {
        if before.is_some() {
            return Ok(vec![]);
        }
        let vault_id = self.bootstrap.bootstrap.vault_id;
        let mut page: Vec<_> = self
            .keys
            .iter()
            .rev()
            .map(|(message, key_id, bytes)| HistoryMessage {
                id: MessageId::new(i64::from(*message)).unwrap(),
                is_channel_creation: false,
                caption: ArchiveCaption::Key {
                    vault_id,
                    key_id: *key_id,
                },
                encrypted: true,
                file: Some(FileRef {
                    id: *message,
                    bytes: bytes.len() as u64,
                }),
            })
            .collect();
        page.push(HistoryMessage {
            id: MessageId::new(1).unwrap(),
            is_channel_creation: false,
            caption: ArchiveCaption::Caption(Caption::Marker(Marker::Bootstrap { vault_id })),
            encrypted: true,
            file: Some(FileRef {
                id: 1,
                bytes: self.bootstrap.bytes.len() as u64,
            }),
        });
        Ok(page)
    }

    async fn head(&mut self) -> Result<Option<MessageId>, BootstrapError> {
        Ok(MessageId::new(i64::from(
            self.keys.last().map_or(1, |(id, _, _)| *id),
        )))
    }

    async fn document(&mut self, file: FileRef) -> Result<Vec<u8>, BootstrapError> {
        if file.id == 1 {
            return Ok(self.bootstrap.bytes.clone());
        }
        Ok(self
            .keys
            .iter()
            .find(|(id, _, _)| *id == file.id)
            .unwrap()
            .2
            .clone())
    }

    async fn message(&mut self, _: MessageId) -> Result<Option<HistoryMessage>, BootstrapError> {
        unreachable!("password changes use a complete history scan")
    }
}

impl Publisher for Fake {
    async fn submit(&mut self, path: &Path, caption: &str) -> Result<(), BootstrapError> {
        self.submitted += 1;
        let Some(MarkerV2::Key { vault_id, key_id }) = Caption::classify_v2(caption) else {
            panic!("expected an encrypted key document");
        };
        assert_eq!(vault_id, self.bootstrap.bootstrap.vault_id);
        if self.confirm_send {
            self.keys.push((3, key_id, fs::read(path).unwrap()));
        }
        Err(RemoteError::Unavailable.into())
    }

    async fn refresh(&mut self) -> Result<(), BootstrapError> {
        Ok(())
    }
}

impl PasswordHistory for Fake {
    async fn delete_keys(&mut self, messages: &[i64]) -> Result<(), BootstrapError> {
        self.deleted.extend_from_slice(messages);
        if self.fail_delete {
            return Err(RemoteError::Unavailable.into());
        }
        self.keys
            .retain(|(id, _, _)| !messages.contains(&i64::from(*id)));
        Ok(())
    }
}

fn fixture() -> (tempfile::TempDir, Fake, ArchiveKey) {
    let key = ArchiveKey::generate();
    let bootstrap = Bootstrap::new_encrypted(
        WireId::new_random(),
        NodeId::new_random().into(),
        WriterId::new_random().into(),
        Timestamp::parse("2026-12-08T11:00:00Z").unwrap(),
        &key,
    )
    .encode()
    .unwrap();
    let fake = Fake {
        bootstrap,
        keys: vec![(2, WireId::new_random(), vec![1, 2, 3])],
        confirm_send: false,
        fail_delete: false,
        submitted: 0,
        deleted: vec![],
    };
    (tempfile::tempdir().unwrap(), fake, key)
}

#[tokio::test]
async fn waits_for_verified_key_and_resumes_cleanup_without_resending() {
    let (config, mut history, key) = fixture();
    let bootstrap = history.bootstrap.clone();
    let path = config.path().join(CHANGE_FILE);
    let password = || SecretString::from("new synthetic password".to_owned());
    let pending = prepare_change(
        &path,
        &bootstrap.bootstrap,
        &key,
        password(),
        MessageId::new(2),
    )
    .unwrap();

    assert!(matches!(
        publish_change(&mut history, config.path(), &bootstrap, &pending).await,
        Err(BootstrapError::PasswordPublicationPending)
    ));
    assert!(history.deleted.is_empty());
    assert_eq!(history.submitted, 1);

    // The send was confirmed late and the first attempt at cleanup was interrupted.
    history
        .keys
        .push((3, pending.key.id, pending.key.sealed.clone()));
    history.fail_delete = true;
    let retry = prepare_change(
        &path,
        &bootstrap.bootstrap,
        &key,
        password(),
        MessageId::new(3),
    )
    .unwrap();
    assert_eq!(retry.key.id, pending.key.id);
    assert!(matches!(
        publish_change(&mut history, config.path(), &bootstrap, &retry).await,
        Err(BootstrapError::PasswordCleanupPending)
    ));
    assert_eq!(history.keys.len(), 2);

    history.fail_delete = false;
    publish_change(&mut history, config.path(), &bootstrap, &retry)
        .await
        .unwrap();
    assert_eq!(history.submitted, 1);
    assert_eq!(history.deleted, vec![2, 2]);
    let [(_, id, sealed)] = &history.keys[..] else {
        panic!("only the replacement key should remain")
    };
    assert_eq!(
        password_key(&bootstrap.bootstrap, *id, sealed, password())
            .unwrap()
            .recipient_sha256(),
        key.recipient_sha256()
    );
}

#[tokio::test]
async fn conflicting_remote_key_keeps_every_document() {
    let (config, mut history, key) = fixture();
    let bootstrap = history.bootstrap.clone();
    let pending = prepare_change(
        &config.path().join(CHANGE_FILE),
        &bootstrap.bootstrap,
        &key,
        SecretString::from("new synthetic password".to_owned()),
        MessageId::new(2),
    )
    .unwrap();
    history.keys.push((3, WireId::new_random(), vec![4, 5, 6]));
    assert!(matches!(
        publish_change(&mut history, config.path(), &bootstrap, &pending).await,
        Err(BootstrapError::HistoryChanged)
    ));
    assert!(history.deleted.is_empty());
    assert_eq!(history.submitted, 0);
}
