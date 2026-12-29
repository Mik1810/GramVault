//! One bounded, read-only bootstrap inspection of the selected channel.
use crate::{
    live_session::{LiveError, LiveSession},
    remote::RemoteError,
    session::{BootstrapEvidence, ChannelAuthority, Selection, SessionError},
    transfers::{download_cached, read_stable},
};
use gramvault_catalog::{CatalogError, CatalogReader, VaultRecord, VaultSeed};
use gramvault_domain::{Hash256, NodeId, VaultId, VaultPolicy, WriterId};
use gramvault_platform::{
    lock::{LockError, WriterLock},
    paths::{AppPaths, PathError},
};
use gramvault_protocol::{
    caption::{ArchiveCaption, Caption, Marker},
    crypto::{ArchiveKey, ExposeSecret, KeyDocument, MAX_SEALED_KEY_BYTES, SecretString},
    limits::MAX_CONTROL_DOCUMENT_BYTES,
    scalars::{ChatId, MessageId, Timestamp, WireId},
    wire::{Bootstrap, ValidatedBootstrap},
};
use gramvault_telegram::requests::Request;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    time::{Duration, SystemTime},
};
use uuid::Uuid;

const MAX_PAGES: usize = 200;
const PAGE_SIZE: usize = 100;

mod password;
mod publish;
pub use publish::BootstrapPublicationReport;
pub(crate) use publish::pending_encrypted_publication;

#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Live(#[from] LiveError),
    #[error(transparent)]
    Remote(#[from] RemoteError),
    #[error(transparent)]
    Paths(#[from] PathError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error("invalid channel history or bootstrap document")]
    InvalidDocument,
    /// A document of a later protocol (`GV2` before encrypted archives are
    /// read, `GV3` and later after): the archive is never opened, and the
    /// user is told to update (#90).
    #[error("the channel holds an archive of a newer GramVault")]
    NewerVersion,
    #[error("channel contains a different vault or conflicting bootstrap bytes")]
    Conflict,
    #[error("channel history did not reach a verifiable end")]
    IncompleteHistory,
    #[error("channel history changed during inspection")]
    HistoryChanged,
    #[error("local catalog identity differs from the verified bootstrap")]
    CatalogMismatch,
    #[error("only a channel verified as empty can have an initialization draft")]
    ChannelNotEmpty,
    #[error("local bootstrap draft is invalid, unreadable or belongs to another selection")]
    Draft,
    #[error("publication confirmation does not match the selected channel and draft hash")]
    ConfirmationMismatch,
    #[error(
        "bootstrap publication is unconfirmed; run the same command to reconcile without resending"
    )]
    PublicationPending,
    #[error("the channel has no verified bootstrap for the selected vault")]
    MissingBootstrapDocument,
    #[error("the channel has no usable password-wrapped archive key")]
    MissingKeyDocument,
    #[error("Telegram has not yet confirmed the replacement key document")]
    PasswordPublicationPending,
    #[error("the replacement key document is confirmed, but older key documents remain")]
    PasswordCleanupPending,
    #[error("retry using the same new password as the pending change")]
    PendingPasswordMismatch,
    #[error("the selected archive is not encrypted")]
    ArchiveNotEncrypted,
    #[error("no local catalog for this vault: adopt it explicitly from the channel")]
    NoLocalCatalog,
    #[error("a local catalog already exists for this vault: open it instead")]
    CatalogExists,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapState {
    EmptyChannel,
    OccupiedChannel,
    PristineVault,
    ReplayRequired,
    MissingBootstrap,
}

#[derive(Debug, Serialize)]
pub struct BootstrapReport {
    pub state: BootstrapState,
    pub scanned_messages: usize,
    pub vault_id: Option<Uuid>,
    pub message_id: Option<i64>,
    pub genesis_hash: Option<Hash256>,
    pub encrypted: bool,
    pub write_authorized: bool,
}

#[derive(Debug, Serialize)]
pub struct BootstrapDraftReport {
    pub vault_id: Uuid,
    pub genesis_hash: Hash256,
    pub write_authorized: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftFile {
    format_version: u8,
    selection: Selection,
    wire_json: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_document: Option<PreparedKey>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparedKey {
    id: WireId,
    sealed: Vec<u8>,
}

struct Scan {
    messages: usize,
    creation_events: usize,
    head: Option<MessageId>,
    has_journal: bool,
    bootstrap: Option<(MessageId, ValidatedBootstrap)>,
    keys: Vec<(MessageId, WireId, FileRef)>,
    checkpoints: Vec<MessageId>,
}

/// The checkpoint roots a scan found, newest first: the restore tries them
/// in this order and falls back to the bootstrap when none is valid.
fn checkpoint_candidates(
    checkpoints: &[MessageId],
    chat: ChatId,
) -> Vec<gramvault_protocol::scalars::RemoteLocator> {
    checkpoints
        .iter()
        .map(|&message_id| gramvault_protocol::scalars::RemoteLocator {
            chat_id: chat,
            message_id,
        })
        .collect()
}

pub(crate) enum UnlockCredential {
    Password(SecretString),
    RecoveryKey(SecretString),
}

pub(crate) struct UnlockedArchive {
    pub seed: VaultSeed,
    pub key: ArchiveKey,
    pub existing: bool,
    pub checkpoints: Vec<gramvault_protocol::scalars::RemoteLocator>,
}

struct HistoryMessage {
    id: MessageId,
    is_channel_creation: bool,
    caption: ArchiveCaption,
    encrypted: bool,
    file: Option<FileRef>,
}

#[derive(Clone, Copy)]
struct FileRef {
    id: i32,
    bytes: u64,
}

trait History {
    async fn page(
        &mut self,
        before: Option<MessageId>,
    ) -> Result<Vec<HistoryMessage>, BootstrapError>;
    async fn head(&mut self) -> Result<Option<MessageId>, BootstrapError>;
    async fn document(&mut self, file: FileRef) -> Result<Vec<u8>, BootstrapError>;
    /// One confirmed message by id; `None` when it does not exist.
    async fn message(&mut self, id: MessageId) -> Result<Option<HistoryMessage>, BootstrapError>;
}

/// Verifies the known bootstrap message again without reading the history:
/// the message must still be a confirmed bootstrap marker of `vault` whose
/// document parses as a valid bootstrap of the same vault.
async fn verify_at(
    history: &mut impl History,
    vault: WireId,
    id: MessageId,
) -> Result<ValidatedBootstrap, BootstrapError> {
    let message = history
        .message(id)
        .await?
        .ok_or(BootstrapError::MissingBootstrapDocument)?;
    if message.id != id {
        return Err(BootstrapError::InvalidDocument);
    }
    match message.caption {
        ArchiveCaption::Caption(Caption::Marker(Marker::Bootstrap { vault_id }))
            if vault_id == vault => {}
        ArchiveCaption::Caption(Caption::Marker(Marker::Bootstrap { .. })) => {
            return Err(BootstrapError::Conflict);
        }
        _ => return Err(BootstrapError::MissingBootstrapDocument),
    }
    let file = message
        .file
        .filter(|file| (1..=MAX_CONTROL_DOCUMENT_BYTES).contains(&file.bytes))
        .ok_or(BootstrapError::InvalidDocument)?;
    let bytes = history.document(file).await?;
    if bytes.len() as u64 != file.bytes {
        return Err(BootstrapError::InvalidDocument);
    }
    let verified = parse_bootstrap(&bytes, message.encrypted)?;
    if verified.bootstrap.vault_id != vault {
        return Err(BootstrapError::Conflict);
    }
    Ok(verified)
}

fn parse_bootstrap(bytes: &[u8], encrypted: bool) -> Result<ValidatedBootstrap, BootstrapError> {
    let verified = ValidatedBootstrap::parse_any(bytes).map_err(|error| match error {
        gramvault_protocol::ProtocolError::UnknownProtocolVersion { .. } => {
            BootstrapError::NewerVersion
        }
        _ => BootstrapError::InvalidDocument,
    })?;
    if verified.bootstrap.encryption.is_some() != encrypted {
        return Err(BootstrapError::InvalidDocument);
    }
    Ok(verified)
}

async fn scan(
    history: &mut impl History,
    vault: WireId,
    budget: usize,
) -> Result<Scan, BootstrapError> {
    let mut before = None;
    let mut result = Scan {
        messages: 0,
        creation_events: 0,
        head: None,
        has_journal: false,
        bootstrap: None,
        keys: Vec::new(),
        checkpoints: Vec::new(),
    };
    let mut protocol = None;
    for index in 0..budget {
        let page = history.page(before).await?;
        if page.len() > PAGE_SIZE {
            return Err(BootstrapError::InvalidDocument);
        }
        if index == 0 {
            result.head = page.first().map(|item| item.id);
        }
        if page.is_empty() {
            if history.head().await? != result.head {
                return Err(BootstrapError::HistoryChanged);
            }
            return Ok(result);
        }
        let mut previous: Option<MessageId> = None;
        let mut oldest = None;
        for item in page {
            let id = item.id;
            if previous.is_some_and(|previous| id.get() >= previous.get())
                || before.is_some_and(|before| id.get() > before.get())
            {
                return Err(BootstrapError::InvalidDocument);
            }
            previous = Some(id);
            if Some(id) == before {
                continue;
            }
            oldest = Some(id);
            result.messages += 1;
            result.creation_events += usize::from(item.is_channel_creation);
            let caption = match item.caption {
                ArchiveCaption::Caption(caption) => caption,
                ArchiveCaption::Key { vault_id, key_id } => {
                    if vault_id != vault || protocol == Some(false) {
                        return Err(BootstrapError::Conflict);
                    }
                    protocol = Some(true);
                    if let Some(file) = item
                        .file
                        .filter(|file| (1..=MAX_SEALED_KEY_BYTES).contains(&file.bytes))
                    {
                        result.keys.push((id, key_id, file));
                    }
                    continue;
                }
            };
            if matches!(caption, Caption::Marker(_)) {
                if protocol.is_some_and(|version| version != item.encrypted) {
                    return Err(BootstrapError::Conflict);
                }
                protocol = Some(item.encrypted);
            }
            match caption {
                Caption::External => {}
                Caption::InvalidMarker => return Err(BootstrapError::InvalidDocument),
                Caption::UnknownVersion => return Err(BootstrapError::NewerVersion),
                Caption::Marker(marker) if marker.vault_id() != vault => {
                    return Err(BootstrapError::Conflict);
                }
                Caption::Marker(Marker::Bootstrap { .. }) => {
                    let file = item
                        .file
                        .filter(|file| (1..=MAX_CONTROL_DOCUMENT_BYTES).contains(&file.bytes))
                        .ok_or(BootstrapError::InvalidDocument)?;
                    let bytes = history.document(file).await?;
                    if bytes.len() as u64 != file.bytes {
                        return Err(BootstrapError::InvalidDocument);
                    }
                    let verified = parse_bootstrap(&bytes, item.encrypted)?;
                    if verified.bootstrap.vault_id != vault
                        || result
                            .bootstrap
                            .as_ref()
                            .is_some_and(|(_, previous)| previous.bytes != verified.bytes)
                    {
                        return Err(BootstrapError::Conflict);
                    }
                    // Keep the oldest confirmed locator for identical copies.
                    result.bootstrap = Some((id, verified));
                }
                Caption::Marker(marker) => {
                    if matches!(marker, Marker::Checkpoint { .. }) {
                        result.checkpoints.push(id);
                    }
                    result.has_journal = true;
                }
            }
        }
        before = Some(oldest.ok_or(BootstrapError::IncompleteHistory)?);
    }
    Err(BootstrapError::IncompleteHistory)
}

impl Scan {
    fn is_empty_for_bootstrap(&self) -> bool {
        self.messages == self.creation_events && self.creation_events <= 1
    }

    fn report(&self) -> BootstrapReport {
        let state = if self.has_journal && self.bootstrap.is_none() {
            BootstrapState::MissingBootstrap
        } else if self.has_journal {
            BootstrapState::ReplayRequired
        } else if self.bootstrap.is_some() {
            BootstrapState::PristineVault
        } else if self.is_empty_for_bootstrap() {
            BootstrapState::EmptyChannel
        } else {
            BootstrapState::OccupiedChannel
        };
        BootstrapReport {
            state,
            scanned_messages: self.messages,
            vault_id: self
                .bootstrap
                .as_ref()
                .map(|(_, value)| *value.bootstrap.vault_id.as_uuid()),
            message_id: self.bootstrap.as_ref().map(|(message, _)| message.get()),
            genesis_hash: self
                .bootstrap
                .as_ref()
                .map(|(_, value)| value.genesis_hash.into()),
            encrypted: self
                .bootstrap
                .as_ref()
                .is_some_and(|(_, value)| value.bootstrap.encryption.is_some()),
            write_authorized: false,
        }
    }
}

struct TdHistory<'a> {
    live: &'a mut LiveSession,
    authority: ChannelAuthority,
    chat: ChatId,
    upload_copy: Option<&'a Path>,
}

impl TdHistory<'_> {
    fn ensure_current(&mut self) -> Result<(), BootstrapError> {
        self.live.drain_updates()?;
        self.live
            .session()
            .validate_channel_authority(self.authority)?;
        Ok(())
    }

    async fn query(
        &mut self,
        request: Value,
    ) -> Result<gramvault_telegram::requests::Response, BootstrapError> {
        self.ensure_current()?;
        let request = Request::new(request).map_err(LiveError::from)?;
        let response = self.live.perform(request).await?;
        self.ensure_current()?;
        Ok(response)
    }
}

impl History for TdHistory<'_> {
    async fn page(
        &mut self,
        before: Option<MessageId>,
    ) -> Result<Vec<HistoryMessage>, BootstrapError> {
        let response = self.query(json!({"@type":"getChatHistory", "chat_id":self.chat.get(),
            "from_message_id":before.map_or(0, MessageId::get),"offset":0,"limit":PAGE_SIZE,"only_local":false})).await?;
        let response = response.payload();
        if response["@type"] != "messages" {
            return Err(BootstrapError::InvalidDocument);
        }
        let messages = response["messages"]
            .as_array()
            .filter(|items| items.len() <= PAGE_SIZE)
            .ok_or(BootstrapError::InvalidDocument)?;
        confirmed(messages)?
            .into_iter()
            .map(|message| decode_message(message, self.chat))
            .collect()
    }

    async fn head(&mut self) -> Result<Option<MessageId>, BootstrapError> {
        let response = self
            .query(json!({"@type":"getChat","chat_id":self.chat.get()}))
            .await?;
        let chat = response.payload();
        if chat["@type"] != "chat" || chat["id"].as_i64() != Some(self.chat.get()) {
            return Err(BootstrapError::InvalidDocument);
        }
        match chat.get("last_message") {
            None | Some(Value::Null) => Ok(None),
            // A local send (pending or failed) is not the server's head: take
            // the newest confirmed message instead.
            Some(value) if !value["sending_state"].is_null() => {
                Ok(self.page(None).await?.first().map(|message| message.id))
            }
            Some(value) => Ok(Some(decode_message(value, self.chat)?.id)),
        }
    }

    async fn message(&mut self, id: MessageId) -> Result<Option<HistoryMessage>, BootstrapError> {
        let response = self
            .query(json!({"@type":"getMessage","chat_id":self.chat.get(),"message_id":id.get()}))
            .await?;
        let message = response.payload();
        if message["@type"] != "message" {
            return Ok(None);
        }
        decode_message(message, self.chat).map(Some)
    }

    async fn document(&mut self, file: FileRef) -> Result<Vec<u8>, BootstrapError> {
        self.ensure_current()?;
        if let Some(path) = self.upload_copy.take() {
            // History already supplied a final bootstrap message for this vault.
            // Drop our staging copy so TDLib fetches the remote document instead
            // of reporting the original upload path as already downloaded.
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(BootstrapError::Draft),
            }
        }
        let path = download_cached(self.live, file.id, file.bytes, file.bytes, true).await?;
        let work = tokio::task::spawn_blocking(move || read_stable(&path, file.bytes));
        let bytes = self
            .live
            .wait_for_input(work)
            .await?
            .map_err(|_| RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)?;
        self.ensure_current()?;
        Ok(bytes)
    }
}

/// Messages confirmed by the server. Local sends still pending, or failed and
/// left in the chat, are not part of the channel history and are skipped; a
/// page made only of them proves nothing about what lies below, so it stays
/// an incomplete history.
fn confirmed(messages: &[Value]) -> Result<Vec<&Value>, BootstrapError> {
    let kept: Vec<&Value> = messages
        .iter()
        .filter(|message| message["sending_state"].is_null())
        .collect();
    if kept.is_empty() && !messages.is_empty() {
        return Err(BootstrapError::IncompleteHistory);
    }
    Ok(kept)
}

fn decode_message(message: &Value, chat: ChatId) -> Result<HistoryMessage, BootstrapError> {
    let id = message["id"]
        .as_i64()
        .and_then(MessageId::new)
        .ok_or(BootstrapError::InvalidDocument)?;
    if message["@type"] != "message" || message["chat_id"].as_i64() != Some(chat.get()) {
        return Err(BootstrapError::InvalidDocument);
    }
    if !message["sending_state"].is_null() {
        return Err(BootstrapError::IncompleteHistory);
    }
    let content = &message["content"];
    if content["@type"].as_str().is_none() {
        return Err(BootstrapError::InvalidDocument);
    }
    let text = if content["@type"] == "messageDocument" {
        match content.get("caption") {
            None | Some(Value::Null) => "",
            Some(Value::Object(caption)) => match caption.get("text") {
                None => "",
                Some(Value::String(text)) => text,
                _ => return Err(BootstrapError::InvalidDocument),
            },
            _ => return Err(BootstrapError::InvalidDocument),
        }
    } else {
        ""
    };
    let encrypted = text.starts_with("GV2 ");
    let caption = Caption::for_archive(text, encrypted);
    let file = if matches!(
        caption,
        ArchiveCaption::Caption(Caption::Marker(Marker::Bootstrap { .. }))
            | ArchiveCaption::Key { .. }
    ) {
        let file = &content["document"]["document"];
        let id = file["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)
            .ok_or(BootstrapError::InvalidDocument)?;
        let bytes = file["size"]
            .as_u64()
            .ok_or(BootstrapError::InvalidDocument)?;
        if file["@type"] != "file" {
            return Err(BootstrapError::InvalidDocument);
        }
        Some(FileRef { id, bytes })
    } else {
        None
    };
    Ok(HistoryMessage {
        id,
        is_channel_creation: content["@type"] == "messageSupergroupChatCreate",
        caption,
        encrypted,
        file,
    })
}

impl LiveSession {
    /// Inspect a production channel selected explicitly by this profile.
    /// This command neither publishes a bootstrap nor creates a local catalog.
    pub async fn check_bootstrap(
        &mut self,
        data_root: &Path,
    ) -> Result<BootstrapReport, BootstrapError> {
        let (result, authority) = self.scan_selected_bootstrap().await?;
        let selection = authority.selection;
        let mut report = result.report();
        if report.state == BootstrapState::PristineVault {
            let (_, bootstrap) = result.bootstrap.ok_or(BootstrapError::InvalidDocument)?;
            let paths = AppPaths::for_vault(data_root, selection.account_id, selection.vault_id)?;
            let path = paths.catalog.join("catalog.sqlite3");
            let matching_catalog =
                tokio::task::spawn_blocking(move || local_catalog(&path, selection, &bootstrap));
            if self
                .wait_for_input(matching_catalog)
                .await?
                .map_err(|_| CatalogError::Worker)??
            {
                self.drain_updates()?;
                self.apply_bootstrap_authority(
                    authority,
                    BootstrapEvidence::ExistingValidated {
                        vault_id: selection.vault_id,
                    },
                )?;
                report.write_authorized = true;
            }
        }
        Ok(report)
    }

    /// Freeze the exact control bytes locally. This is not permission to
    /// publish. Any future publisher must check the channel again.
    pub async fn prepare_bootstrap(
        &mut self,
        data_root: &Path,
    ) -> Result<BootstrapDraftReport, BootstrapError> {
        self.prepare_archive_bootstrap(data_root, None).await
    }

    pub(crate) async fn prepare_archive_bootstrap(
        &mut self,
        data_root: &Path,
        encryption: Option<(ArchiveKey, SecretString)>,
    ) -> Result<BootstrapDraftReport, BootstrapError> {
        let (scan, authority) = self.scan_selected_bootstrap().await?;
        if scan.report().state != BootstrapState::EmptyChannel {
            return Err(BootstrapError::ChannelNotEmpty);
        }
        let selection = authority.selection;
        let paths = AppPaths::for_vault(data_root, selection.account_id, selection.vault_id)?;
        let now = Timestamp::from_system_time(SystemTime::now()).ok_or(BootstrapError::Draft)?;
        let draft =
            tokio::task::spawn_blocking(move || prepare_draft(&paths, selection, now, encryption));
        let result = self
            .wait_for_input(draft)
            .await?
            .map_err(|_| CatalogError::Worker)??;
        self.drain_updates()?;
        self.session().validate_channel_authority(authority)?;
        Ok(BootstrapDraftReport {
            vault_id: selection.vault_id,
            genesis_hash: result.genesis_hash.into(),
            write_authorized: false,
        })
    }

    /// Reopens a vault whose local catalog already exists. The bootstrap is
    /// read and verified again; the local identity must match it exactly,
    /// while the head may be ahead of seq 0. Reconciliation then checks the
    /// event chain. Grants write authority for this channel token only.
    pub async fn open_vault(&mut self, data_root: &Path) -> Result<VaultSeed, BootstrapError> {
        let (scan, authority) = self.scan_selected_bootstrap().await?;
        let (message, bootstrap) = scan
            .bootstrap
            .ok_or(BootstrapError::MissingBootstrapDocument)?;
        let seed = self
            .grant_existing(data_root, authority, message, bootstrap)
            .await?;
        self.full_scan_done();
        Ok(seed)
    }

    /// Grants the write authority again after a revocation by reading only
    /// the bootstrap message verified earlier (`message`), so the cost does
    /// not grow with the history. After a revocation caused by a channel
    /// message, or if the check fails for any reason, the full scan of
    /// `open_vault` decides instead.
    pub async fn reverify_vault(
        &mut self,
        data_root: &Path,
        message: i64,
    ) -> Result<VaultSeed, BootstrapError> {
        if self.session().full_scan_required() {
            return self.open_vault(data_root).await;
        }
        let authority = self.selected_bootstrap_authority()?;
        let selection = authority.selection;
        let vault = VaultId::from_uuid(selection.vault_id).map_err(CatalogError::from)?;
        let chat = ChatId::new(selection.chat_id).ok_or(BootstrapError::InvalidDocument)?;
        let id = MessageId::new(message).ok_or(BootstrapError::InvalidDocument)?;
        let mut history = TdHistory {
            live: self,
            authority,
            chat,
            upload_copy: None,
        };
        let checked = tokio::time::timeout(
            Duration::from_secs(60),
            verify_at(&mut history, vault.into(), id),
        )
        .await;
        match checked {
            Ok(Ok(bootstrap)) => {
                self.grant_existing(data_root, authority, id, bootstrap)
                    .await
            }
            _ => self.open_vault(data_root).await,
        }
    }

    /// The local catalog must hold exactly the identity of `bootstrap`.
    async fn grant_existing(
        &mut self,
        data_root: &Path,
        authority: ChannelAuthority,
        message: MessageId,
        bootstrap: ValidatedBootstrap,
    ) -> Result<VaultSeed, BootstrapError> {
        let selection = authority.selection;
        let seed = seed_of(selection, &bootstrap)?;
        let paths = AppPaths::for_vault(data_root, selection.account_id, selection.vault_id)?;
        let path = paths.catalog.join("catalog.sqlite3");
        let found =
            tokio::task::spawn_blocking(move || local_identity(&path, selection, &bootstrap));
        match self
            .wait_for_input(found)
            .await?
            .map_err(|_| CatalogError::Worker)??
        {
            Some(true) => {}
            Some(false) => return Err(BootstrapError::CatalogMismatch),
            None => return Err(BootstrapError::NoLocalCatalog),
        }
        self.authorize(authority, message)?;
        Ok(seed)
    }

    /// Takes over a vault from its channel on a new installation: there is
    /// no local catalog and the operator confirms channel and genesis hash,
    /// stating that the previous writer is stopped (protocol v1 has no
    /// distributed lock). The caller restores the catalog from the channel,
    /// starting from the checkpoint roots returned, newest first (PERF-02).
    pub async fn adopt_vault(
        &mut self,
        data_root: &Path,
        confirm_chat_id: i64,
        genesis_hash: &str,
    ) -> Result<(VaultSeed, Vec<gramvault_protocol::scalars::RemoteLocator>), BootstrapError> {
        self.rebuild_progress()
            .report(crate::rebuild_progress::RebuildPhase::Channel, 0, 0);
        let (scan, authority) = self.scan_selected_bootstrap().await?;
        let selection = authority.selection;
        let (message, bootstrap) = scan
            .bootstrap
            .ok_or(BootstrapError::MissingBootstrapDocument)?;
        let genesis: Hash256 = genesis_hash
            .parse()
            .map_err(|_| BootstrapError::ConfirmationMismatch)?;
        if confirm_chat_id != selection.chat_id || genesis != Hash256::from(bootstrap.genesis_hash)
        {
            return Err(BootstrapError::ConfirmationMismatch);
        }
        let seed = seed_of(selection, &bootstrap)?;
        if seed.recipient_sha256.is_some() {
            return Err(CatalogError::Locked.into());
        }
        let chat = ChatId::new(selection.chat_id).ok_or(BootstrapError::InvalidDocument)?;
        let candidates = checkpoint_candidates(&scan.checkpoints, chat);
        let paths = AppPaths::for_vault(data_root, selection.account_id, selection.vault_id)?;
        let path = paths.catalog.join("catalog.sqlite3");
        let found =
            tokio::task::spawn_blocking(move || local_identity(&path, selection, &bootstrap));
        if self
            .wait_for_input(found)
            .await?
            .map_err(|_| CatalogError::Worker)??
            .is_some()
        {
            return Err(BootstrapError::CatalogExists);
        }
        self.authorize(authority, message)?;
        self.full_scan_done();
        Ok((seed, candidates))
    }

    pub(crate) async fn unlock_archive(
        &mut self,
        data_root: &Path,
        confirm_chat_id: i64,
        genesis_hash: &str,
        credential: UnlockCredential,
        previous_writer_stopped: bool,
    ) -> Result<UnlockedArchive, BootstrapError> {
        self.rebuild_progress()
            .report(crate::rebuild_progress::RebuildPhase::Channel, 0, 0);
        let (scan, authority) = self.scan_selected_bootstrap().await?;
        let selection = authority.selection;
        let (message, bootstrap) = scan
            .bootstrap
            .ok_or(BootstrapError::MissingBootstrapDocument)?;
        let genesis: Hash256 = genesis_hash
            .parse()
            .map_err(|_| BootstrapError::ConfirmationMismatch)?;
        if confirm_chat_id != selection.chat_id || genesis != bootstrap.genesis_hash.into() {
            return Err(BootstrapError::ConfirmationMismatch);
        }
        let seed = seed_of(selection, &bootstrap)?;
        if seed.recipient_sha256.is_none() {
            return Err(BootstrapError::ConfirmationMismatch);
        }
        let chat = ChatId::new(selection.chat_id).ok_or(BootstrapError::InvalidDocument)?;
        let checkpoints = checkpoint_candidates(&scan.checkpoints, chat);
        let mut history = TdHistory {
            live: self,
            authority,
            chat,
            upload_copy: None,
        };
        let key = match credential {
            UnlockCredential::RecoveryKey(raw) => {
                recovery_key(&bootstrap.bootstrap, raw.expose_secret())?
            }
            UnlockCredential::Password(password) => {
                if scan.keys.is_empty() {
                    return Err(BootstrapError::MissingKeyDocument);
                }
                let mut key = None;
                let mut unavailable = None;
                for (_, id, file) in scan.keys {
                    let bytes = match history.document(file).await {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            unavailable = Some(error);
                            continue;
                        }
                    };
                    let body = bootstrap.bootstrap.clone();
                    let input = SecretString::from(password.expose_secret().to_owned());
                    let check =
                        tokio::task::spawn_blocking(move || password_key(&body, id, &bytes, input));
                    if let Ok(verified) = history
                        .live
                        .wait_for_input(check)
                        .await?
                        .map_err(|_| CatalogError::Worker)?
                    {
                        key = Some(verified);
                        break;
                    }
                }
                match key {
                    Some(key) => key,
                    None => {
                        return Err(unavailable.unwrap_or_else(|| CatalogError::WrongKey.into()));
                    }
                }
            }
        };
        let paths = AppPaths::for_vault(data_root, selection.account_id, selection.vault_id)?;
        let found = local_identity(
            &paths.catalog.join("catalog.sqlite3"),
            selection,
            &bootstrap,
        )?;
        if found == Some(false) {
            return Err(BootstrapError::CatalogMismatch);
        }
        if found.is_none() && !previous_writer_stopped {
            return Err(BootstrapError::ConfirmationMismatch);
        }
        self.authorize(authority, message)?;
        self.full_scan_done();
        Ok(UnlockedArchive {
            seed,
            key,
            existing: found == Some(true),
            checkpoints,
        })
    }

    fn authorize(
        &mut self,
        authority: ChannelAuthority,
        bootstrap_message: MessageId,
    ) -> Result<(), BootstrapError> {
        let vault_id = authority.selection.vault_id;
        self.drain_updates()?;
        self.apply_bootstrap_authority(
            authority,
            BootstrapEvidence::ExistingValidated { vault_id },
        )?;
        self.note_bootstrap_message(bootstrap_message.get());
        Ok(())
    }

    async fn scan_selected_bootstrap(
        &mut self,
    ) -> Result<(Scan, ChannelAuthority), BootstrapError> {
        let authority = self.selected_bootstrap_authority()?;
        let selection = authority.selection;
        let vault = VaultId::from_uuid(selection.vault_id).map_err(CatalogError::from)?;
        let chat = ChatId::new(selection.chat_id).ok_or(BootstrapError::InvalidDocument)?;
        let mut history = TdHistory {
            live: self,
            authority,
            chat,
            upload_copy: None,
        };
        let result = bounded_scan(&mut history, vault.into()).await?;
        Ok((result, authority))
    }

    fn selected_bootstrap_authority(&mut self) -> Result<ChannelAuthority, BootstrapError> {
        self.drain_updates()?;
        self.reset_bootstrap_authority();
        let authority = self.session().channel_authority()?;
        let chosen = Some(authority.selection);
        if self.saved_selection() != chosen && self.visited_selection() != chosen {
            return Err(SessionError::NotAuthorized.into());
        }
        Ok(authority)
    }
}

fn recovery_key(bootstrap: &Bootstrap, raw: &str) -> Result<ArchiveKey, CatalogError> {
    let key = ArchiveKey::from_recovery_key(raw.trim()).map_err(|_| CatalogError::WrongKey)?;
    if !key.belongs_to(bootstrap) {
        return Err(CatalogError::WrongKey);
    }
    Ok(key)
}

fn password_key(
    bootstrap: &Bootstrap,
    id: WireId,
    bytes: &[u8],
    password: SecretString,
) -> Result<ArchiveKey, CatalogError> {
    Ok(KeyDocument::open(bytes, password, bootstrap, id)
        .map_err(|_| CatalogError::WrongKey)?
        .key)
}

async fn bounded_scan(history: &mut impl History, vault: WireId) -> Result<Scan, BootstrapError> {
    tokio::time::timeout(Duration::from_secs(120), scan(history, vault, MAX_PAGES))
        .await
        .map_err(|_| BootstrapError::IncompleteHistory)?
}

fn prepare_draft(
    paths: &AppPaths,
    selection: Selection,
    now: Timestamp,
    encryption: Option<(ArchiveKey, SecretString)>,
) -> Result<ValidatedBootstrap, BootstrapError> {
    let _guard = WriterLock::acquire(&paths.vault_root)?;
    if paths
        .catalog
        .join("catalog.sqlite3")
        .try_exists()
        .map_err(|_| BootstrapError::Draft)?
    {
        return Err(BootstrapError::CatalogMismatch);
    }
    fs::create_dir_all(&paths.config).map_err(|_| BootstrapError::Draft)?;
    let path = paths.config.join("bootstrap-draft.json");
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            let existing = load_draft(&path, selection)?;
            if let Some((key, _)) = encryption
                && !key.belongs_to(&existing.bootstrap)
            {
                return Err(BootstrapError::Conflict);
            }
            return Ok(existing);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(BootstrapError::Draft),
    }
    let vault = VaultId::from_uuid(selection.vault_id).map_err(CatalogError::from)?;
    let root = NodeId::new_random().into();
    let writer = WriterId::new_random().into();
    let (bootstrap, key_document) = match encryption {
        Some((key, password)) => {
            let bootstrap = Bootstrap::new_encrypted(vault.into(), root, writer, now.clone(), &key);
            crate::archive_key::save(paths, vault, &key).map_err(|_| CatalogError::Locked)?;
            let id = WireId::new_random();
            let sealed = KeyDocument {
                vault_id: vault.into(),
                key_id: id,
                created_at: now,
                key,
            }
            .seal(password);
            (bootstrap, Some(PreparedKey { id, sealed }))
        }
        None => (Bootstrap::new(vault.into(), root, writer, now), None),
    };
    let verified = bootstrap.encode().map_err(|_| BootstrapError::Draft)?;
    let wire_json = String::from_utf8(verified.bytes.clone()).map_err(|_| BootstrapError::Draft)?;
    let saved = DraftFile {
        format_version: 1,
        selection,
        wire_json,
        key_document,
    };
    let bytes = serde_json::to_vec(&saved).map_err(|_| BootstrapError::Draft)?;
    persist_once(&path, &bytes)?;
    Ok(verified)
}

fn load_draft(path: &Path, selection: Selection) -> Result<ValidatedBootstrap, BootstrapError> {
    Ok(read_draft(path, selection)?.0)
}

fn read_draft(
    path: &Path,
    selection: Selection,
) -> Result<(ValidatedBootstrap, Option<PreparedKey>), BootstrapError> {
    let bytes =
        read_stable(path, 2 * MAX_CONTROL_DOCUMENT_BYTES).map_err(|_| BootstrapError::Draft)?;
    let saved: DraftFile = serde_json::from_slice(&bytes).map_err(|_| BootstrapError::Draft)?;
    if saved.format_version != 1 || saved.selection != selection {
        return Err(BootstrapError::Draft);
    }
    let verified = ValidatedBootstrap::parse_any(saved.wire_json.as_bytes())
        .map_err(|_| BootstrapError::Draft)?;
    if *verified.bootstrap.vault_id.as_uuid() != selection.vault_id
        || verified.bootstrap.encryption.is_some() != saved.key_document.is_some()
        || saved.key_document.as_ref().is_some_and(|key| {
            key.sealed.is_empty() || key.sealed.len() as u64 > MAX_CONTROL_DOCUMENT_BYTES
        })
    {
        return Err(BootstrapError::Draft);
    }
    Ok((verified, saved.key_document))
}

fn persist_once(path: &Path, bytes: &[u8]) -> Result<(), BootstrapError> {
    let parent = path.parent().ok_or(BootstrapError::Draft)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| BootstrapError::Draft)?;
    file.write_all(bytes).map_err(|_| BootstrapError::Draft)?;
    file.flush().map_err(|_| BootstrapError::Draft)?;
    file.as_file()
        .sync_all()
        .map_err(|_| BootstrapError::Draft)?;
    file.persist_noclobber(path)
        .map_err(|_| BootstrapError::Draft)?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| BootstrapError::Draft)?;
    Ok(())
}

fn local_catalog(
    path: &Path,
    selection: Selection,
    bootstrap: &ValidatedBootstrap,
) -> Result<bool, BootstrapError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(CatalogError::Io.into()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(BootstrapError::CatalogMismatch);
    }
    let reader = CatalogReader::open(path)?;
    let vault = VaultId::from(bootstrap.bootstrap.vault_id);
    let record = match reader.vault(vault) {
        Ok(record) => record,
        Err(CatalogError::NotFound) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    validate_local(&record, selection, bootstrap)?;
    Ok(true)
}

fn validate_local(
    record: &VaultRecord,
    selection: Selection,
    verified: &ValidatedBootstrap,
) -> Result<(), BootstrapError> {
    validate_identity(record, selection, verified)?;
    if record.head_seq != 0
        || record.head_hash != Hash256::from(verified.genesis_hash)
        || record.read_only.is_some()
    {
        return Err(BootstrapError::CatalogMismatch);
    }
    Ok(())
}

/// Same vault, account, channel, root, writer and policy. The head may have
/// advanced: reconciliation then verifies the chain against the channel.
fn validate_identity(
    record: &VaultRecord,
    selection: Selection,
    verified: &ValidatedBootstrap,
) -> Result<(), BootstrapError> {
    let bootstrap = &verified.bootstrap;
    if record.account_id != selection.account_id
        || record.chat_id != selection.chat_id
        || record.vault_id != VaultId::from(bootstrap.vault_id)
        || record.root_id != NodeId::from(bootstrap.root_node_id)
        || record.writer_id != WriterId::from(bootstrap.writer_id)
        || u64::from(record.policy.max_depth()) != bootstrap.policy.max_depth.get()
        || record.policy.max_name_utf8_bytes() as u64 != bootstrap.policy.max_name_utf8_bytes.get()
        || record.recipient_sha256
            != bootstrap
                .encryption
                .as_ref()
                .map(|encryption| Hash256::from(encryption.recipient_sha256))
    {
        return Err(BootstrapError::CatalogMismatch);
    }
    Ok(())
}

/// The catalog seed described by a verified bootstrap for this selection.
fn seed_of(
    selection: Selection,
    verified: &ValidatedBootstrap,
) -> Result<VaultSeed, BootstrapError> {
    let bootstrap = &verified.bootstrap;
    let policy = VaultPolicy::new(
        bootstrap.policy.max_depth.get() as u16,
        bootstrap.policy.max_name_utf8_bytes.get() as u16,
    )
    .map_err(CatalogError::from)?;
    Ok(VaultSeed {
        vault_id: bootstrap.vault_id.into(),
        account_id: selection.account_id,
        chat_id: selection.chat_id,
        root_id: bootstrap.root_node_id.into(),
        writer_id: bootstrap.writer_id.into(),
        genesis_hash: verified.genesis_hash.into(),
        policy,
        // A v2 bootstrap names its archive key by fingerprint (#90).
        recipient_sha256: bootstrap
            .encryption
            .as_ref()
            .map(|encryption| encryption.recipient_sha256.into()),
    })
}

/// Whether a catalog file exists and, if so, whether it holds this vault
/// with the bootstrap identity (any head).
fn local_identity(
    path: &Path,
    selection: Selection,
    bootstrap: &ValidatedBootstrap,
) -> Result<Option<bool>, BootstrapError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(CatalogError::Io.into()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(BootstrapError::CatalogMismatch);
    }
    let reader = CatalogReader::open(path)?;
    let record = match reader.vault(VaultId::from(bootstrap.bootstrap.vault_id)) {
        Ok(record) => record,
        Err(CatalogError::NotFound) => return Ok(Some(false)),
        Err(error) => return Err(error.into()),
    };
    validate_identity(&record, selection, bootstrap)?;
    Ok(Some(true))
}

#[cfg(test)]
mod tests;
