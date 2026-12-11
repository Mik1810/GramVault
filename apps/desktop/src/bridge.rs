//! Core ↔ GUI bridge primitives (#23). No Tauri types here: the IPC layer
//! adapts them, and the logic is tested on every platform.
//!
//! - UI commands get a `CommandId` and are queued with `try_send`: a full
//!   queue answers `Busy` at once and never blocks input or repaint.
//! - Acceptance (queued) and commit (applied by the reducer) are distinct
//!   events.
//! - Every view query carries a generation; a response for an older
//!   generation never replaces the current view.
//! - Closing runs a coordinated shutdown with a deadline, so a hung step
//!   cannot keep the window from closing.
use gramvault_domain::NodeId;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct CommandId(pub u64);

// The frontend can still receive a result from a previous driver after the
// session restarts. IDs stay unique for the lifetime of the desktop process.
static NEXT_COMMAND_ID: AtomicU64 = AtomicU64::new(1);

/// Lightweight signals for the UI; it may ask for a full refresh whenever it
/// suspects it missed one (e.g. a lagged receiver).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CoreEvent {
    /// The command was durably accepted (intention recorded).
    Accepted { id: CommandId },
    /// The resulting event was confirmed and applied.
    Committed { id: CommandId },
    /// Refused or failed, with a short user-facing reason.
    Rejected { id: CommandId, reason: String },
    /// Coalesced progress for a transfer started by the command.
    Progress { id: CommandId, bytes: u64 },
    /// Catalog data changed: views at or below this generation are stale.
    Invalidated { catalog_generation: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submit {
    Accepted(CommandId),
    /// The queue is full; the UI shows "busy" and the click returns at once.
    Busy,
    /// Shutting down: no new work.
    Closed,
}

pub struct CommandBus<C> {
    sender: mpsc::Sender<(CommandId, C)>,
    events: broadcast::Sender<CoreEvent>,
}

impl<C> Clone for CommandBus<C> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            events: self.events.clone(),
        }
    }
}

/// Core side of the bus: consumes commands and publishes events.
pub struct CommandQueue<C> {
    receiver: mpsc::Receiver<(CommandId, C)>,
    events: broadcast::Sender<CoreEvent>,
}

impl<C: Send + 'static> CommandBus<C> {
    pub fn new(capacity: usize) -> (Self, CommandQueue<C>) {
        let (sender, receiver) = mpsc::channel(capacity.max(1));
        let (events, _) = broadcast::channel(256);
        (
            Self {
                sender,
                events: events.clone(),
            },
            CommandQueue { receiver, events },
        )
    }

    /// Never awaits: safe to call from a UI handler.
    pub fn submit(&self, command: C) -> Submit {
        let id = CommandId(NEXT_COMMAND_ID.fetch_add(1, Ordering::Relaxed));
        match self.sender.try_send((id, command)) {
            Ok(()) => Submit::Accepted(id),
            Err(mpsc::error::TrySendError::Full(_)) => Submit::Busy,
            Err(mpsc::error::TrySendError::Closed(_)) => Submit::Closed,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }
}

impl<C> CommandQueue<C> {
    pub async fn next(&mut self) -> Option<(CommandId, C)> {
        self.receiver.recv().await
    }

    /// Lost events are not an error: a lagged UI asks for a full refresh.
    pub fn emit(&self, event: CoreEvent) {
        let _ = self.events.send(event);
    }

    /// Stops accepting commands; queued ones can still be drained.
    pub fn close(&mut self) {
        self.receiver.close();
    }

    /// Hands the receiver to a consumer that runs its own loop (the TDLib
    /// driver); events then go through the sender kept by the bus.
    pub fn into_receiver(self) -> mpsc::Receiver<(CommandId, C)> {
        self.receiver
    }
}

/// Monotonic view generations shared by the IPC handlers.
#[derive(Clone, Default)]
pub struct ViewGate(Arc<AtomicU64>);

impl ViewGate {
    /// A newer request supersedes every older one.
    pub fn begin(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Records a generation chosen by the frontend; returns false if a newer
    /// one is already known (the request can be skipped).
    pub fn observe(&self, generation: u64) -> bool {
        self.0.fetch_max(generation, Ordering::AcqRel) <= generation
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.0.load(Ordering::Acquire) == generation
    }
}

/// What the UI keeps: identity and navigation state, never the catalog.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ViewModel {
    pub generation: u64,
    pub folder: Option<NodeId>,
    pub prefix: Option<String>,
    pub page: Option<String>,
    pub breadcrumb: Vec<NodeId>,
    pub selection: BTreeSet<NodeId>,
    pub pending: BTreeMap<CommandId, String>,
}

impl ViewModel {
    fn bump(&mut self) -> u64 {
        self.generation += 1;
        self.page = None;
        self.generation
    }

    pub fn navigate(&mut self, folder: Option<NodeId>) -> u64 {
        self.folder = folder;
        self.prefix = None;
        self.selection.clear();
        self.bump()
    }

    pub fn search(&mut self, prefix: &str) -> u64 {
        self.prefix = (!prefix.trim().is_empty()).then(|| prefix.trim().to_owned());
        self.bump()
    }

    /// Accepts a response only for the current generation.
    pub fn accept<T>(&mut self, generation: u64, breadcrumb: Vec<NodeId>, view: T) -> Option<T> {
        (generation == self.generation).then(|| {
            self.breadcrumb = breadcrumb;
            view
        })
    }

    pub fn toggle(&mut self, node: NodeId) {
        if !self.selection.remove(&node) {
            self.selection.insert(node);
        }
    }

    pub fn submitted(&mut self, outcome: Submit, label: &str) -> Submit {
        if let Submit::Accepted(id) = outcome {
            self.pending.insert(id, label.to_owned());
        }
        outcome
    }

    /// Returns true when the view should be refreshed.
    pub fn on_event(&mut self, event: &CoreEvent) -> bool {
        match event {
            CoreEvent::Committed { id } | CoreEvent::Rejected { id, .. } => {
                self.pending.remove(id);
                true
            }
            CoreEvent::Invalidated { .. } => true,
            CoreEvent::Accepted { .. } | CoreEvent::Progress { .. } => false,
        }
    }
}

pub type Step = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownReport {
    pub completed: Vec<&'static str>,
    /// The step still running at the deadline; the rest was skipped and the
    /// durable state lets the next start resume or reconcile.
    pub forced: Option<&'static str>,
}

/// Runs closing steps in order (stop new jobs, save state, close TDLib
/// without logout, close the catalog) within one overall deadline.
pub async fn shutdown(steps: Vec<(&'static str, Step)>, deadline: Duration) -> ShutdownReport {
    let start = Instant::now();
    let mut completed = Vec::new();
    for (name, step) in steps {
        let left = deadline.saturating_sub(start.elapsed());
        if tokio::time::timeout(left, step).await.is_err() {
            return ShutdownReport {
                completed,
                forced: Some(name),
            };
        }
        completed.push(name);
    }
    ShutdownReport {
        completed,
        forced: None,
    }
}

#[cfg(test)]
mod tests;
