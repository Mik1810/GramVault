//! Session authority is separate from network availability and user selection.
use gramvault_telegram::auth::{
    AuthError, AuthInput, AuthKind, AuthMachine, Challenge, Parameters,
};
use gramvault_telegram::requests::{Error as TelegramError, Request};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    WaitingForNetwork,
    Connecting,
    Updating,
    Ready,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEffect {
    None,
    IdentifyAccount,
    StopJobs,
    RemoveSessionSecrets,
    /// A message reached the archive's channel from elsewhere: another PC
    /// of the same account. The driver reads the channel again (STORAGE-02).
    ChannelActivity,
    /// A message came to the user's Saved Messages.
    SavedActivity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Intent {
    None,
    Close,
    Logout,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("authentication update is invalid")]
    Auth(#[from] AuthError),
    #[error("invalid account or channel response; payload redacted")]
    InvalidResponse,
    #[error("session is not authorized for this action")]
    NotAuthorized,
    #[error("the selected destination must be a private channel with posting permission")]
    InvalidChannel,
    #[error("account changed; a new explicit account selection is required")]
    AccountChanged,
    #[error("bootstrap is unverified, conflicting or incompatible")]
    BootstrapUnverified,
    #[error("destination authority expired; revalidate before sending")]
    StaleDestination,
}

#[derive(Deserialize)]
struct User {
    id: i64,
}

#[derive(Deserialize)]
struct Chat {
    id: i64,
    #[serde(rename = "type")]
    kind: ChatType,
}

#[derive(Deserialize)]
#[serde(tag = "@type")]
enum ChatType {
    #[serde(rename = "chatTypeSupergroup")]
    Supergroup {
        supergroup_id: i64,
        is_channel: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Usernames {
    active_usernames: Vec<String>,
    editable_username: String,
    secondary_username: String,
}

#[derive(Deserialize)]
struct Supergroup {
    id: i64,
    is_channel: bool,
    usernames: Option<Usernames>,
    status: MemberStatus,
}

#[derive(Deserialize)]
#[serde(tag = "@type")]
enum MemberStatus {
    #[serde(rename = "chatMemberStatusCreator")]
    Creator { is_member: bool },
    #[serde(rename = "chatMemberStatusAdministrator")]
    Administrator { rights: Rights },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Rights {
    can_post_messages: bool,
}

impl Supergroup {
    fn usable(&self) -> bool {
        self.is_channel
            && self.usernames.as_ref().is_none_or(|names| {
                names.active_usernames.is_empty()
                    && names.editable_username.is_empty()
                    && names.secondary_username.is_empty()
            })
            && match &self.status {
                MemberStatus::Creator { is_member } => *is_member,
                MemberStatus::Administrator { rights } => rights.can_post_messages,
                MemberStatus::Other => false,
            }
    }
}

/// Must come from validated protocol bytes/history, never merely from a caption
/// or the absence of Telegram search results. Protocol integration follows #11.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapEvidence {
    Unverified,
    AbsentAfterCompleteHistory,
    ExistingValidated { vault_id: Uuid },
    ConflictingOrInvalid,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub account_id: i64,
    pub chat_id: i64,
    pub vault_id: Uuid,
}

/// Token is minted only after validation and checked again at the send boundary.
#[derive(Debug, Clone, Copy)]
pub struct Destination {
    selection: Selection,
    generation: u64,
}

/// Diagnostic authority cannot be passed to the production vault send boundary.
#[derive(Clone, Copy)]
pub(crate) struct ProbeDestination {
    selection: Selection,
    generation: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChannelAuthority {
    pub(crate) selection: Selection,
    generation: u64,
}

impl Destination {
    pub fn selection(&self) -> Selection {
        self.selection
    }
}

pub struct Session {
    auth: AuthMachine,
    connection: Connection,
    account_id: Option<i64>,
    expected_account_id: Option<i64>,
    selected: Option<(Selection, i64)>,
    bootstrap: BootstrapEvidence,
    generation: u64,
    losses: u64,
    intent: Intent,
    invalidated: bool,
    auth_update_failed: bool,
    /// Update type that last revoked channel or bootstrap authority, for
    /// diagnostics only (no payload).
    last_revocation: Option<&'static str>,
    bootstrap_message: Option<i64>,
    /// A channel message (the bootstrap, a deletion, a new marker) revoked
    /// the authority since the last full history scan: only another full
    /// scan may grant it again, a check of the known bootstrap is not enough.
    full_scan_required: bool,
    /// Messages GramVault itself is deleting (a cancelled send, a permanent
    /// deletion): their removal does not revoke the authority.
    own_deletions: std::collections::BTreeSet<i64>,
    /// Messages of the selected channel deleted for good by others (#124),
    /// with their chat: until the open archive looks for its own among them.
    deleted: Vec<(i64, i64)>,
}

/// Bound of `deleted`: a presence check finds the rest.
const DELETED: usize = 10_000;

/// Bound of `own_deletions`: older expectations are dropped first.
const OWN_DELETIONS: usize = 1024;

/// A document whose caption is a bootstrap, invalid or unknown-version marker.
fn bootstrap_like(content: &Value) -> bool {
    use gramvault_protocol::caption::{ArchiveCaption, Caption, Marker};
    content["@type"] == "messageDocument"
        && content["caption"]["text"].as_str().is_some_and(|text| {
            matches!(
                Caption::for_archive(text, text.starts_with("GV2 ")),
                ArchiveCaption::Caption(
                    Caption::Marker(Marker::Bootstrap { .. })
                        | Caption::InvalidMarker
                        | Caption::UnknownVersion
                ) | ArchiveCaption::Key { .. }
            )
        })
}

impl Session {
    pub fn new(expected_account_id: Option<i64>) -> Result<Self, SessionError> {
        if expected_account_id.is_some_and(|id| id <= 0) {
            return Err(SessionError::InvalidResponse);
        }
        Ok(Self {
            auth: AuthMachine::default(),
            connection: Connection::Unknown,
            account_id: None,
            expected_account_id,
            selected: None,
            bootstrap: BootstrapEvidence::Unverified,
            generation: 0,
            losses: 0,
            intent: Intent::None,
            invalidated: false,
            auth_update_failed: false,
            last_revocation: None,
            bootstrap_message: None,
            full_scan_required: false,
            own_deletions: std::collections::BTreeSet::new(),
            deleted: Vec::new(),
        })
    }

    /// Records messages GramVault is about to delete in the selected channel.
    /// The bootstrap message is never expected: its removal always revokes.
    pub(crate) fn expect_deletion(&mut self, message_ids: &[i64]) {
        for id in message_ids {
            if Some(*id) != self.bootstrap_message {
                if self.own_deletions.len() >= OWN_DELETIONS {
                    self.own_deletions.pop_first();
                }
                self.own_deletions.insert(*id);
            }
        }
    }

    /// True when every message of the update was deleted by GramVault itself;
    /// those expectations are then consumed.
    fn own_deletion(&mut self, update: &Value) -> bool {
        let Some(ids) = update["message_ids"].as_array() else {
            return false;
        };
        let ids: Option<Vec<i64>> = ids.iter().map(Value::as_i64).collect();
        let Some(ids) = ids.filter(|ids| !ids.is_empty()) else {
            return false;
        };
        if !ids.iter().all(|id| self.own_deletions.contains(id)) {
            return false;
        }
        for id in ids {
            self.own_deletions.remove(&id);
        }
        true
    }

    pub(crate) fn take_deleted(&mut self) -> Vec<(i64, i64)> {
        std::mem::take(&mut self.deleted)
    }

    pub fn auth(&self) -> &AuthMachine {
        &self.auth
    }

    /// Which update last revoked the write authority, if any.
    pub fn last_revocation(&self) -> Option<&'static str> {
        self.last_revocation
    }

    /// The bootstrap message verified for the selected vault: an edit of it
    /// revokes the write authority.
    pub(crate) fn note_bootstrap_message(&mut self, message_id: i64) {
        self.bootstrap_message = Some(message_id);
    }

    /// The bootstrap message verified last, while the channel stays selected.
    pub fn bootstrap_message(&self) -> Option<i64> {
        self.bootstrap_message
    }

    /// See `full_scan_required`.
    pub(crate) fn full_scan_required(&self) -> bool {
        self.full_scan_required
    }

    pub(crate) fn full_scan_done(&mut self) {
        self.full_scan_required = false;
    }
    pub fn answer(
        &mut self,
        challenge: Challenge,
        input: AuthInput,
    ) -> Result<Request, SessionError> {
        if self.auth_update_failed || self.intent != Intent::None {
            return Err(SessionError::NotAuthorized);
        }
        Ok(self.auth.answer(challenge, input)?)
    }
    pub fn parameters(
        &mut self,
        challenge: Challenge,
        parameters: Parameters,
    ) -> Result<Request, SessionError> {
        if self.auth_update_failed || self.intent != Intent::None {
            return Err(SessionError::NotAuthorized);
        }
        Ok(self.auth.parameters(challenge, parameters)?)
    }
    pub fn auth_request_finished(&mut self, generation: u64, outcome: Result<(), TelegramError>) {
        self.auth.request_finished(generation, outcome);
    }
    pub fn connection(&self) -> Connection {
        self.connection
    }
    /// How many times the connection was lost so far: it may be back already
    /// when somebody looks.
    pub(crate) fn losses(&self) -> u64 {
        self.losses
    }
    pub fn invalidated(&self) -> bool {
        self.invalidated
    }
    pub fn account_id(&self) -> Option<i64> {
        self.account_id.filter(|_| {
            self.auth.is_ready()
                && !self.auth_update_failed
                && !self.invalidated
                && self.intent == Intent::None
        })
    }
    pub fn logout_confirmed(&self) -> bool {
        self.intent == Intent::Logout
            && self
                .auth
                .challenge()
                .is_some_and(|challenge| challenge.kind == AuthKind::Closed)
    }
    pub(crate) fn selected_channel(&self) -> Option<Selection> {
        self.selected
            .map(|(selection, _)| selection)
            .filter(|selection| self.account_id() == Some(selection.account_id))
    }

    fn invalidate_destination(&mut self) {
        self.selected = None;
        self.bootstrap_message = None;
        self.invalidate_bootstrap();
    }

    pub(crate) fn invalidate_bootstrap(&mut self) {
        self.bootstrap = BootstrapEvidence::Unverified;
        self.generation = self.generation.saturating_add(1);
    }

    pub fn observe(&mut self, update: &Value) -> Result<SessionEffect, SessionError> {
        if update["@type"] == "updateConnectionState" {
            let was = self.connection;
            self.connection = match update["state"]["@type"].as_str() {
                Some("connectionStateWaitingForNetwork") => Connection::WaitingForNetwork,
                Some("connectionStateConnecting" | "connectionStateConnectingToProxy") => {
                    Connection::Connecting
                }
                Some("connectionStateUpdating") => Connection::Updating,
                Some("connectionStateReady") => Connection::Ready,
                _ => Connection::Unknown,
            };
            if self.connection != Connection::Ready {
                self.losses += u64::from(was == Connection::Ready);
                self.invalidate_destination();
                self.last_revocation = Some("connection_state");
                return Ok(SessionEffect::StopJobs);
            }
            return Ok(SessionEffect::None);
        }
        if update["@type"] == "updateSupergroup" {
            let group: Supergroup = match serde_json::from_value(update["supergroup"].clone()) {
                Ok(group) => group,
                Err(_) => {
                    self.invalidate_destination();
                    return Err(SessionError::InvalidResponse);
                }
            };
            if self
                .selected
                .is_none_or(|(_, selected_id)| selected_id != group.id)
            {
                return Ok(SessionEffect::None);
            }
            // Relevant revocation/publication changes invalidate existing tokens.
            self.invalidate_destination();
            self.last_revocation = Some("supergroup");
            return Ok(SessionEffect::StopJobs);
        }
        if update["@type"] == "updateDeleteMessages"
            && self
                .selected_channel()
                .is_some_and(|selection| update["chat_id"].as_i64() == Some(selection.chat_id))
            && self.own_deletion(update)
        {
            return Ok(SessionEffect::None);
        }
        // Leaving TDLib's own database is not a deletion.
        if update["@type"] == "updateDeleteMessages"
            && update["is_permanent"] == true
            && update["from_cache"] != true
            && self
                .selected_channel()
                .is_some_and(|selection| update["chat_id"].as_i64() == Some(selection.chat_id))
        {
            let chat = update["chat_id"].as_i64().unwrap_or_default();
            let ids = update["message_ids"].as_array().into_iter().flatten();
            let room = DELETED.saturating_sub(self.deleted.len());
            self.deleted.extend(
                ids.filter_map(Value::as_i64)
                    .map(|id| (chat, id))
                    .take(room),
            );
        }
        if let Some(reason) = self.selected_channel().and_then(|selection| {
            let chat = Some(selection.chat_id);
            let revokes = match update["@type"].as_str() {
                // TDLib also reports content updates for our own sends; the
                // bootstrap authority only depends on the bootstrap message.
                // Other vault documents are verified by hash on reconcile.
                Some("updateMessageContent") => {
                    update["chat_id"].as_i64() == chat
                        && (update["message_id"].as_i64() == self.bootstrap_message
                            || bootstrap_like(&update["new_content"]))
                }
                Some("updateDeleteMessages") => {
                    update["chat_id"].as_i64() == chat && update["is_permanent"] == true
                }
                Some("updateNewMessage") => {
                    let message = &update["message"];
                    message["chat_id"].as_i64() == chat && bootstrap_like(&message["content"])
                }
                _ => false,
            };
            revokes.then(|| match update["@type"].as_str() {
                Some("updateMessageContent") => "message_content",
                Some("updateDeleteMessages") => "permanent_delete",
                _ => "bootstrap_message",
            })
        }) {
            self.invalidate_bootstrap();
            self.last_revocation = Some(reason);
            self.full_scan_required = true;
            return Ok(SessionEffect::StopJobs);
        }
        // Every message is `outgoing` for the same account on two PCs; only the
        // sending state tells them apart. TDLib announces our own sends as new
        // messages still being sent, while one posted by another device
        // arrives already sent. A wrong guess costs one light channel read.
        if update["@type"] == "updateNewMessage"
            && let Some(selection) = self.selected_channel()
            && update["message"]["chat_id"].as_i64() == Some(selection.chat_id)
            && update["message"]["sending_state"].is_null()
        {
            return Ok(SessionEffect::ChannelActivity);
        }
        if update["@type"] == "updateNewMessage"
            && self.account_id.is_some()
            && update["message"]["chat_id"].as_i64() == self.account_id
        {
            return Ok(SessionEffect::SavedActivity);
        }
        let was_ready = self.auth.is_ready();
        let changed = match self.auth.observe(update) {
            Ok(changed) => changed,
            Err(error) => {
                self.auth_update_failed = true;
                self.invalidate_destination();
                return Err(error.into());
            }
        };
        if !changed {
            return Ok(SessionEffect::None);
        }
        self.auth_update_failed = false;
        let kind = self.auth.challenge().map(|challenge| challenge.kind);
        match kind {
            Some(AuthKind::Ready) => {
                self.account_id = None;
                self.invalidate_destination();
                Ok(SessionEffect::IdentifyAccount)
            }
            Some(AuthKind::Closed) if self.intent == Intent::Logout => {
                self.account_id = None;
                self.invalidate_destination();
                Ok(SessionEffect::RemoveSessionSecrets)
            }
            _ => {
                self.invalidate_destination();
                if was_ready && self.intent == Intent::None {
                    self.invalidated = true;
                    self.account_id = None;
                }
                Ok(SessionEffect::StopJobs)
            }
        }
    }

    pub fn identify_account(&mut self, response: &Value) -> Result<i64, SessionError> {
        if !self.auth.is_ready() || self.auth_update_failed || self.intent != Intent::None {
            return Err(SessionError::NotAuthorized);
        }
        if response["@type"] != "user" {
            return Err(SessionError::InvalidResponse);
        }
        let user: User =
            serde_json::from_value(response.clone()).map_err(|_| SessionError::InvalidResponse)?;
        if user.id <= 0 {
            return Err(SessionError::InvalidResponse);
        }
        if self.expected_account_id.is_some_and(|id| id != user.id) {
            self.account_id = None;
            self.invalidate_destination();
            return Err(SessionError::AccountChanged);
        }
        self.account_id = Some(user.id);
        self.expected_account_id = Some(user.id);
        self.invalidated = false;
        self.invalidate_destination();
        Ok(user.id)
    }

    /// Read-only selection, no bootstrap creation or message sends.
    pub fn select_channel(
        &mut self,
        chat: &Value,
        group: &Value,
        vault_id: Uuid,
    ) -> Result<Selection, SessionError> {
        self.invalidate_destination();
        let account_id = self
            .account_id
            .filter(|_| {
                self.auth.is_ready()
                    && !self.auth_update_failed
                    && !self.invalidated
                    && self.intent == Intent::None
            })
            .ok_or(SessionError::NotAuthorized)?;
        if chat["@type"] != "chat" || group["@type"] != "supergroup" || vault_id.is_nil() {
            return Err(SessionError::InvalidResponse);
        }
        let chat: Chat =
            serde_json::from_value(chat.clone()).map_err(|_| SessionError::InvalidResponse)?;
        // The pinned TDLib JSON generator omits null custom objects. A private
        // supergroup can therefore omit usernames; Option handles that as None.
        // Present malformed objects and missing required fields still fail.
        let group: Supergroup =
            serde_json::from_value(group.clone()).map_err(|_| SessionError::InvalidResponse)?;
        let ChatType::Supergroup {
            supergroup_id,
            is_channel: true,
        } = chat.kind
        else {
            return Err(SessionError::InvalidChannel);
        };
        if chat.id >= 0 || group.id <= 0 || supergroup_id != group.id || !group.usable() {
            return Err(SessionError::InvalidChannel);
        }
        let selection = Selection {
            account_id,
            chat_id: chat.id,
            vault_id,
        };
        self.selected = Some((selection, group.id));
        Ok(selection)
    }

    /// Selecting a foreign vault never implicitly initializes or replaces it.
    pub fn verify_bootstrap(&mut self, evidence: BootstrapEvidence) -> Result<(), SessionError> {
        self.bootstrap = BootstrapEvidence::Unverified;
        let (selection, _) = self.selected.ok_or(SessionError::NotAuthorized)?;
        if !matches!(evidence, BootstrapEvidence::ExistingValidated { vault_id } if vault_id == selection.vault_id)
        {
            return Err(SessionError::BootstrapUnverified);
        }
        self.bootstrap = evidence;
        Ok(())
    }

    pub fn destination(&self) -> Result<Destination, SessionError> {
        let ChannelAuthority {
            selection,
            generation,
        } = self.channel_authority()?;
        if self.bootstrap
            != (BootstrapEvidence::ExistingValidated {
                vault_id: selection.vault_id,
            })
        {
            return Err(SessionError::BootstrapUnverified);
        }
        Ok(Destination {
            selection,
            generation,
        })
    }

    pub fn validate_destination(&self, token: Destination) -> Result<Selection, SessionError> {
        let current = self.destination()?;
        if current.generation != token.generation || current.selection != token.selection {
            return Err(SessionError::StaleDestination);
        }
        Ok(current.selection)
    }

    pub fn begin_close(&mut self) -> SessionEffect {
        self.intent = Intent::Close;
        self.invalidate_destination();
        SessionEffect::StopJobs
    }
    pub(crate) fn probe_destination(&self) -> Result<ProbeDestination, SessionError> {
        let ChannelAuthority {
            selection,
            generation,
        } = self.channel_authority()?;
        Ok(ProbeDestination {
            selection,
            generation,
        })
    }

    pub(crate) fn channel_authority(&self) -> Result<ChannelAuthority, SessionError> {
        let (selection, _) = self.selected.ok_or(SessionError::NotAuthorized)?;
        if self.connection != Connection::Ready
            || self.auth_update_failed
            || !self.auth.is_ready()
            || self.invalidated
            || self.intent != Intent::None
            || self.account_id != Some(selection.account_id)
        {
            return Err(SessionError::NotAuthorized);
        }
        Ok(ChannelAuthority {
            selection,
            generation: self.generation,
        })
    }

    pub(crate) fn validate_channel_authority(
        &self,
        authority: ChannelAuthority,
    ) -> Result<(), SessionError> {
        if self.channel_authority()? != authority {
            return Err(SessionError::StaleDestination);
        }
        Ok(())
    }
    pub(crate) fn validate_probe_destination(
        &self,
        token: ProbeDestination,
    ) -> Result<(), SessionError> {
        let current = self.probe_destination()?;
        if current.selection != token.selection || current.generation != token.generation {
            return Err(SessionError::StaleDestination);
        }
        Ok(())
    }
    pub fn begin_logout(&mut self) -> SessionEffect {
        self.intent = Intent::Logout;
        self.invalidate_destination();
        SessionEffect::StopJobs
    }
}

#[cfg(test)]
mod tests;
