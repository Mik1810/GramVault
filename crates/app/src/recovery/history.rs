//! Newest-first history pages become persistent observations; events are
//! then fetched oldest first and applied in sequence order by the reducer.
//! A scan describes what the API returned. Chain completeness is a separate
//! property, checked through seq and hashes.
use crate::{
    rebuild_progress::{RebuildPhase, RebuildReporter},
    remote::{RemoteBackend, RemoteError, RemoteMessage},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    apply::{ApplyOutcome, ConfirmedEvent},
    history::{MarkerType, Observation, ScanPage, Validation},
};
use gramvault_domain::{OperationId, VaultId, errors::ReadOnlyReason};
use gramvault_protocol::{
    caption::{ArchiveCaption, Caption, Marker},
    crypto::SEAL_OVERHEAD,
    limits::MAX_CONTROL_DOCUMENT_BYTES,
    scalars::{ChatId, MessageId, RemoteLocator, WireId},
};
use std::{fs, path::Path};

/// Event documents downloaded together during a replay (#65). Each costs
/// a round trip of about 0.4 s on a real channel (GV-26) and only a few
/// hundred bytes: a handful at once uses the round trips, not the line, and
/// stays far from what Telegram asks to slow down.
const EVENT_DOWNLOADS: usize = 6;

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("access to the vault channel was denied")]
    Denied,
    #[error("Telegram is unreachable; the scan resumes from its saved cursor")]
    Unavailable,
    #[error("recovery work directory is not usable")]
    Io,
    /// The checkpoint restored is on the branch that lost a fork
    /// (STORAGE-03): restore again, in a new catalog, without it.
    #[error("the checkpoint is on the branch that lost a fork")]
    LosingCheckpoint(RemoteLocator),
}

impl From<RemoteError> for RecoveryError {
    fn from(error: RemoteError) -> Self {
        match error {
            RemoteError::Denied => Self::Denied,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanProgress {
    /// The API returned no older message: the accessible history is done.
    Complete { pages: u64, observed: u64 },
    /// Page budget used; call again to continue from the saved cursor.
    Partial { pages: u64, observed: u64 },
    /// A page returned only messages already recorded: not a success.
    /// Retry later or diagnose; nothing is skipped.
    NoProgress { cursor: i64 },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReplayReport {
    pub applied: u64,
    pub already_applied: u64,
    /// Buffered until the missing earlier events arrive.
    pub waiting: u64,
    /// Not buffered (gap larger than the buffer); retried on the next pass.
    pub deferred: u64,
    pub invalid: u64,
    pub unavailable: u64,
    pub blocked: Option<ReadOnlyReason>,
    /// Events of a branch that lost a fork (STORAGE-03): they change nothing.
    pub set_aside: u64,
}

/// Result of reading one known reference directly, outside pagination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Found(RemoteMessage),
    Missing,
    Denied,
    /// Transient: never interpreted as a deletion.
    Unavailable,
}

pub struct HistoryScanner {
    catalog: CatalogHandle,
    vault: VaultId,
    chat: ChatId,
    page_limit: u16,
    progress: RebuildReporter,
}

impl HistoryScanner {
    pub fn new(catalog: CatalogHandle, vault: VaultId, chat: ChatId) -> Self {
        Self {
            catalog,
            vault,
            chat,
            page_limit: 100,
            progress: RebuildReporter::default(),
        }
    }

    /// Reports the scan and the replay as phases of a rebuild (UI-03).
    pub fn with_progress(mut self, progress: RebuildReporter) -> Self {
        self.progress = progress;
        self
    }

    /// Pages larger than 100 are not supported by TDLib.
    pub fn with_page_limit(mut self, limit: u16) -> Self {
        self.page_limit = limit.clamp(1, 100);
        self
    }

    /// An encrypted archive (#90) reads `GV2` captions, a protocol 1 one
    /// `GV1` captions.
    fn classify(&self, message: &RemoteMessage, encrypted: bool) -> Observation {
        let ours: WireId = self.vault.into();
        let caption = match Caption::for_archive(&message.caption, encrypted) {
            ArchiveCaption::Caption(caption) => caption,
            ArchiveCaption::Key { vault_id, .. } => {
                return Observation {
                    locator: message.locator,
                    marker: if vault_id == ours {
                        MarkerType::Key
                    } else {
                        MarkerType::Invalid
                    },
                    operation_id: None,
                    validation: Validation::Unvalidated,
                };
            }
        };
        let (marker, operation_id) = match caption {
            Caption::External => (MarkerType::External, None),
            Caption::InvalidMarker => (MarkerType::Invalid, None),
            Caption::UnknownVersion => (MarkerType::Unknown, None),
            // A marker of another vault in this channel is not ours to apply.
            Caption::Marker(marker) if marker.vault_id() != ours => (MarkerType::Invalid, None),
            Caption::Marker(marker) => match marker {
                Marker::Bootstrap { .. } => (MarkerType::Bootstrap, None),
                // A part of a large file is data like a whole copy (#87).
                Marker::Data { operation_id, .. } | Marker::DataPart { operation_id, .. } => {
                    (MarkerType::Data, Some(OperationId::from(operation_id)))
                }
                Marker::Event { operation_id, .. } => {
                    (MarkerType::Event, Some(OperationId::from(operation_id)))
                }
                Marker::CheckpointPart { .. } => (MarkerType::CheckpointPart, None),
                Marker::Checkpoint { .. } => (MarkerType::Checkpoint, None),
            },
        };
        Observation {
            locator: message.locator,
            marker,
            operation_id,
            validation: Validation::Unvalidated,
        }
    }

    /// Records up to `max_pages` pages. The newest message at the start of a
    /// generation bounds it; later messages wait for the next catch-up.
    pub async fn scan(
        &self,
        backend: &impl RemoteBackend,
        max_pages: u64,
    ) -> Result<ScanProgress, RecoveryError> {
        let encrypted = self.catalog.vault(self.vault).await?.is_encrypted();
        let mut state = match self.catalog.scan_state(self.vault).await? {
            Some(state) if !state.complete => state,
            _ => {
                let newest = backend.history_page(self.chat, None, 1).await?;
                let upper = newest.first().map(|m| m.locator.message_id);
                self.catalog.begin_scan(self.vault, upper).await?
            }
        };
        let (mut pages, mut observed) = (0, 0);
        // Message ids grow along the channel: the share between the newest
        // id and the cursor estimates how much of the history is read.
        let top = u64::try_from(state.upper.map_or(0, MessageId::get)).unwrap_or(0);
        let read = |state: &gramvault_catalog::history::ScanState| {
            if state.complete {
                top
            } else {
                top.saturating_sub(u64::try_from(state.cursor).unwrap_or(0))
                    .min(top)
            }
        };
        if state.cursor == 0 && !state.complete {
            self.progress.report_history(0, top, 0);
        } else {
            self.progress.report_history(read(&state), top, 0);
        }
        while !state.complete {
            if pages >= max_pages {
                return Ok(ScanProgress::Partial { pages, observed });
            }
            let upper = state.upper.map_or(0, MessageId::get);
            let bound = if state.cursor == 0 {
                upper.saturating_add(1)
            } else {
                state.cursor
            };
            let before = MessageId::new(bound).ok_or(CatalogError::Corrupt)?;
            let page = backend
                .history_page(self.chat, Some(before), self.page_limit)
                .await?;
            pages += 1;
            // Overlap and anything newer than the bound are dropped here; a
            // short page is not the end of the history.
            let fresh: Vec<_> = page
                .iter()
                .filter(|m| m.locator.chat_id == self.chat && m.locator.message_id.get() < bound)
                .collect();
            if fresh.is_empty() && !page.is_empty() {
                return Ok(ScanProgress::NoProgress {
                    cursor: state.cursor,
                });
            }
            let cursor = fresh.iter().map(|m| m.locator.message_id).min();
            let observations: Vec<_> = fresh.iter().map(|m| self.classify(m, encrypted)).collect();
            observed += observations.len() as u64;
            state = self
                .catalog
                .record_scan_page(ScanPage {
                    vault_id: self.vault,
                    generation: state.generation,
                    observations,
                    cursor,
                    complete: page.is_empty(),
                })
                .await?;
            self.progress.report_history(read(&state), top, observed);
        }
        Ok(ScanProgress::Complete { pages, observed })
    }

    /// Fetches observed event documents oldest first, within the control
    /// document limit, and lets the reducer apply them in seq order. Data
    /// documents are never downloaded to rebuild folders.
    pub async fn replay(
        &self,
        backend: &impl RemoteBackend,
        work: &Path,
    ) -> Result<ReplayReport, RecoveryError> {
        if !work.is_absolute() {
            return Err(RecoveryError::Io);
        }
        fs::create_dir_all(work).map_err(|_| RecoveryError::Io)?;
        // A sealed event (#90) is a little larger than its plaintext.
        let limit = if self.catalog.vault(self.vault).await?.is_encrypted() {
            MAX_CONTROL_DOCUMENT_BYTES + SEAL_OVERHEAD
        } else {
            MAX_CONTROL_DOCUMENT_BYTES
        };
        // Events a restored checkpoint already covers (same message, same
        // operation) are not downloaded again: the checkpoint verified them.
        let mut report = ReplayReport {
            already_applied: self.catalog.settle_registered_events(self.vault).await?,
            ..ReplayReport::default()
        };
        // What is left is downloaded a few documents at a time and applied
        // one by one, in the order read (#65): «X of N».
        let total = self
            .catalog
            .count_observations(self.vault, MarkerType::Event, Some(Validation::Unvalidated))
            .await?;
        let mut done = 0;
        self.progress.report(RebuildPhase::Events, done, total);
        let mut after = 0;
        loop {
            let batch = self
                .catalog
                .observations(
                    self.vault,
                    MarkerType::Event,
                    Some(Validation::Unvalidated),
                    after,
                    100,
                )
                .await?;
            let Some(last) = batch.last() else {
                break;
            };
            after = last.locator.message_id.get();
            for window in batch.chunks(EVENT_DOWNLOADS) {
                let paths: Vec<_> = window
                    .iter()
                    .map(|observation| {
                        work.join(format!(
                            "event-{}-{}.part",
                            observation.locator.message_id.get(),
                            uuid::Uuid::new_v4()
                        ))
                    })
                    .collect();
                let fetched = backend
                    .download_documents(
                        window
                            .iter()
                            .zip(&paths)
                            .map(|(observation, path)| (observation.locator, path.clone()))
                            .collect(),
                        limit,
                    )
                    .await;
                // Read every file of the window before applying any, so an
                // early return leaves none of them behind.
                let read: Vec<Result<Vec<u8>, RecoveryError>> = paths
                    .iter()
                    .zip(fetched)
                    .map(|(path, fetched)| {
                        let bytes = match fetched {
                            Ok(()) => fs::read(path).map_err(|_| RecoveryError::Io),
                            Err(error) => Err(error.into()),
                        };
                        let _ = fs::remove_file(path);
                        bytes
                    })
                    .collect();
                for (observation, bytes) in window.iter().zip(read) {
                    done += 1;
                    self.progress.report(RebuildPhase::Events, done, total);
                    let bytes = match bytes {
                        Ok(bytes) => bytes,
                        Err(RecoveryError::Denied) => return Err(RecoveryError::Denied),
                        Err(_) => {
                            report.unavailable += 1;
                            continue;
                        }
                    };
                    let outcome = self
                        .catalog
                        .apply_confirmed(
                            self.vault,
                            ConfirmedEvent {
                                remote: observation.locator,
                                bytes,
                            },
                        )
                        .await;
                    let validation = match outcome {
                        Ok(ApplyOutcome::Applied { .. }) => {
                            report.applied += 1;
                            Some(Validation::Valid)
                        }
                        Ok(ApplyOutcome::AlreadyApplied { .. }) => {
                            report.already_applied += 1;
                            Some(Validation::Valid)
                        }
                        Ok(ApplyOutcome::WaitingForGap { buffered: true, .. }) => {
                            report.waiting += 1;
                            Some(Validation::Valid)
                        }
                        Ok(ApplyOutcome::WaitingForGap {
                            buffered: false, ..
                        }) => {
                            report.deferred += 1;
                            None
                        }
                        // Not downloaded again: it stays aside on every reading.
                        Ok(ApplyOutcome::SetAside { .. }) => {
                            report.set_aside += 1;
                            Some(Validation::Conflict)
                        }
                        Ok(ApplyOutcome::Blocked { reason }) => {
                            report.blocked = Some(reason);
                            Some(if reason == ReadOnlyReason::UnknownProtocol {
                                Validation::UnknownProtocol
                            } else {
                                Validation::Conflict
                            })
                        }
                        Err(CatalogError::InvalidEvent) => {
                            report.invalid += 1;
                            Some(Validation::Invalid)
                        }
                        Err(error) => return Err(error.into()),
                    };
                    if let Some(validation) = validation {
                        self.catalog
                            .set_observation(self.vault, observation.locator, validation)
                            .await?;
                    }
                    // Buffered successors become applicable as soon as a gap closes.
                    while let Some(ApplyOutcome::Applied { .. }) =
                        self.catalog.resume_replay(self.vault).await?
                    {
                        report.applied += 1;
                    }
                }
            }
        }
        Ok(report)
    }

    /// Reads one known reference (bootstrap, checkpoint, part) directly.
    pub async fn lookup(&self, backend: &impl RemoteBackend, locator: RemoteLocator) -> Lookup {
        if locator.chat_id != self.chat {
            return Lookup::Denied;
        }
        match backend.fetch_message(locator).await {
            Ok(message) if message.locator == locator => Lookup::Found(message),
            Ok(_) => Lookup::Unavailable,
            Err(RemoteError::Missing) => Lookup::Missing,
            Err(RemoteError::Denied) => Lookup::Denied,
            Err(_) => Lookup::Unavailable,
        }
    }
}
