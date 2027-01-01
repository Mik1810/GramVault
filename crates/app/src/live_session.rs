//! Real TDLib orchestration for authentication and read-only channel discovery.
pub use crate::bootstrap::{
    BootstrapDraftReport, BootstrapError, BootstrapPublicationReport, BootstrapReport,
    BootstrapState,
};
use crate::profile::{ProfileError, ProfileRuntime};
use crate::session::{
    BootstrapEvidence, ChannelAuthority, Connection, Selection, Session, SessionEffect,
    SessionError,
};
use gramvault_platform::credentials::Credentials;
use gramvault_protocol::scalars::RemoteLocator;
use gramvault_telegram::auth::{AuthInput, AuthKind, Challenge, Parameters};
use gramvault_telegram::chats::{ChannelDirectory, ChannelSummary, ChatSummary};
use gramvault_telegram::client::{Client, Options};
use gramvault_telegram::requests::{Error, Request, Response};
use gramvault_telegram::updates::{Observation, ObservationKind, ObservationSink};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

/// `loadChats` rounds of 200 chats at most for the two lists.
const CHAT_LOADS: usize = 50;

#[derive(Debug, thiserror::Error)]
pub enum LiveError {
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Telegram(#[from] Error),
    #[error("authentication state did not progress before the deadline")]
    AuthTimeout,
}

/// The document an archive check (#124) is downloading. Kept apart from the
/// user's downloads, which may want the same file.
pub(crate) struct Checked {
    pub(crate) document: RemoteLocator,
    pub(crate) file: i32,
    /// Its bytes are all here and being compared.
    pub(crate) comparing:
        Option<tokio::task::JoinHandle<Result<bool, crate::transfers::StagingError>>>,
}

pub struct LiveSession {
    /// See [`Self::visit_channel`].
    visited: Option<Selection>,
    client: Option<Client>,
    updates: mpsc::Receiver<Observation>,
    profile: ProfileRuntime,
    session: Session,
    directory: ChannelDirectory,
    credentials: Credentials,
    initialized_generation: Option<u64>,
    signed_in: bool,
    effects: VecDeque<SessionEffect>,
    transfers: crate::transfer_progress::Transfers,
    rebuild: crate::rebuild_progress::RebuildReporter,
    fetching: BTreeMap<RemoteLocator, i32>,
    /// Whole documents whose copy in TDLib waits for a work on it to end.
    kept: BTreeMap<RemoteLocator, i32>,
    /// See `leave_when_offline`.
    leaves_offline: bool,
    /// See `hurry`.
    hurry: Arc<watch::Sender<bool>>,
    pub(crate) checked: Option<Checked>,
    pictures: crate::previews::PictureMaker,
    pictures_read: bool,
}

fn consume(
    session: &mut Session,
    directory: &mut ChannelDirectory,
    effects: &mut VecDeque<SessionEffect>,
    transfers: &mut crate::transfer_progress::Transfers,
    update: Observation,
) -> Result<(), LiveError> {
    if matches!(
        update.kind,
        ObservationKind::MalformedEnvelope | ObservationKind::ForeignClient(_)
    ) {
        return Err(Error::InvalidEnvelope.into());
    }
    // One ordered consumer handles auth, permission changes, then directory state.
    let effect = session.observe(update.payload())?;
    directory.observe(update.payload())?;
    transfers.observe(update.payload());
    if effect != SessionEffect::None && !effects.contains(&effect) {
        effects.push_back(effect);
    }
    Ok(())
}

impl LiveSession {
    pub async fn open(
        dll: PathBuf,
        data_root: &Path,
        profile_id: Uuid,
        credentials: Credentials,
        sink: impl ObservationSink,
    ) -> Result<Self, LiveError> {
        let profile = ProfileRuntime::open(data_root, profile_id)?;
        let session = Session::new(profile.expected_account_id())?;
        let opened = Client::open(dll, Options::default(), sink).await?;
        Self::begin(opened, profile, session, credentials).await
    }

    /// Over a scripted TDLib, already signed in.
    #[cfg(test)]
    pub(crate) async fn scripted(
        opened: (Client, mpsc::Receiver<Observation>),
        data_root: &Path,
        profile_id: Uuid,
    ) -> Result<Self, LiveError> {
        let profile = ProfileRuntime::without_key(data_root, profile_id)?;
        let session = Session::new(profile.expected_account_id())?;
        let credentials = Credentials::new("1", &"0".repeat(32)).expect("test credentials");
        Self::begin(opened, profile, session, credentials).await
    }

    async fn begin(
        (client, updates): (Client, mpsc::Receiver<Observation>),
        profile: ProfileRuntime,
        session: Session,
        credentials: Credentials,
    ) -> Result<Self, LiveError> {
        let mut live = Self {
            visited: None,
            client: Some(client),
            updates,
            profile,
            session,
            directory: ChannelDirectory::default(),
            credentials,
            initialized_generation: None,
            signed_in: false,
            effects: VecDeque::new(),
            transfers: Default::default(),
            rebuild: Default::default(),
            fetching: BTreeMap::new(),
            kept: BTreeMap::new(),
            leaves_offline: false,
            hurry: Arc::new(watch::Sender::new(false)),
            checked: None,
            pictures: Default::default(),
            pictures_read: false,
        };
        // First request starts TDLib's updates. The response is also a valid
        // initial snapshot when no update has been consumed yet.
        let response = live
            .perform(Request::new(json!({"@type":"getAuthorizationState"}))?)
            .await?;
        if live.session.auth().challenge().is_none() {
            live.session.observe(&json!({"@type":"updateAuthorizationState","authorization_state":response.payload()}))?;
        }
        Ok(live)
    }

    pub fn session(&self) -> &Session {
        &self.session
    }
    pub(crate) fn reset_bootstrap_authority(&mut self) {
        self.session.invalidate_bootstrap();
    }
    pub(crate) fn apply_bootstrap_authority(
        &mut self,
        token: ChannelAuthority,
        evidence: BootstrapEvidence,
    ) -> Result<(), SessionError> {
        self.session.validate_channel_authority(token)?;
        self.session.verify_bootstrap(evidence)
    }
    pub(crate) fn note_bootstrap_message(&mut self, message_id: i64) {
        self.session.note_bootstrap_message(message_id);
    }
    pub(crate) fn full_scan_done(&mut self) {
        self.session.full_scan_done();
    }
    /// See `Session::expect_deletion`.
    pub(crate) fn expect_deletion(&mut self, message_ids: &[i64]) {
        self.session.expect_deletion(message_ids);
    }
    /// Receives every change of the transfer progress, even while a long
    /// command holds the caller (`None` when nothing is moving).
    pub fn set_progress_hook(&mut self, hook: Option<crate::transfer_progress::ProgressHook>) {
        self.transfers.set_hook(hook);
    }

    /// How this system makes the small pictures of what is uploaded (#121).
    pub fn set_picture_maker(&mut self, maker: crate::previews::PictureMaker) {
        self.pictures = maker;
    }

    pub(crate) fn picture_maker(&self) -> &crate::previews::PictureMaker {
        &self.pictures
    }

    /// True once per session, when the window first asks for pictures.
    pub(crate) fn first_pictures(&mut self) -> bool {
        !std::mem::replace(&mut self.pictures_read, true)
    }

    /// The picture of a file about to be uploaded, if it can have one.
    pub(crate) async fn picture_of(&mut self, file: PathBuf) -> Option<crate::previews::Picture> {
        let making = self.pictures.clone().picture(file);
        self.wait_for_input(making).await.ok().flatten()
    }

    /// Receives the progress of a catalog rebuild (UI-03) while it runs,
    /// and `None` when it ends.
    pub fn set_rebuild_hook(&mut self, hook: Option<crate::rebuild_progress::RebuildHook>) {
        self.rebuild = hook.map_or_else(
            crate::rebuild_progress::RebuildReporter::default,
            crate::rebuild_progress::RebuildReporter::new,
        );
    }

    /// Where a rebuild reports its phases.
    pub fn rebuild_progress(&self) -> crate::rebuild_progress::RebuildReporter {
        self.rebuild.clone()
    }

    pub fn transfer_progress(&self) -> Option<crate::transfer_progress::TransferProgress> {
        self.transfers.current()
    }

    /// The file an archive check downloads (#124): not shown in the bar.
    pub(crate) fn set_download_aside(&mut self, unique_id: Option<String>) {
        self.transfers.set_aside(unique_id);
    }

    pub(crate) fn aside_done(&self) -> u64 {
        self.transfers.aside_done()
    }

    /// Chat and message of documents another device deleted from the channel
    /// selected then.
    pub(crate) fn take_deleted(&mut self) -> Vec<(i64, i64)> {
        self.session.take_deleted()
    }

    /// The frame of a file in parts being downloaded (#87), for the bar.
    pub fn set_download_frame(&mut self, frame: Option<crate::transfer_progress::Frame>) {
        self.transfers.set_frame(frame);
    }

    /// The part of a file in parts being uploaded, for the bar.
    pub fn set_upload_frame(
        &mut self,
        id: gramvault_domain::OperationId,
        frame: crate::transfer_progress::UploadFrame,
    ) {
        self.transfers.set_upload_frame(id, frame);
    }

    pub(crate) fn upload_frames(&self) -> Vec<gramvault_domain::OperationId> {
        self.transfers.upload_frames()
    }

    pub(crate) fn end_upload_frame(&mut self, id: gramvault_domain::OperationId) {
        self.transfers.end_upload_frame(id);
    }

    /// Another archive opens: none of its files is in the bar yet.
    pub(crate) fn end_upload_frames(&mut self) {
        for id in self.transfers.upload_frames() {
            self.transfers.end_upload_frame(id);
        }
    }

    /// Remembers the TDLib file of a document it goes on downloading after
    /// the call that asked for it; None once it is over.
    pub(crate) fn set_fetching(&mut self, document: RemoteLocator, file: Option<i32>) {
        match file {
            Some(file) => self.fetching.insert(document, file),
            None => self.fetching.remove(&document),
        };
    }

    /// Remembers that TDLib's copy of `document` is to be deleted later.
    pub(crate) fn set_kept(&mut self, document: RemoteLocator, file: i32) {
        self.kept.insert(document, file);
    }

    pub(crate) fn take_kept(&mut self, document: RemoteLocator) -> Option<i32> {
        self.kept.remove(&document)
    }

    /// The copies themselves stay where they are.
    pub(crate) fn forget_kept(&mut self) {
        self.kept.clear();
    }

    pub(crate) fn all_kept(&self) -> Vec<RemoteLocator> {
        self.kept.keys().copied().collect()
    }

    /// Whether a download of the user was left going on `document`.
    pub(crate) fn is_fetching(&self, document: RemoteLocator) -> bool {
        self.fetching.contains_key(&document)
    }

    /// The file of `document` when its download was left going.
    pub(crate) fn take_fetching(&mut self, document: RemoteLocator) -> Option<i32> {
        self.fetching.remove(&document)
    }

    /// After a time without a connection: that no byte arrived meanwhile does
    /// not make the downloads left going stalled.
    pub(crate) fn forget_stalls(&self) {
        for file in self.fetching.values() {
            crate::transfers::forget_stall(*file);
        }
    }

    /// Requests for a reader that must go on while this session is busy.
    pub fn reader_requests(&self) -> Option<gramvault_telegram::client::Requests> {
        self.client.as_ref().map(|client| client.requests(4))
    }

    /// Keeps the TDLib file `unique_id` for a reader, such as a player (#117):
    /// no other path of this session replaces its download or deletes it.
    /// Taking the session itself, no path can be between its check and its
    /// request meanwhile.
    pub fn lease_file(&mut self, unique_id: &str) -> Option<crate::transfers::FileLease> {
        crate::transfers::FileLease::new(unique_id)
    }

    pub fn take_effect(&mut self) -> Option<SessionEffect> {
        self.effects.pop_front()
    }
    pub(crate) fn drain_updates(&mut self) -> Result<(), LiveError> {
        for _ in 0..self.updates.len() {
            if let Ok(update) = self.updates.try_recv() {
                consume(
                    &mut self.session,
                    &mut self.directory,
                    &mut self.effects,
                    &mut self.transfers,
                    update,
                )?;
            }
        }
        Ok(())
    }
    pub fn saved_selection(&self) -> Option<Selection> {
        self.profile.saved_selection()
    }
    pub fn channels_not_owned(&self) -> usize {
        self.directory.not_owned()
    }
    pub fn channels_complete(&self) -> bool {
        self.directory.is_complete()
    }
    pub fn channel_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<ChannelSummary>, LiveError> {
        Ok(self.directory.page(offset, limit)?)
    }
    /// TDLib's number for the small photo of a chat.
    pub(crate) fn chat_photo(&self, chat: i64) -> Option<i32> {
        self.directory.photo(chat).map(|photo| photo.file)
    }

    /// Drains updates while a request is pending: waiting for a response must
    /// never block the consumer of the bounded update queue.
    /// Opens or closes the archive's channel in TDLib. For channels TDLib
    /// delivers new messages as they arrive only while the chat is open
    /// (STORAGE-02). Nothing is marked as read and nothing is sent.
    pub(crate) async fn set_chat_open(
        &mut self,
        chat_id: i64,
        open: bool,
    ) -> Result<(), LiveError> {
        let kind = if open { "openChat" } else { "closeChat" };
        self.perform(Request::new(json!({"@type": kind, "chat_id": chat_id}))?)
            .await
            .map(|_| ())
    }

    /// Bytes TDLib has sent and received since it started, over every kind
    /// of traffic (#65). A pair read before and after a step gives the real
    /// network cost of that step. None when TDLib cannot tell.
    pub(crate) async fn network_totals(&mut self) -> Option<(u64, u64)> {
        let request =
            Request::new(json!({"@type": "getNetworkStatistics", "only_current": true})).ok()?;
        let response = self.perform(request).await.ok()?;
        let entries = response.payload()["entries"].as_array()?;
        let count = |entry: &serde_json::Value, field: &str| entry[field].as_u64().unwrap_or(0);
        Some(entries.iter().fold((0, 0), |(sent, received), entry| {
            (
                sent.saturating_add(count(entry, "sent_bytes")),
                received.saturating_add(count(entry, "received_bytes")),
            )
        }))
    }

    pub(crate) async fn perform(&mut self, request: Request) -> Result<Response, LiveError> {
        self.perform_observing(request, |_| {}).await
    }

    pub(crate) async fn perform_observing(
        &mut self,
        request: Request,
        mut observe: impl FnMut(&serde_json::Value) + Send,
    ) -> Result<Response, LiveError> {
        let Self {
            client,
            updates,
            session,
            directory,
            effects,
            transfers,
            leaves_offline,
            ..
        } = self;
        let gone = |session: &Session| *leaves_offline && session.connection() != Connection::Ready;
        if gone(session) {
            return Err(SessionError::NotAuthorized.into());
        }
        let response = client
            .as_ref()
            .ok_or(Error::Closed)?
            .request(request, Duration::from_secs(30));
        tokio::pin!(response);
        let result = loop {
            tokio::select! {
                result=&mut response=>break result,
                update=updates.recv()=> {
                    let update = update.ok_or(Error::Closed)?;
                    observe(update.payload());
                    consume(session,directory,effects,transfers,update)?;
                    if gone(session) {
                        return Err(SessionError::NotAuthorized.into());
                    }
                },
            }
        };
        // TDLib's earlier updates may be queued when oneshot wakes first.
        // Drain a finite snapshot, not an unbounded loop during a busy session.
        for _ in 0..updates.len() {
            if let Ok(update) = updates.try_recv() {
                observe(update.payload());
                consume(session, directory, effects, transfers, update)?;
            }
        }
        Ok(result?)
    }

    /// Handles updates for at most limit, stopping at the first one for
    /// which wanted returns true. Returns whether it arrived.
    pub(crate) async fn observe_until(
        &mut self,
        limit: Duration,
        mut wanted: impl FnMut(&serde_json::Value) -> bool + Send,
    ) -> Result<bool, LiveError> {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let Ok(update) = tokio::time::timeout_at(deadline, self.updates.recv()).await else {
                return Ok(false);
            };
            let update = update.ok_or(Error::Closed)?;
            let found = wanted(update.payload());
            consume(
                &mut self.session,
                &mut self.directory,
                &mut self.effects,
                &mut self.transfers,
                update,
            )?;
            if found {
                return Ok(true);
            }
        }
    }

    /// While it is true, a wait for something that can also be looked at later
    /// ends at once: the user waits for the session.
    pub(crate) fn hurry(&self) -> Arc<watch::Sender<bool>> {
        self.hurry.clone()
    }

    /// Bytes sent and size of the file of `operation` being uploaded.
    pub(crate) fn uploading(&self, operation: gramvault_domain::OperationId) -> Option<(u64, u64)> {
        self.transfers.uploading(operation)
    }

    /// While on, a request ends with an error as soon as there is no
    /// connection, instead of holding the session until its time is over. For
    /// reads only: what became of a send would be unknown. Gives what it was.
    pub(crate) fn leave_when_offline(&mut self, leave: bool) -> bool {
        std::mem::replace(&mut self.leaves_offline, leave)
    }

    /// Tells TDLib whether the system has a network: without it TDLib waits
    /// for the network at once instead of retrying for tens of seconds, and
    /// with it back it reconnects at once instead of waiting for its timers.
    pub async fn set_network(&mut self, available: bool) -> Result<(), LiveError> {
        let kind = if available {
            "networkTypeOther"
        } else {
            "networkTypeNone"
        };
        let request = Request::new(serde_json::json!({
            "@type": "setNetworkType",
            "type": { "@type": kind },
        }))?;
        self.perform(request).await?;
        Ok(())
    }

    pub async fn poll_update(&mut self, timeout: Duration) -> Result<(), LiveError> {
        let update = tokio::time::timeout(timeout, self.updates.recv())
            .await
            .map_err(|_| LiveError::AuthTimeout)?
            .ok_or(Error::Closed)?;
        consume(
            &mut self.session,
            &mut self.directory,
            &mut self.effects,
            &mut self.transfers,
            update,
        )
    }

    /// Frontends can wait for local input without stopping update consumption.
    /// The Challenge must still be rechecked when submitting the returned input.
    pub async fn wait_for_input<F: Future>(&mut self, input: F) -> Result<F::Output, LiveError> {
        tokio::pin!(input);
        loop {
            tokio::select! {
                answer=&mut input=>return Ok(answer),
                update=self.updates.recv()=>consume(&mut self.session,&mut self.directory,&mut self.effects,&mut self.transfers,update.ok_or(Error::Closed)?)?,
            }
        }
    }

    /// Whether this session was signed in at some point, also once it ended.
    pub fn was_signed_in(&self) -> bool {
        self.signed_in
    }

    /// TDLib said that the session is over: nothing more comes from it.
    pub(crate) fn closed(&self) -> bool {
        let challenge = self.session.auth().challenge();
        challenge.is_some_and(|challenge| challenge.kind == AuthKind::Closed)
    }

    /// Only parameters and getMe are automatic. Phone/code/password/email,
    /// purchases, registration and device confirmations always remain explicit.
    pub async fn advance(&mut self) -> Result<Challenge, LiveError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            let challenge = self.session.auth().challenge();
            match challenge {
                Some(challenge) if challenge.kind == AuthKind::Parameters => {
                    if self.initialized_generation != Some(challenge.generation) {
                        let parameters = Parameters {
                            database_directory: self.profile.database_directory(),
                            files_directory: self.profile.files_directory(),
                            api_id: self.credentials.api_id(),
                            api_hash: self.credentials.api_hash().into(),
                            database_key: *self.profile.database_key()?,
                            language_code: "it".into(),
                            application_version: env!("CARGO_PKG_VERSION").into(),
                        };
                        let request = self.session.parameters(challenge, parameters)?;
                        self.initialized_generation = Some(challenge.generation);
                        let result = self.perform(request).await;
                        self.finish_auth(challenge, &result);
                        let response = result?;
                        if response.payload()["@type"] != "ok" {
                            return Err(Error::InvalidEnvelope.into());
                        }
                        // perform() consumes auth updates while waiting for the
                        // response. Recheck the challenge now: Phone may already
                        // be current and no further update is required to arrive.
                        continue;
                    }
                }
                Some(challenge) if challenge.kind == AuthKind::Ready => {
                    if self.session.account_id().is_none() {
                        let response = self
                            .perform(Request::new(json!({"@type":"getMe"}))?)
                            .await?;
                        if self.session.auth().challenge() != Some(challenge) {
                            continue;
                        }
                        let account_id = self.session.identify_account(response.payload())?;
                        self.profile.bind_account(account_id)?;
                        self.signed_in = true;
                    }
                    return Ok(challenge);
                }
                Some(challenge) => return Ok(challenge),
                None => {}
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(LiveError::AuthTimeout);
            }
            self.poll_update(remaining).await?;
        }
    }

    fn finish_auth(&mut self, challenge: Challenge, result: &Result<Response, LiveError>) {
        let outcome = match result {
            Ok(_) => Ok(()),
            Err(LiveError::Telegram(error)) => Err(error.clone()),
            Err(_) => Err(Error::InvalidEnvelope),
        };
        self.session
            .auth_request_finished(challenge.generation, outcome);
    }

    pub async fn answer(
        &mut self,
        challenge: Challenge,
        input: AuthInput,
    ) -> Result<(), LiveError> {
        let request = self.session.answer(challenge, input)?;
        let result = self.perform(request).await;
        self.finish_auth(challenge, &result);
        if result?.payload()["@type"] != "ok" {
            return Err(Error::InvalidEnvelope.into());
        }
        Ok(())
    }

    pub async fn load_more_channels(&mut self) -> Result<(), LiveError> {
        if self.session.account_id().is_none() {
            return Err(SessionError::NotAuthorized.into());
        }
        if let Some(request) = self.directory.load_request()? {
            let result = match self.perform(request).await {
                Ok(response) if response.payload()["@type"] == "ok" => Ok(()),
                Ok(_) => Err(Error::InvalidEnvelope),
                Err(LiveError::Telegram(error)) => Err(error),
                Err(error) => return Err(error),
            };
            self.directory.load_finished(result)?;
        }
        Ok(())
    }

    /// Loads every chat of the account, in both lists. loadChats answers
    /// before all the chats it loads have arrived as updates: it is asked
    /// until TDLib says the lists are complete, then the updates still queued
    /// are taken.
    pub(crate) async fn load_chats(&mut self) -> Result<(), LiveError> {
        for _ in 0..CHAT_LOADS {
            if self.channels_complete() {
                break;
            }
            self.load_more_channels().await?;
        }
        self.observe_until(Duration::from_millis(300), |_| false)
            .await?;
        Ok(())
    }

    /// The chats loaded, in the order of the user.
    pub(crate) fn chats(&self) -> Vec<ChatSummary> {
        self.directory.all()
    }

    pub async fn select_channel(
        &mut self,
        chat_id: i64,
        vault_id: Uuid,
    ) -> Result<Selection, LiveError> {
        self.select_channel_inner(chat_id, vault_id, true).await
    }

    /// Selects an archive for this session only: the one the app opens next
    /// stays as it was (#128). The archive can be opened like the saved one,
    /// with every check of account and channel.
    pub async fn visit_channel(
        &mut self,
        chat_id: i64,
        vault_id: Uuid,
    ) -> Result<Selection, LiveError> {
        let selection = self.select_channel_inner(chat_id, vault_id, false).await?;
        self.visited = Some(selection);
        Ok(selection)
    }

    /// The archive chosen for this session without saving it.
    pub(crate) fn visited_selection(&self) -> Option<Selection> {
        self.visited
    }

    pub(crate) async fn select_probe_channel(
        &mut self,
        chat_id: i64,
        diagnostic_id: Uuid,
    ) -> Result<Selection, LiveError> {
        self.select_channel_inner(chat_id, diagnostic_id, false)
            .await
    }

    /// Above TDLib's files and its database, which holds the thumbnails.
    pub(crate) fn session_directory(&self) -> PathBuf {
        self.profile.session_directory()
    }

    pub(crate) fn files_directory(&self) -> PathBuf {
        self.profile.files_directory()
    }

    async fn select_channel_inner(
        &mut self,
        chat_id: i64,
        vault_id: Uuid,
        persist: bool,
    ) -> Result<Selection, LiveError> {
        if chat_id >= 0 || vault_id.is_nil() {
            return Err(SessionError::InvalidChannel.into());
        }
        let account_id = self
            .session
            .account_id()
            .ok_or(SessionError::NotAuthorized)?;
        if self.session.connection() != Connection::Ready {
            return Err(SessionError::NotAuthorized.into());
        }
        let chat = self
            .perform(Request::new(json!({"@type":"getChat","chat_id":chat_id}))?)
            .await?;
        if chat.payload()["id"].as_i64() != Some(chat_id) {
            return Err(Error::InvalidEnvelope.into());
        }
        let group_id = chat.payload()["type"]["supergroup_id"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or(SessionError::InvalidChannel)?;
        let group = self
            .perform(Request::new(
                json!({"@type":"getSupergroup","supergroup_id":group_id}),
            )?)
            .await?;
        let member=self.perform(Request::new(json!({"@type":"getChatMember","chat_id":chat_id,"member_id":{"@type":"messageSenderUser","user_id":account_id}}))?).await?;
        if member.payload()["@type"] != "chatMember"
            || member.payload()["member_id"]["@type"] != "messageSenderUser"
            || member.payload()["member_id"]["user_id"].as_i64() != Some(account_id)
            || self.session.account_id() != Some(account_id)
        {
            return Err(Error::InvalidEnvelope.into());
        }
        let mut group = group.payload().clone();
        group["status"] = member.payload()["status"].clone();
        let selection = self
            .session
            .select_channel(chat.payload(), &group, vault_id)?;
        if persist {
            self.profile.save_selection(selection)?;
        }
        // No bootstrap authority is restored or inferred by selecting a channel.
        Ok(selection)
    }

    /// Creates a private channel owned by this account and returns its chat
    /// id, with description shown under its name. Nothing is published in it.
    pub async fn create_channel(
        &mut self,
        title: &str,
        description: &str,
    ) -> Result<i64, LiveError> {
        if self.session.account_id().is_none() {
            return Err(SessionError::NotAuthorized.into());
        }
        let response = self
            .perform(Request::new(json!({
                "@type": "createNewSupergroupChat",
                "title": title,
                "is_forum": false,
                "is_channel": true,
                "description": description,
                "location": null,
                "message_auto_delete_time": 0,
                "for_import": false,
            }))?)
            .await?;
        let chat = response.payload();
        if chat["@type"] != "chat" || chat["type"]["is_channel"] != true {
            return Err(Error::InvalidEnvelope.into());
        }
        chat["id"]
            .as_i64()
            .filter(|id| *id < 0)
            .ok_or_else(|| Error::InvalidEnvelope.into())
    }

    pub async fn inspect_bootstrap(
        &mut self,
        before_message_id: i64,
    ) -> Result<crate::bootstrap_discovery::DiscoveryPage, LiveError> {
        if before_message_id < 0 {
            return Err(Error::InvalidRequest.into());
        }
        self.inspect_page(before_message_id, 0).await
    }

    /// The oldest messages of the channel, up to 100, asked for from the first
    /// id a server gives. An archive starts in an empty channel, so its
    /// bootstrap is among them whatever came later. Telegram may answer with
    /// less: only what is found here is sure.
    pub(crate) async fn inspect_oldest(
        &mut self,
    ) -> Result<crate::bootstrap_discovery::DiscoveryPage, LiveError> {
        self.inspect_page(1 << 20, -99).await
    }

    async fn inspect_page(
        &mut self,
        from_message_id: i64,
        offset: i32,
    ) -> Result<crate::bootstrap_discovery::DiscoveryPage, LiveError> {
        let selection = self
            .session
            .selected_channel()
            .ok_or(SessionError::NotAuthorized)?;
        let response=self.perform(Request::new(json!({"@type":"getChatHistory","chat_id":selection.chat_id,"from_message_id":from_message_id,"offset":offset,"limit":100,"only_local":false}))?).await?;
        if self.session.selected_channel() != Some(selection) {
            return Err(SessionError::StaleDestination.into());
        }
        Ok(crate::bootstrap_discovery::page(
            response.payload(),
            selection.chat_id,
            // Newer messages than the one named are wanted with an offset.
            if offset == 0 { from_message_id } else { 0 },
        )?)
    }

    async fn close_inner(&mut self, logout: bool) -> Result<(), LiveError> {
        if logout {
            self.session.begin_logout();
        } else {
            self.session.begin_close();
        }
        let client = self.client.take().ok_or(Error::Closed)?;
        let close = async move {
            if logout {
                client.logout().await
            } else {
                client.shutdown().await
            }
        };
        tokio::pin!(close);
        let result = loop {
            tokio::select! {
                result=&mut close=>break result,
                update=self.updates.recv()=>{
                    if let Some(update)=update{consume(&mut self.session,&mut self.directory,&mut self.effects,&mut self.transfers,update)?;}
                    else{break close.await}
                }
            }
        };
        for _ in 0..self.updates.len() {
            if let Ok(update) = self.updates.try_recv() {
                consume(
                    &mut self.session,
                    &mut self.directory,
                    &mut self.effects,
                    &mut self.transfers,
                    update,
                )?;
            }
        }
        result?;
        Ok(())
    }
    pub async fn close(mut self) -> Result<(), LiveError> {
        self.close_inner(false).await
    }
    /// Waits for a session ended elsewhere, from the phone say, to be over:
    /// TDLib deletes what it kept of it, and the next session opens the same
    /// folder. Not longer than `limit` before it is closed. Gives back the
    /// credentials, to begin again with.
    pub async fn ended(mut self, limit: Duration) -> Result<Credentials, LiveError> {
        let deadline = tokio::time::Instant::now() + limit;
        while !self.closed() {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if self.poll_update(left).await.is_err() {
                break;
            }
        }
        let closed = self.close_inner(false).await;
        if let Err(error) = &closed {
            tracing::warn!(event = "session_end_unconfirmed", error = %error);
        }
        closed.map(|()| self.credentials)
    }
    pub async fn logout(mut self) -> Result<(), LiveError> {
        self.close_inner(true).await?;
        self.profile.confirmed_logout(&self.session)?;
        Ok(())
    }

    /// Gives up a sign-in waiting for a QR code to be scanned: TDLib takes a
    /// phone number only in a session begun again (#144). TDLib deletes what
    /// it kept of it; the profile, its key and its archives stay.
    /// Gives back the credentials, to begin again with.
    pub async fn forget_sign_in(mut self) -> Result<Credentials, LiveError> {
        self.close_inner(true).await?;
        Ok(self.credentials)
    }
}
