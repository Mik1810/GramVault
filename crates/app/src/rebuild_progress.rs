//! Progress of a catalog rebuild from the channel (UI-03): which phase runs
//! and how far it is. The restore reports it as it goes; a hook hands each
//! change to the frontend without waiting for the command, like the
//! transfer progress. Counts only: no name, path or content.
use serde::Serialize;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RebuildPhase {
    /// Reading the bootstrap and the keys: no total.
    Channel,
    /// Downloading the checkpoint, in bytes of its parts.
    Checkpoint,
    /// Reading the channel history, newest first. Measured in message ids
    /// from the newest one down to the start of the channel, so `done` of
    /// `total` is an estimate of the share already read.
    History,
    /// Downloading and applying the changes not covered by the checkpoint.
    Events,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RebuildProgress {
    pub phase: RebuildPhase,
    pub done: u64,
    /// 0 when the phase has no total.
    pub total: u64,
    /// Messages read so far in the history phase; 0 in the others.
    pub messages: u64,
}

pub type RebuildHook = Arc<dyn Fn(Option<RebuildProgress>) + Send + Sync>;

/// Where a rebuild reports its progress; does nothing without a hook (the
/// CLI, the tests). Cheap to clone.
#[derive(Clone, Default)]
pub struct RebuildReporter(Option<RebuildHook>);

impl RebuildReporter {
    pub fn new(hook: RebuildHook) -> Self {
        Self(Some(hook))
    }

    pub fn report(&self, phase: RebuildPhase, done: u64, total: u64) {
        self.send(phase, done, total, 0);
    }

    /// The history phase also tells how many messages it has read.
    pub fn report_history(&self, done: u64, total: u64, messages: u64) {
        self.send(RebuildPhase::History, done, total, messages);
    }

    fn send(&self, phase: RebuildPhase, done: u64, total: u64, messages: u64) {
        if let Some(hook) = &self.0 {
            hook(Some(RebuildProgress {
                phase,
                done: if total > 0 { done.min(total) } else { done },
                total,
                messages,
            }));
        }
    }

    /// Clears the progress when dropped: at the end of the rebuild, on
    /// success or error alike.
    pub fn scope(&self) -> RebuildScope {
        RebuildScope(self.clone())
    }
}

impl std::fmt::Debug for RebuildReporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RebuildReporter")
            .field(&self.0.is_some())
            .finish()
    }
}

pub struct RebuildScope(RebuildReporter);

impl Drop for RebuildScope {
    fn drop(&mut self) {
        if let Some(hook) = &(self.0).0 {
            hook(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn reports_reach_the_hook_and_the_scope_clears_them() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let reporter = RebuildReporter::new(Arc::new(move |progress| {
            sink.lock().unwrap().push(progress)
        }));
        {
            let _scope = reporter.scope();
            reporter.report(RebuildPhase::Events, 3, 10);
            // Never more than the total.
            reporter.report(RebuildPhase::Events, 12, 10);
            reporter.report(RebuildPhase::Channel, 0, 0);
            reporter.report_history(40, 100, 340);
        }
        let progress = |phase, done, total, messages| {
            Some(RebuildProgress {
                phase,
                done,
                total,
                messages,
            })
        };
        let seen = seen.lock().unwrap();
        assert_eq!(
            *seen,
            vec![
                progress(RebuildPhase::Events, 3, 10, 0),
                progress(RebuildPhase::Events, 10, 10, 0),
                progress(RebuildPhase::Channel, 0, 0, 0),
                progress(RebuildPhase::History, 40, 100, 340),
                None,
            ]
        );
        // Without a hook nothing happens.
        RebuildReporter::default().report(RebuildPhase::History, 1, 2);
    }
}
