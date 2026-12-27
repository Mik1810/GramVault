//! The archive checks (#124): the catalog on this PC, the presence of every
//! document on the channel, and the bytes of every document. They only read:
//! nothing is sent, deleted or repaired on the channel. Each result is
//! recorded as it comes, so a check stopped goes on from there.
use super::history::RecoveryError;
use crate::remote::{RemoteBackend, RemoteError, VerifyRequest};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    checks::{CheckKind, StoredDocument},
    queries::RemoteAvailability,
};
use gramvault_domain::VaultId;
use gramvault_protocol::scalars::{ChatId, MessageId, Timestamp};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    path::Path,
    time::{Duration, Instant, SystemTime},
};

/// Most positions Telegram gives at once.
pub const POSITIONS: u16 = 2000;
/// Documents of the catalog looked at in one step.
const PAGE: u16 = 500;
/// Documents to compare read from the catalog at once.
const CONTENT_PAGE: u16 = 200;
/// How long a step goes on: a command waits for it.
const STEP: Duration = Duration::from_millis(400);
/// Failures in a row after which a document, or the rest, is left unchecked.
const TRIES: u32 = 3;
const RETRY: Duration = Duration::from_secs(5);
/// Disk space left free while a document is downloaded.
const SPACE_KEPT: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckScope {
    /// The catalog and the presence: downloads nothing.
    Quick,
    /// Also every byte.
    Full,
    /// Only the presence, again.
    Presence,
    /// Only the bytes not verified since the last full check began.
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStage {
    Catalog,
    Presence,
    Content,
}

/// What a step leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStep {
    /// More to do at once.
    Working,
    /// A download is going on, or a failure is given time.
    Waiting,
    Done,
}

/// How far the current stage is: documents, or bytes for the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CheckProgress {
    pub stage: CheckStage,
    pub done: u64,
    pub total: u64,
}

struct Reading {
    document: StoredDocument,
    /// Room was found for it and its download asked for.
    begun: bool,
    /// Its bytes did not match once: read again before it is called damaged.
    doubted: bool,
}

pub struct ArchiveCheck {
    catalog: CatalogHandle,
    vault: VaultId,
    chat: ChatId,
    scope: CheckScope,
    stage: CheckStage,
    begun: bool,
    /// Documents after the first and up to the second are still to be looked
    /// at. Later ones, uploaded meanwhile, are for the next check.
    range: std::ops::Range<i64>,
    through: i64,
    done: u64,
    total: u64,
    /// Documents seen on the channel, and whether they are all of them.
    seen: HashSet<i64>,
    whole: bool,
    positions: u16,
    since: String,
    next: VecDeque<StoredDocument>,
    reading: Option<Reading>,
    failures: u32,
    given_up: u32,
    not_before: Option<Instant>,
}

fn now() -> Result<Timestamp, RecoveryError> {
    Timestamp::from_system_time(SystemTime::now()).ok_or(RecoveryError::Io)
}

fn space_for(work: &Path, bytes: u64) -> bool {
    fs2::available_space(work).is_ok_and(|free| free >= bytes.saturating_add(SPACE_KEPT))
}

impl ArchiveCheck {
    pub fn new(catalog: CatalogHandle, vault: VaultId, chat: ChatId, scope: CheckScope) -> Self {
        Self {
            catalog,
            vault,
            chat,
            scope,
            stage: match scope {
                CheckScope::Quick | CheckScope::Full => CheckStage::Catalog,
                CheckScope::Presence => CheckStage::Presence,
                CheckScope::Unverified => CheckStage::Content,
            },
            begun: false,
            range: 0..0,
            through: 0,
            done: 0,
            total: 0,
            seen: HashSet::new(),
            whole: false,
            positions: POSITIONS,
            since: String::new(),
            next: VecDeque::new(),
            reading: None,
            failures: 0,
            given_up: 0,
            not_before: None,
        }
    }

    /// Asks for fewer positions at once, as for a channel with many more
    /// documents.
    pub fn with_positions(mut self, positions: u16) -> Self {
        self.positions = positions;
        self
    }

    pub fn vault(&self) -> VaultId {
        self.vault
    }

    pub fn scope(&self) -> CheckScope {
        self.scope
    }

    pub fn stage(&self) -> CheckStage {
        self.stage
    }

    pub fn progress(&self) -> CheckProgress {
        CheckProgress {
            stage: self.stage,
            done: self.done.min(self.total),
            total: self.total,
        }
    }

    fn enter(&mut self, stage: CheckStage) {
        self.stage = stage;
        self.begun = false;
        self.done = 0;
        self.total = 0;
        self.failures = 0;
    }

    /// One short piece of the check. `work` is an existing directory for a
    /// document being compared. An error ends the check; what was recorded
    /// stays, and so do the earlier results of what it did not reach.
    pub async fn step(
        &mut self,
        backend: &impl RemoteBackend,
        work: &Path,
    ) -> Result<CheckStep, RecoveryError> {
        if self.not_before.is_some_and(|at| Instant::now() < at) {
            return Ok(CheckStep::Waiting);
        }
        self.not_before = None;
        match self.stage {
            CheckStage::Catalog => {
                self.check_catalog().await?;
                self.enter(CheckStage::Presence);
                Ok(CheckStep::Working)
            }
            CheckStage::Presence => {
                if self.check_presence(backend).await? {
                    if self.scope != CheckScope::Full {
                        return Ok(CheckStep::Done);
                    }
                    self.enter(CheckStage::Content);
                }
                Ok(CheckStep::Working)
            }
            CheckStage::Content => self.check_content(backend, work).await,
        }
    }

    async fn check_catalog(&mut self) -> Result<(), RecoveryError> {
        let since = now()?.as_str().to_owned();
        let report = self.catalog.check(self.vault).await?;
        self.catalog
            .finish_check(
                self.vault,
                CheckKind::Catalog,
                since,
                0,
                now()?,
                crate::fsck::check_json(&report).to_string(),
            )
            .await?;
        Ok(())
    }

    /// Whether `message` is on the channel, asking about it alone. What else
    /// the answer names is seen too.
    async fn ask(
        &mut self,
        backend: &impl RemoteBackend,
        message: MessageId,
    ) -> Result<bool, RemoteError> {
        let found = backend
            .document_positions(self.chat, Some(message), self.positions)
            .await?;
        self.seen.extend(found.messages.iter().map(|id| id.get()));
        // An archive has at least its own first document: a channel said
        // empty is not an answer.
        if found.total == 0 {
            return Err(RemoteError::Unavailable);
        }
        Ok(found.messages.first() == Some(&message))
    }

    /// One page of the presence check; true at the end.
    async fn check_presence(
        &mut self,
        backend: &impl RemoteBackend,
    ) -> Result<bool, RecoveryError> {
        if !self.begun {
            self.through = self.catalog.newest_document(self.vault).await?;
            // Asked first: without an answer the earlier result stays.
            let listed = backend
                .document_positions(self.chat, None, self.positions)
                .await?;
            if listed.total == 0 {
                return Err(RecoveryError::Unavailable);
            }
            self.whole = listed.messages.len() as u64 == listed.total;
            self.seen = listed.messages.iter().map(|id| id.get()).collect();
            let since = now()?;
            self.since = since.as_str().to_owned();
            self.range = 0..self.through;
            self.catalog
                .begin_check(self.vault, CheckKind::Presence, since)
                .await?;
            let counts = self.catalog.recovery_counts(self.vault).await?;
            self.total = counts.copies_available
                + counts.copies_unknown
                + counts.copies_missing
                + counts.copies_inaccessible;
            self.begun = true;
        }
        // Newest first: an answer names documents older than the one asked
        // about, which are those still to come.
        let page = self
            .catalog
            .stored_documents(self.vault, self.range.clone(), None, true, PAGE)
            .await?;
        if page.is_empty() {
            self.catalog
                .finish_check(
                    self.vault,
                    CheckKind::Presence,
                    self.since.clone(),
                    self.through,
                    now()?,
                    "{}".into(),
                )
                .await?;
            self.seen = HashSet::new();
            return Ok(true);
        }
        let mut present = Vec::new();
        let mut denied = false;
        let started = Instant::now();
        for document in page {
            let message = document.locator.message_id;
            // One marked missing meanwhile was still there when listed.
            let mut there = document.availability != RemoteAvailability::Missing
                && self.seen.contains(&message.get());
            if there && document.availability == RemoteAvailability::Available {
                present.push(document.locator);
            } else {
                if started.elapsed() >= STEP {
                    break;
                }
                // Not in the list: asked about by name before it is called
                // missing, twice when the list was not the whole channel.
                let mut answer = Ok(there);
                if !there && self.failures < TRIES {
                    answer = self.ask(backend, message).await;
                    if answer == Ok(false) && !self.whole {
                        answer = self.ask(backend, message).await;
                    }
                }
                match answer {
                    Ok(found) if found || self.failures < TRIES => {
                        self.failures = 0;
                        there = found;
                        match self.settle(backend, &document, there).await {
                            Err(RecoveryError::Denied) => denied = true,
                            other => other?,
                        }
                    }
                    Ok(_) => {}
                    Err(RemoteError::Denied) => denied = true,
                    Err(_) => self.failures += 1,
                }
                if denied {
                    // Asked again if access comes back.
                    break;
                }
            }
            self.range.end = message.get() - 1;
            self.done += 1;
        }
        if !present.is_empty() {
            self.catalog.mark_seen(self.vault, present, now()?).await?;
        }
        if denied {
            return Err(RecoveryError::Denied);
        }
        Ok(false)
    }

    /// Records the state of a document not known to be available.
    async fn settle(
        &self,
        backend: &impl RemoteBackend,
        document: &StoredDocument,
        there: bool,
    ) -> Result<(), RecoveryError> {
        let state = if !there {
            RemoteAvailability::Missing
        } else {
            match backend.fetch_message(document.locator).await {
                Ok(message) if message.size == document.size => RemoteAvailability::Available,
                // Something else is in its place, or it was cut short.
                Ok(_) => {
                    self.catalog
                        .record_content(self.vault, document.locator, true, now()?)
                        .await?;
                    RemoteAvailability::Inaccessible
                }
                Err(RemoteError::Denied) => return Err(RecoveryError::Denied),
                // On the channel, and nothing more is known of it.
                Err(_) => RemoteAvailability::Unknown,
            }
        };
        self.mark(document, state).await
    }

    async fn mark(
        &self,
        document: &StoredDocument,
        state: RemoteAvailability,
    ) -> Result<(), RecoveryError> {
        match self
            .catalog
            .mark_remote(self.vault, document.locator, state, now()?)
            .await
        {
            // Deleted for good from the archive meanwhile.
            Ok(()) | Err(CatalogError::NotFound) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn begin_content(&mut self) -> Result<(), RecoveryError> {
        let run = self
            .catalog
            .check_run(self.vault, CheckKind::Content)
            .await?;
        self.since = match run {
            Some(run) if self.scope == CheckScope::Unverified => run.since,
            _ => {
                let at = now()?;
                self.catalog
                    .begin_check(self.vault, CheckKind::Content, at.clone())
                    .await?;
                at.as_str().to_owned()
            }
        };
        self.through = self.catalog.newest_document(self.vault).await?;
        self.range = 0..self.through;
        self.next.clear();
        let status = self.catalog.check_status(self.vault).await?;
        self.total = if self.scope == CheckScope::Full {
            status.bytes
        } else {
            status.content_unchecked_bytes
        };
        self.begun = true;
        Ok(())
    }

    async fn check_content(
        &mut self,
        backend: &impl RemoteBackend,
        work: &Path,
    ) -> Result<CheckStep, RecoveryError> {
        if !self.begun {
            self.begin_content().await?;
        }
        let started = Instant::now();
        while started.elapsed() < STEP {
            if self.reading.is_none() {
                if self.next.is_empty() {
                    self.next = self
                        .catalog
                        .stored_documents(
                            self.vault,
                            self.range.clone(),
                            Some(self.since.clone()),
                            false,
                            CONTENT_PAGE,
                        )
                        .await?
                        .into();
                }
                let Some(document) = self.next.pop_front() else {
                    return self.finish_content().await;
                };
                self.reading = Some(Reading {
                    document,
                    begun: false,
                    doubted: false,
                });
            }
            let Some(reading) = self.reading.as_mut() else {
                break;
            };
            let document = &reading.document;
            if !reading.begun && !space_for(work, document.size) {
                tracing::warn!(event = "content_check_no_space", bytes = document.size);
                self.pass();
                continue;
            }
            let request = VerifyRequest {
                locator: document.locator,
                size: document.size,
                sha256: document.sha256,
            };
            reading.begun = true;
            let outcome = backend.verify_document(request, work).await;
            match outcome {
                Ok(false) if !reading.doubted => {
                    reading.doubted = true;
                    reading.begun = false;
                }
                Ok(matches) => {
                    let document = reading.document.clone();
                    self.catalog
                        .record_content(self.vault, document.locator, !matches, now()?)
                        .await?;
                    if matches && document.availability != RemoteAvailability::Available {
                        self.mark(&document, RemoteAvailability::Available).await?;
                    }
                    self.given_up = 0;
                    self.pass();
                }
                Err(RemoteError::Missing) => {
                    let document = reading.document.clone();
                    // Only the channel itself is believed about that.
                    match self.ask(backend, document.locator.message_id).await {
                        Ok(false) => self.mark(&document, RemoteAvailability::Missing).await?,
                        Err(RemoteError::Denied) => return Err(RecoveryError::Denied),
                        _ => {}
                    }
                    backend.abandon_verify().await;
                    self.pass();
                }
                Err(RemoteError::InProgress) => return Ok(CheckStep::Waiting),
                Err(RemoteError::Denied) => return Err(RecoveryError::Denied),
                Err(_) => {
                    self.failures += 1;
                    if self.failures >= TRIES {
                        backend.abandon_verify().await;
                        self.given_up += 1;
                        self.pass();
                        if self.given_up >= TRIES {
                            return self.finish_content().await;
                        }
                    }
                    self.not_before = Some(Instant::now() + RETRY);
                    return Ok(CheckStep::Waiting);
                }
            }
        }
        Ok(CheckStep::Working)
    }

    /// On to the next document, whatever came of this one.
    fn pass(&mut self) {
        if let Some(reading) = self.reading.take() {
            self.range.start = reading.document.locator.message_id.get();
            self.done += reading.document.size;
        }
        self.failures = 0;
    }

    async fn finish_content(&mut self) -> Result<CheckStep, RecoveryError> {
        self.catalog
            .finish_check(
                self.vault,
                CheckKind::Content,
                self.since.clone(),
                self.through,
                now()?,
                "{}".into(),
            )
            .await?;
        Ok(CheckStep::Done)
    }
}
