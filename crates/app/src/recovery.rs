//! Remote history scan, event replay and lookup by known reference (#20).
mod checkpoint;
mod history;
mod reconcile;
mod reference;

pub use reconcile::{Access, ReconcileReport, Reconciler};

pub use reference::{
    REFERENCE_FORMAT, REFERENCE_VERSION, RestoreReference, export_reference, load_reference,
};

pub use checkpoint::{
    CheckpointOptions, CheckpointReport, RestoreReport, RestoreSource, create_checkpoint, restore,
    restore_reporting,
};
pub use history::{HistoryScanner, Lookup, RecoveryError, ReplayReport, ScanProgress};

/// How far a rebuild from the channel has come, for the window: the phase
/// and "done of total" in that phase's own unit. Reported at every step, so
/// the window can show a bar, a percentage and an estimated time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum RestoreProgress {
    /// Checkpoint parts downloaded and checked.
    Checkpoint { done: u64, total: u64 },
    /// The channel history read so far, newest to oldest, measured on the
    /// message identifiers: an estimate, as identifiers have gaps.
    Scan { done: u64, total: u64 },
    /// Event documents fetched and applied.
    Replay { done: u64, total: u64 },
}

/// Receives the progress of a rebuild while it runs (None once it ended).
pub type RestoreHook = std::sync::Arc<dyn Fn(Option<RestoreProgress>) + Send + Sync>;

/// A report that goes nowhere, for callers that show no progress.
pub(crate) fn no_report(_: RestoreProgress) {}
