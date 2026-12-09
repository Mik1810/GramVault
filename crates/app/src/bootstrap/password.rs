use super::{publish::Publisher, *};
use gramvault_protocol::caption::MarkerV2;
use std::sync::Arc;

const CHANGE_FILE: &str = "archive-password-change.json";
const MAX_CHANGE_BYTES: u64 = 4 * MAX_SEALED_KEY_BYTES + 1024;
const DELETE_BATCH: usize = 100;

#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingChange {
    key: PreparedKey,
    previous: Option<MessageId>,
}

trait PasswordHistory: Publisher {
    async fn delete_keys(&mut self, messages: &[i64]) -> Result<(), BootstrapError>;
}

impl PasswordHistory for TdHistory<'_> {
    async fn delete_keys(&mut self, messages: &[i64]) -> Result<(), BootstrapError> {
        self.ensure_current()?;
        self.live.expect_deletion(messages);
        let response = self
            .query(json!({
                "@type": "deleteMessages",
                "chat_id": self.chat.get(),
                "message_ids": messages,
                "revoke": true
            }))
            .await?;
        if response.payload()["@type"] != "ok" {
            return Err(BootstrapError::PasswordCleanupPending);
        }
        Ok(())
    }
}

impl LiveSession {
    pub(crate) async fn change_archive_password(
        &mut self,
        seed: &VaultSeed,
        config: &Path,
        key: Arc<ArchiveKey>,
        password: SecretString,
    ) -> Result<(), BootstrapError> {
        let (initial, authority) = self.scan_selected_bootstrap().await?;
        let (message, bootstrap) = initial
            .bootstrap
            .as_ref()
            .ok_or(BootstrapError::MissingBootstrapDocument)?;
        let verified_seed = seed_of(authority.selection, bootstrap)?;
        if verified_seed.account_id != seed.account_id
            || verified_seed.chat_id != seed.chat_id
            || verified_seed.vault_id != seed.vault_id
            || verified_seed.genesis_hash != seed.genesis_hash
            || !key.belongs_to(&bootstrap.bootstrap)
        {
            return Err(BootstrapError::CatalogMismatch);
        }
        let bootstrap = bootstrap.clone();
        let message = *message;
        let chat = ChatId::new(seed.chat_id).ok_or(BootstrapError::InvalidDocument)?;
        let mut history = TdHistory {
            live: self,
            authority,
            chat,
            upload_copy: None,
        };
        let pending_path = config.join(CHANGE_FILE);
        let previous = initial.keys.first().map(|(message, _, _)| *message);
        let body = bootstrap.bootstrap.clone();
        let pending = history
            .live
            .wait_for_input(tokio::task::spawn_blocking(move || {
                prepare_change(&pending_path, &body, &key, password, previous)
            }))
            .await?
            .map_err(|_| CatalogError::Worker)??;
        let result = publish_change(&mut history, config, &bootstrap, &pending).await;
        if result.is_ok() {
            fs::remove_file(config.join(CHANGE_FILE)).map_err(|_| BootstrapError::Draft)?;
        }
        let authority = history.authority;
        if result.is_ok() {
            self.authorize(authority, message)?;
            self.full_scan_done();
        }
        result
    }
}

fn prepare_change(
    path: &Path,
    bootstrap: &Bootstrap,
    key: &ArchiveKey,
    password: SecretString,
    previous: Option<MessageId>,
) -> Result<PendingChange, BootstrapError> {
    if path.try_exists().map_err(|_| BootstrapError::Draft)? {
        let bytes = read_stable(path, MAX_CHANGE_BYTES).map_err(|_| BootstrapError::Draft)?;
        let pending: PendingChange =
            serde_json::from_slice(&bytes).map_err(|_| BootstrapError::Draft)?;
        password_key(bootstrap, pending.key.id, &pending.key.sealed, password)
            .map_err(|_| BootstrapError::PendingPasswordMismatch)?;
        return Ok(pending);
    }

    let id = WireId::new_random();
    let pending = PendingChange {
        key: PreparedKey {
            id,
            sealed: KeyDocument {
                vault_id: bootstrap.vault_id,
                key_id: id,
                created_at: Timestamp::from_system_time(SystemTime::now())
                    .ok_or(BootstrapError::Draft)?,
                key: recovery_key(bootstrap, key.recovery_key().expose_secret())?,
            }
            .seal(password),
        },
        previous,
    };
    let bytes = serde_json::to_vec(&pending).map_err(|_| BootstrapError::Draft)?;
    persist_once(path, &bytes)?;
    Ok(pending)
}

async fn publish_change(
    history: &mut impl PasswordHistory,
    config: &Path,
    bootstrap: &ValidatedBootstrap,
    pending: &PendingChange,
) -> Result<(), BootstrapError> {
    let vault = bootstrap.bootstrap.vault_id;
    let stage = config.join(format!("{}.age", pending.key.id));
    let mut scan = bounded_scan(history, vault).await?;
    let (mut verified, mut previous) =
        inspect_change(history, &scan, bootstrap, pending, &stage).await?;
    if !verified {
        if !stage.try_exists().map_err(|_| BootstrapError::Draft)? {
            persist_once(&stage, &pending.key.sealed)?;
        }
        if read_stable(&stage, MAX_SEALED_KEY_BYTES).map_err(|_| BootstrapError::Draft)?
            != pending.key.sealed
        {
            return Err(BootstrapError::Draft);
        }
        if history.head().await? != scan.head {
            return Err(BootstrapError::HistoryChanged);
        }
        let caption = MarkerV2::Key {
            vault_id: vault,
            key_id: pending.key.id,
        }
        .to_string();
        // Retries use the same key id and ciphertext. Even a late confirmation
        // can only leave another copy protected by the same new password.
        let _ = history.submit(&stage, &caption).await;
        history
            .refresh()
            .await
            .map_err(|_| BootstrapError::PasswordPublicationPending)?;
        scan = bounded_scan(history, vault).await?;
        (verified, previous) = inspect_change(history, &scan, bootstrap, pending, &stage).await?;
        if !verified {
            return Err(BootstrapError::PasswordPublicationPending);
        }
    }

    for batch in previous.chunks(DELETE_BATCH) {
        if history.head().await? != scan.head {
            return Err(BootstrapError::PasswordCleanupPending);
        }
        history
            .delete_keys(batch)
            .await
            .map_err(|_| BootstrapError::PasswordCleanupPending)?;
    }
    if !previous.is_empty() {
        let scan = bounded_scan(history, vault).await?;
        let (verified, remaining) =
            inspect_change(history, &scan, bootstrap, pending, &stage).await?;
        if !verified || !remaining.is_empty() {
            return Err(BootstrapError::PasswordCleanupPending);
        }
    }
    Ok(())
}

async fn inspect_change(
    history: &mut impl History,
    scan: &Scan,
    bootstrap: &ValidatedBootstrap,
    pending: &PendingChange,
    stage: &Path,
) -> Result<(bool, Vec<i64>), BootstrapError> {
    if !scan
        .bootstrap
        .as_ref()
        .is_some_and(|(_, found)| found.bytes == bootstrap.bytes)
    {
        return Err(BootstrapError::Conflict);
    }
    let mut verified = false;
    let mut previous = Vec::new();
    for &(message, id, file) in &scan.keys {
        if id != pending.key.id {
            if pending
                .previous
                .is_none_or(|last| message.get() > last.get())
            {
                return Err(BootstrapError::HistoryChanged);
            }
            previous.push(message.get());
            continue;
        }
        if file.bytes != pending.key.sealed.len() as u64 {
            return Err(BootstrapError::Conflict);
        }
        // Fetch the confirmed Telegram copy instead of trusting the upload path.
        match fs::remove_file(stage) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(BootstrapError::Draft),
        }
        if history.document(file).await? != pending.key.sealed {
            return Err(BootstrapError::Conflict);
        }
        verified = true;
    }
    Ok((verified, previous))
}
