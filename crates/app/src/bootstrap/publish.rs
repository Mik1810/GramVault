use super::*;
use gramvault_catalog::{Catalog, CatalogOptions};
use gramvault_protocol::caption::MarkerV2;
use gramvault_telegram::documents;
use std::path::PathBuf;

#[derive(Debug, Serialize)]
pub struct BootstrapPublicationReport {
    pub vault_id: Uuid,
    pub message_id: i64,
    pub genesis_hash: Hash256,
    pub write_authorized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    selection: Selection,
    genesis_hash: Hash256,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    scope: Scope,
    message_id: i64,
}

struct Publication {
    paths: AppPaths,
    scope: Scope,
    draft: ValidatedBootstrap,
    key_document: Option<PreparedKey>,
    writer: WriterLock,
    _channel: WriterLock,
    channel_path: PathBuf,
}

pub(crate) fn pending_encrypted_publication(root: &Path, selection: Selection) -> bool {
    let Ok(paths) = AppPaths::for_vault(root, selection.account_id, selection.vault_id) else {
        return false;
    };
    let attempt = root
        .join("bootstrap-locks")
        .join(selection.chat_id.to_string())
        .join("bootstrap-send-attempt.json");
    attempt.is_file()
        && !paths.catalog.join("catalog.sqlite3").exists()
        && read_draft(&paths.config.join("bootstrap-draft.json"), selection)
            .is_ok_and(|(_, key)| key.is_some())
}

impl Publication {
    fn open(root: &Path, scope: Scope) -> Result<Self, BootstrapError> {
        let selection = scope.selection;
        let paths = AppPaths::for_vault(root, selection.account_id, selection.vault_id)?;
        let path = paths.config.join("bootstrap-draft.json");
        let (draft, key_document) = read_draft(&path, selection)?;
        if scope.genesis_hash != Hash256::from(draft.genesis_hash) {
            return Err(BootstrapError::ConfirmationMismatch);
        }
        // Serialize initializations of the same channel even if local callers
        // selected different prospective vault IDs or authenticated profiles.
        let channel_path = root
            .join("bootstrap-locks")
            .join(selection.chat_id.to_string());
        let channel = WriterLock::acquire(&channel_path)?;
        let writer = WriterLock::acquire(&paths.vault_root)?;
        if load_draft(&path, selection)?.bytes != draft.bytes {
            return Err(BootstrapError::Draft);
        }
        if let Some(encryption) = &draft.bootstrap.encryption {
            crate::archive_key::load(
                &paths,
                draft.bootstrap.vault_id.into(),
                encryption.recipient_sha256,
            )
            .map_err(|_| CatalogError::Locked)?
            .ok_or(CatalogError::Locked)?;
        }
        Ok(Self {
            paths,
            scope,
            draft,
            key_document,
            writer,
            _channel: channel,
            channel_path,
        })
    }

    fn attempted(&self) -> Result<bool, BootstrapError> {
        let path = self.channel_path.join("bootstrap-send-attempt.json");
        if !exists(&path)? {
            return Ok(false);
        }
        let bytes = read_stable(&path, 4096).map_err(|_| BootstrapError::Draft)?;
        let scope: Scope = serde_json::from_slice(&bytes).map_err(|_| BootstrapError::Draft)?;
        if scope != self.scope {
            return Err(BootstrapError::Conflict);
        }
        Ok(true)
    }

    fn upload_copy(&self) -> PathBuf {
        self.paths.config.join("bootstrap-upload.json")
    }

    fn stage(&self) -> Result<PathBuf, BootstrapError> {
        let path = self.upload_copy();
        if exists(&path)? {
            if read_stable(&path, MAX_CONTROL_DOCUMENT_BYTES).map_err(|_| BootstrapError::Draft)?
                != self.draft.bytes
            {
                return Err(BootstrapError::Draft);
            }
        } else {
            persist_once(&path, &self.draft.bytes)?;
        }
        Ok(path)
    }

    fn begin_attempt(&self) -> Result<(), BootstrapError> {
        let bytes = serde_json::to_vec(&self.scope).map_err(|_| BootstrapError::Draft)?;
        persist_once(
            &self.channel_path.join("bootstrap-send-attempt.json"),
            &bytes,
        )
    }

    fn record_receipt(&self, message: MessageId) -> Result<(), BootstrapError> {
        let path = self.paths.config.join("bootstrap-receipt.json");
        if exists(&path)? {
            let bytes = read_stable(&path, 4096).map_err(|_| BootstrapError::Draft)?;
            let receipt: Receipt =
                serde_json::from_slice(&bytes).map_err(|_| BootstrapError::Draft)?;
            if receipt.scope != self.scope || MessageId::new(receipt.message_id).is_none() {
                return Err(BootstrapError::Draft);
            }
            return Ok(());
        }
        let receipt = Receipt {
            scope: self.scope,
            message_id: message.get(),
        };
        let bytes = serde_json::to_vec(&receipt).map_err(|_| BootstrapError::Draft)?;
        persist_once(&path, &bytes)
    }

    async fn seed_catalog(self, message: MessageId) -> Result<(), BootstrapError> {
        self.record_receipt(message)?;
        let selection = self.scope.selection;
        let Self {
            paths,
            draft,
            writer,
            _channel,
            ..
        } = self;
        let catalog = tokio::task::spawn_blocking(move || {
            Catalog::open_with_guard(
                CatalogOptions::new(paths.catalog.join("catalog.sqlite3"), paths.backups),
                writer,
            )
        })
        .await
        .map_err(|_| CatalogError::Worker)??;
        let handle = catalog.handle();
        let vault = VaultId::from(draft.bootstrap.vault_id);
        let result = match handle.vault(vault).await {
            Ok(record) => validate_local(&record, selection, &draft),
            Err(CatalogError::NotFound) => match seed_of(selection, &draft) {
                Ok(seed) => handle
                    .create_local_vault(seed)
                    .await
                    .map_err(BootstrapError::from),
                Err(error) => Err(error),
            },
            Err(error) => Err(error.into()),
        };
        let closed = tokio::task::spawn_blocking(move || catalog.close())
            .await
            .map_err(|_| CatalogError::Worker)?;
        result?;
        closed?;
        Ok(())
    }
}

fn exists(path: &Path) -> Result<bool, BootstrapError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(BootstrapError::Draft),
    }
}

pub(super) trait Publisher: History {
    async fn submit(&mut self, path: &Path, caption: &str) -> Result<(), BootstrapError>;
    async fn refresh(&mut self) -> Result<(), BootstrapError>;
}

impl Publisher for TdHistory<'_> {
    async fn submit(&mut self, path: &Path, caption: &str) -> Result<(), BootstrapError> {
        let path = path.to_str().ok_or(BootstrapError::Draft)?;
        let request = Request::new(documents::send_document(self.chat.get(), path, caption))
            .map_err(LiveError::from)?;
        self.ensure_current()?;
        // The RPC result is not a proof. A pending reply, timeout, or early
        // update is always reconciled via the same history and byte checks.
        let response = self.live.perform(request).await?;
        if response.payload()["sending_state"]["@type"] == "messageSendingStatePending" {
            self.live
                .wait_for_input(tokio::time::sleep(Duration::from_secs(1)))
                .await?;
        }
        Ok(())
    }

    async fn refresh(&mut self) -> Result<(), BootstrapError> {
        let next = self.live.selected_bootstrap_authority()?;
        if next.selection != self.authority.selection {
            return Err(SessionError::StaleDestination.into());
        }
        self.authority = next;
        Ok(())
    }
}

fn verified_receipt(
    scan: Scan,
    draft: &ValidatedBootstrap,
) -> Result<Option<MessageId>, BootstrapError> {
    if scan.has_journal {
        return Err(BootstrapError::ChannelNotEmpty);
    }
    if let Some((id, existing)) = scan.bootstrap {
        if existing.bytes != draft.bytes {
            return Err(BootstrapError::Conflict);
        }
        return Ok(Some(id));
    }
    if !scan.is_empty_for_bootstrap() {
        return Err(BootstrapError::ChannelNotEmpty);
    }
    Ok(None)
}

async fn publish_or_reconcile(
    history: &mut impl Publisher,
    publication: &Publication,
) -> Result<MessageId, BootstrapError> {
    let draft = &publication.draft;
    let vault = draft.bootstrap.vault_id;
    let attempted = publication.attempted()?;
    let scan = bounded_scan(history, vault).await?;
    let head = scan.head;
    if let Some(message) = verified_receipt(scan, draft)? {
        publish_key(history, publication).await?;
        return Ok(message);
    }
    if attempted || exists(&publication.paths.config.join("bootstrap-receipt.json"))? {
        return Err(BootstrapError::PublicationPending);
    }
    if exists(&publication.paths.catalog.join("catalog.sqlite3"))? {
        return Err(BootstrapError::CatalogMismatch);
    }
    let path = publication.stage()?;
    if history.head().await? != head {
        return Err(BootstrapError::HistoryChanged);
    }
    let caption =
        Marker::Bootstrap { vault_id: vault }.caption(draft.bootstrap.encryption.is_some());
    publication.begin_attempt()?;
    let _ = history.submit(&path, &caption).await;
    history
        .refresh()
        .await
        .map_err(|_| BootstrapError::PublicationPending)?;
    let scanned = bounded_scan(history, vault)
        .await
        .map_err(|error| match error {
            BootstrapError::Session(_)
            | BootstrapError::Live(_)
            | BootstrapError::Remote(_)
            | BootstrapError::IncompleteHistory
            | BootstrapError::HistoryChanged => BootstrapError::PublicationPending,
            error => error,
        })?;
    let message = verified_receipt(scanned, draft)?.ok_or(BootstrapError::PublicationPending)?;
    publish_key(history, publication).await?;
    Ok(message)
}

/// Reconciles the immutable key document before the catalog makes the new
/// archive available. A lost send response never permits another send.
async fn publish_key(
    history: &mut impl Publisher,
    publication: &Publication,
) -> Result<(), BootstrapError> {
    let Some(key) = &publication.key_document else {
        return Ok(());
    };
    let vault = publication.draft.bootstrap.vault_id;
    let stage = publication.paths.config.join(format!("{}.age", key.id));
    let attempt = publication.paths.config.join("key-send-attempt");
    let scan = bounded_scan(history, vault).await?;
    let head = scan.head;
    if verify_key(history, scan, key, &stage, &publication.draft).await? {
        return Ok(());
    }
    if exists(&attempt)? {
        return Err(BootstrapError::PublicationPending);
    }
    if exists(&stage)? {
        if read_stable(&stage, MAX_CONTROL_DOCUMENT_BYTES).map_err(|_| BootstrapError::Draft)?
            != key.sealed
        {
            return Err(BootstrapError::Draft);
        }
    } else {
        persist_once(&stage, &key.sealed)?;
    }
    if history.head().await? != head {
        return Err(BootstrapError::HistoryChanged);
    }
    persist_once(&attempt, key.id.to_string().as_bytes())?;
    let caption = MarkerV2::Key {
        vault_id: vault,
        key_id: key.id,
    }
    .to_string();
    let _ = history.submit(&stage, &caption).await;
    history
        .refresh()
        .await
        .map_err(|_| BootstrapError::PublicationPending)?;
    let scan = match bounded_scan(history, vault).await {
        Ok(scan) => scan,
        Err(
            BootstrapError::IncompleteHistory
            | BootstrapError::HistoryChanged
            | BootstrapError::Live(_)
            | BootstrapError::Session(_)
            | BootstrapError::Remote(_),
        ) => return Err(BootstrapError::PublicationPending),
        Err(error) => return Err(error),
    };
    if verify_key(history, scan, key, &stage, &publication.draft).await? {
        Ok(())
    } else {
        Err(BootstrapError::PublicationPending)
    }
}

async fn verify_key(
    history: &mut impl Publisher,
    scan: Scan,
    key: &PreparedKey,
    stage: &Path,
    draft: &ValidatedBootstrap,
) -> Result<bool, BootstrapError> {
    if !scan
        .bootstrap
        .as_ref()
        .is_some_and(|(_, bootstrap)| bootstrap.bytes == draft.bytes)
        || scan.has_journal
    {
        return Err(BootstrapError::Conflict);
    }
    if scan.keys.is_empty() {
        return Ok(false);
    }
    // TDLib may still point at the local upload; read the remote copy.
    match fs::remove_file(stage) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(BootstrapError::Draft),
    }
    for (_, id, file) in scan.keys {
        if id != key.id
            || file.bytes != key.sealed.len() as u64
            || history.document(file).await? != key.sealed
        {
            return Err(BootstrapError::Conflict);
        }
    }
    Ok(true)
}

impl LiveSession {
    /// Publish the exact local draft after explicit confirmation of chat and
    /// hash. After any possible dispatch this command only reconciles history.
    pub async fn publish_bootstrap(
        &mut self,
        data_root: &Path,
        confirm_chat_id: i64,
        genesis_hash: &str,
    ) -> Result<BootstrapPublicationReport, BootstrapError> {
        let authority = self.selected_bootstrap_authority()?;
        let selection = authority.selection;
        if confirm_chat_id != selection.chat_id {
            return Err(BootstrapError::ConfirmationMismatch);
        }
        let genesis_hash = genesis_hash
            .parse()
            .map_err(|_| BootstrapError::ConfirmationMismatch)?;
        let scope = Scope {
            selection,
            genesis_hash,
        };
        let root = data_root.to_owned();
        let open = tokio::task::spawn_blocking(move || Publication::open(&root, scope));
        let publication = self
            .wait_for_input(open)
            .await?
            .map_err(|_| CatalogError::Worker)??;
        let chat = ChatId::new(selection.chat_id).ok_or(BootstrapError::InvalidDocument)?;
        let upload_copy = publication.upload_copy();
        let mut history = TdHistory {
            live: self,
            authority,
            chat,
            upload_copy: Some(&upload_copy),
        };
        let message = publish_or_reconcile(&mut history, &publication).await?;
        let authority = history.authority;
        self.wait_for_input(publication.seed_catalog(message))
            .await??;
        self.drain_updates()?;
        self.apply_bootstrap_authority(
            authority,
            BootstrapEvidence::ExistingValidated {
                vault_id: selection.vault_id,
            },
        )?;
        Ok(BootstrapPublicationReport {
            vault_id: selection.vault_id,
            message_id: message.get(),
            genesis_hash,
            write_authorized: true,
        })
    }
}

#[cfg(test)]
mod tests;
