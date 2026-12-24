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
    CheckpointJob, CheckpointOptions, CheckpointReport, CheckpointStep, KEEP_CHECKPOINTS,
    PruneReport, RestoreReport, RestoreSource, create_checkpoint, prune_checkpoints, restore,
    restore_with_progress,
};
pub use history::{HistoryScanner, Lookup, RecoveryError, ReplayReport, ScanProgress};
