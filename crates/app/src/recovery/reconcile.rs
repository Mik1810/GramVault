//! Reconciliation at startup or reconnect (#22). Local and remote recovery
//! share one meaning of commit: an event counts once it is confirmed and
//! applied by the reducer, whichever path brings it. Nothing is deleted
//! remotely; the report states what is known and what is not.
use super::history::{HistoryScanner, RecoveryError, ReplayReport, ScanProgress};
use crate::{
    remote::{RemoteBackend, RemoteError},
    transfers::{UploadError, UploadService, UploadStep, UploadTransport},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle, content::RecoveryCounts, history::ScanState, outbox::NextStep,
    queries::RemoteAvailability,
};
use gramvault_domain::{Hash256, VaultId, errors::ReadOnlyReason};
use gramvault_protocol::scalars::{ChatId, RemoteLocator, Timestamp};
use std::{path::Path, time::SystemTime};

/// Reachability of the vault channel during the pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Ok,
    /// Permission lost: writes stay suspended, queue and catalog are kept.
    Denied,
    /// Network or service unavailable: not the same as an empty archive.
    Unreachable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    pub access: Access,
    /// Last coherent verified head.
    pub head_seq: u64,
    pub head_hash: Hash256,
    /// Fork, unknown protocol or writer mismatch: the vault is read-only.
    pub read_only: Option<ReadOnlyReason>,
    /// Perimeter of the observed history.
    pub scan: Option<ScanProgress>,
    pub scan_state: Option<ScanState>,
    pub replay: ReplayReport,
    /// Uncertain sends resolved by finding their confirmed receipt.
    pub resolved_operations: u64,
    /// Uncertain sends not found yet: kept, never resent blindly.
    pub still_ambiguous: u64,
    /// Identical copies of a blob left by a repeated data send, registered
    /// in this pass (#61).
    pub copies_recorded: u64,
    pub copies_checked: u64,
    pub counts: RecoveryCounts,
}

fn now() -> Result<Timestamp, RecoveryError> {
    Timestamp::from_system_time(SystemTime::now()).ok_or(RecoveryError::Io)
}

fn epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

enum Stop {
    Denied,
    Unreachable,
}

fn classify(error: RecoveryError) -> Result<Stop, RecoveryError> {
    match error {
        RecoveryError::Denied => Ok(Stop::Denied),
        RecoveryError::Unavailable => Ok(Stop::Unreachable),
        other => Err(other),
    }
}

pub struct Reconciler {
    catalog: CatalogHandle,
    vault: VaultId,
    chat: ChatId,
    upload: UploadService,
}

impl Reconciler {
    pub fn new(catalog: CatalogHandle, chat: ChatId, upload: UploadService) -> Self {
        Self {
            vault: upload.vault(),
            catalog,
            chat,
            upload,
        }
    }

    /// One pass: uncertain sends, incremental history scan and replay, and a
    /// bounded re-check of copies whose availability is unknown.
    pub async fn reconcile<T: RemoteBackend + UploadTransport>(
        &self,
        backend: &T,
        work: &Path,
        copy_checks: u64,
    ) -> Result<ReconcileReport, RecoveryError> {
        let mut report = ReconcileReport {
            access: Access::Ok,
            head_seq: 0,
            head_hash: Hash256::from_bytes([0; 32]),
            read_only: None,
            scan: None,
            scan_state: None,
            replay: ReplayReport::default(),
            resolved_operations: 0,
            still_ambiguous: 0,
            copies_recorded: 0,
            copies_checked: 0,
            counts: RecoveryCounts::default(),
        };
        let stop = match self.run(backend, work, copy_checks, &mut report).await {
            Ok(()) => None,
            Err(error) => Some(classify(error)?),
        };
        report.access = match stop {
            None => Access::Ok,
            Some(Stop::Denied) => Access::Denied,
            Some(Stop::Unreachable) => Access::Unreachable,
        };
        let record = self.catalog.vault(self.vault).await?;
        report.head_seq = record.head_seq;
        report.head_hash = record.head_hash;
        report.read_only = record.read_only;
        report.scan_state = self.catalog.scan_state(self.vault).await?;
        report.counts = self.catalog.recovery_counts(self.vault).await?;
        Ok(report)
    }

    async fn run<T: RemoteBackend + UploadTransport>(
        &self,
        backend: &T,
        work: &Path,
        copy_checks: u64,
        report: &mut ReconcileReport,
    ) -> Result<(), RecoveryError> {
        self.resolve_pending(backend, report).await?;
        let scanner = HistoryScanner::new(self.catalog.clone(), self.vault, self.chat);
        report.scan = Some(scanner.scan(backend, u64::MAX).await?);
        report.replay = scanner.replay(backend, &work.join("events")).await?;
        // Before the copy check, so the copies just registered are read too.
        report.copies_recorded = self.catalog.record_duplicate_copies(self.vault).await?;
        report.copies_checked = self.check_copies(backend, copy_checks).await?;
        Ok(())
    }

    async fn resolve_pending<T: RemoteBackend + UploadTransport>(
        &self,
        backend: &T,
        report: &mut ReconcileReport,
    ) -> Result<(), RecoveryError> {
        let mut after = None;
        loop {
            let page = self
                .catalog
                .pending_operations(self.vault, after, 1000)
                .await?;
            for item in &page.items {
                let id = item.operation_id;
                let op = self.catalog.operation(self.vault, id).await?;
                match op.next_step() {
                    NextStep::ReconcileData => {
                        match self.upload.advance(id, epoch_ms(), backend).await {
                            Ok(UploadStep::ReadyToCommit) => report.resolved_operations += 1,
                            Ok(_) => report.still_ambiguous += 1,
                            // Found, and still being read back: the queue
                            // finishes it. Nothing uncertain to report.
                            Err(UploadError::Remote(RemoteError::InProgress)) => {}
                            Err(UploadError::Remote(error)) => return Err(error.into()),
                            Err(UploadError::Catalog(error)) => return Err(error.into()),
                            Err(_) => report.still_ambiguous += 1,
                        }
                    }
                    NextStep::ReconcileEvent => {
                        match self.upload.reconcile_event(id, backend).await {
                            Ok(Some(_)) => report.resolved_operations += 1,
                            Ok(None) => report.still_ambiguous += 1,
                            Err(UploadError::Remote(RemoteError::InProgress)) => {}
                            Err(UploadError::Remote(error)) => return Err(error.into()),
                            Err(UploadError::Catalog(error)) => return Err(error.into()),
                            Err(_) => report.still_ambiguous += 1,
                        }
                    }
                    _ => {}
                }
            }
            match page.next {
                Some(next) => after = Some(next),
                None => return Ok(()),
            }
        }
    }

    /// Reads copies of unknown availability by reference: found with the
    /// expected size → available; reported missing → missing; a different
    /// document at that reference → inaccessible. Transient errors leave the
    /// state unknown. Bytes are verified only when read (GV-16).
    pub async fn check_copies(
        &self,
        backend: &impl RemoteBackend,
        limit: u64,
    ) -> Result<u64, RecoveryError> {
        let mut checked = 0;
        let mut after = 0;
        while checked < limit {
            let batch = self
                .catalog
                .copies_to_check(self.vault, RemoteAvailability::Unknown, after, 100)
                .await?;
            let Some(last) = batch.last() else {
                break;
            };
            after = last.locator.message_id.get();
            for copy in batch {
                if checked >= limit {
                    break;
                }
                let state = match backend.fetch_message(copy.locator).await {
                    Ok(message) if message.size == copy.size => RemoteAvailability::Available,
                    Ok(_) => RemoteAvailability::Inaccessible,
                    Err(RemoteError::Missing) => RemoteAvailability::Missing,
                    Err(RemoteError::Denied) => return Err(RecoveryError::Denied),
                    Err(_) => continue,
                };
                self.catalog
                    .mark_remote(self.vault, copy.locator, state, now()?)
                    .await?;
                checked += 1;
            }
        }
        Ok(checked)
    }

    /// TDLib `updateDeleteMessages`: removal from the local cache keeps the
    /// remote reference; only a permanent deletion marks the copy missing.
    /// Returns true when a known copy was marked.
    pub async fn apply_deletion(
        &self,
        locator: RemoteLocator,
        is_permanent: bool,
        from_cache: bool,
    ) -> Result<bool, RecoveryError> {
        if !is_permanent || from_cache || locator.chat_id != self.chat {
            return Ok(false);
        }
        match self
            .catalog
            .mark_remote(self.vault, locator, RemoteAvailability::Missing, now()?)
            .await
        {
            Ok(()) => Ok(true),
            Err(CatalogError::NotFound) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}
