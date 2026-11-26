//! Remote history scan, event replay and lookup by known reference (#20).
mod history;

pub use history::{HistoryScanner, Lookup, RecoveryError, ReplayReport, ScanProgress};
