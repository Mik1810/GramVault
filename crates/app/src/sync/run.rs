//! One "Sync now" being applied (#96): what is still to queue, what is on
//! its way and how it ended. It lives with the caller, which sends one block
//! at a time; closing the app leaves the rest for the next sync.
use super::{
    apply::{Block, BlockResult, Content, Entry, Link, Watched},
    auto::Failed,
    plan::{Change, ParentRef, Plan},
};
use gramvault_domain::{NodeId, OperationId};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
};
use uuid::Uuid;

/// More is queued only while fewer operations than this are on their way. A
/// queued file is soon being sent, and "Stop" does not cancel those, so the
/// window is what still finishes after it.
const OUTSTANDING: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// Below the synced folder, with `/`.
    pub relative: String,
    pub reason: String,
    /// For an upload: the file as it was when this run took it.
    pub attempted: Option<Failed>,
}

/// What an operation of the run is about.
#[derive(Debug)]
struct Named {
    relative: String,
    file: bool,
    /// Bytes it uploads.
    size: u64,
    upload: bool,
    /// For an upload: what was sent for it, as far as known.
    attempted: Option<Failed>,
}

#[derive(Debug, Default)]
pub struct Run {
    /// The synced folder.
    source: PathBuf,
    queue: VecDeque<Entry>,
    /// The block sent and not yet answered.
    sent: Vec<Entry>,
    /// In queue order.
    outstanding: Vec<Watched>,
    /// Every entry of the run.
    names: HashMap<OperationId, Named>,
    /// The uploads confirmed, by path.
    pub confirmed: Vec<String>,
    /// Bytes to upload in all, and of the files confirmed.
    pub bytes: u64,
    pub uploaded_bytes: u64,
    pub uploaded: u64,
    pub left: Vec<Left>,
    /// Files in the plan.
    pub files: u64,
    /// After "Stop" what did not finish is not a failure.
    stopped: bool,
    /// The loss of holds its plan makes up for: all the files they may have
    /// protected were shown.
    pub shows_lost: Option<Uuid>,
}

/// The folders of the archive from `node` upwards, as the plan saw them.
fn chain(plan: &Plan, mut node: NodeId) -> Vec<Link> {
    let mut chain = Vec::new();
    while let Some((parent, name)) = plan.known.get(&node) {
        chain.push(Link {
            node,
            parent: *parent,
            name: name.as_str().to_owned(),
            creating: plan.creating.get(&node).copied(),
        });
        node = *parent;
    }
    chain
}

impl Run {
    pub fn new(plan: &Plan) -> Self {
        let mut run = Self {
            source: plan.source.clone(),
            files: plan.items.len() as u64,
            bytes: plan.bytes,
            // Not those that could not be read, or with an edit on its way.
            shows_lost: plan.lost.filter(|_| {
                plan.queued == 0
                    && !plan.skipped.iter().any(|item| {
                        matches!(
                            item.reason,
                            super::plan::Skip::Unreadable | super::plan::Skip::Busy
                        )
                    })
            }),
            ..Self::default()
        };
        // Folders first, parents before children, as the plan lists them.
        let mut created: Vec<(NodeId, OperationId, Vec<Link>)> = Vec::new();
        let place = |created: &[(NodeId, OperationId, Vec<Link>)], parent: ParentRef| match parent {
            ParentRef::Existing(node) => (node, None, chain(plan, node)),
            ParentRef::New(index) => {
                let (node, operation, chain) = &created[index];
                (*node, Some(*operation), chain.clone())
            }
            ParentRef::Pending { node, operation } => (node, Some(operation), chain(plan, node)),
        };
        for folder in &plan.folders {
            let (parent, depends_on, chain) = place(&created, folder.parent);
            let (node, operation) = (NodeId::new_random(), OperationId::new_random());
            let mut below = vec![Link {
                node,
                parent,
                name: folder.name.as_str().to_owned(),
                creating: Some(operation),
            }];
            below.extend(chain.iter().cloned());
            created.push((node, operation, below));
            run.names.insert(
                operation,
                Named {
                    relative: folder.relative.clone(),
                    file: false,
                    size: 0,
                    upload: false,
                    attempted: None,
                },
            );
            run.queue.push_back(Entry {
                operation,
                depends_on,
                parent,
                node,
                name: folder.name.as_str().to_owned(),
                chain,
                content: Content::Folder,
            });
        }
        for item in &plan.items {
            let (parent, depends_on, mut above) = place(&created, item.parent);
            // A move depends on the folders it leaves too.
            if let (Change::Moved { .. }, Some(from)) = (item.change, &item.moved_from) {
                above.extend(chain(plan, from.parent));
            }
            let operation = OperationId::new_random();
            let (node, content) = match item.change {
                Change::New { .. } => (
                    NodeId::new_random(),
                    Content::NewFile {
                        source: item.source.clone(),
                    },
                ),
                Change::Modified { node, revision } => (
                    node,
                    Content::NewVersion {
                        source: item.source.clone(),
                        revision,
                    },
                ),
                Change::Renamed { node, revision } => {
                    let Some(from) = &item.moved_from else {
                        continue;
                    };
                    (
                        node,
                        Content::Rename {
                            revision,
                            from: from.path.clone(),
                            to: item.source.clone(),
                            fingerprint: from.fingerprint,
                        },
                    )
                }
                Change::Moved { node, revision } => {
                    let Some(from) = &item.moved_from else {
                        continue;
                    };
                    (
                        node,
                        Content::Move {
                            old_parent: from.parent,
                            revision,
                            from: from.path.clone(),
                            to: item.source.clone(),
                            fingerprint: from.fingerprint,
                        },
                    )
                }
            };
            let upload = matches!(item.change, Change::New { .. } | Change::Modified { .. });
            run.names.insert(
                operation,
                Named {
                    relative: item.relative.clone(),
                    file: true,
                    size: if upload { item.size } else { 0 },
                    upload,
                    attempted: None,
                },
            );
            run.queue.push_back(Entry {
                operation,
                depends_on,
                parent,
                node,
                name: item.name.as_str().to_owned(),
                chain: above,
                content,
            });
        }
        run
    }

    /// The next block to send, or None when nothing is left to queue or to
    /// wait for. A block without entries only asks how the queue is doing.
    pub fn next_block(&mut self) -> Option<Block> {
        if self.queue.is_empty() && self.outstanding.is_empty() {
            return None;
        }
        let room = OUTSTANDING
            .saturating_sub(self.outstanding.len())
            .min(self.queue.len());
        self.sent = self.queue.drain(..room).collect();
        Some(Block {
            source: Some(self.source.clone()),
            entries: self.sent.clone(),
            watch: self.outstanding.clone(),
        })
    }

    fn leave(&mut self, operation: OperationId, reason: &str) {
        if let Some(named) = self.names.get(&operation) {
            self.left.push(Left {
                relative: named.relative.clone(),
                reason: reason.to_owned(),
                attempted: named.attempted,
            });
        }
    }

    /// Takes the answer to the last block.
    pub fn record(&mut self, result: &BlockResult) {
        for (operation, taken) in &result.attempted {
            if let Some(named) = self.names.get_mut(operation) {
                named.attempted = Some(Failed::File(*taken));
            }
        }
        // What was staged says more than the file as queued.
        for (operation, staged) in &result.failed {
            if let Some((size, sha256)) = *staged
                && let Some(named) = self.names.get_mut(operation)
                && named.upload
            {
                named.attempted = Some(Failed::Content { size, sha256 });
            }
        }
        let ended: HashMap<_, _> = result.finished.iter().copied().collect();
        for (operation, confirmed) in &result.finished {
            if !self.outstanding.iter().any(|w| w.operation == *operation) {
                continue;
            }
            let named = self.names.get(operation);
            // After "Stop" only what failed on its own is a failure.
            if !confirmed
                && (!self.stopped || result.failed.iter().any(|(failed, _)| failed == operation))
            {
                self.leave(*operation, "failed");
            } else if *confirmed && let Some(named) = named.filter(|named| named.file) {
                self.uploaded += 1;
                self.uploaded_bytes += named.size;
                if named.upload {
                    self.confirmed.push(named.relative.clone());
                }
            }
        }
        self.outstanding
            .retain(|watched| !ended.contains_key(&watched.operation));

        let handled: HashMap<_, _> = result.handled.iter().cloned().collect();
        let mut again = Vec::new();
        let mut dropped = HashSet::new();
        for entry in std::mem::take(&mut self.sent) {
            match handled.get(&entry.operation) {
                Some(None) => self.outstanding.push(Watched {
                    operation: entry.operation,
                    depends_on: entry.depends_on,
                }),
                Some(Some(reason)) => {
                    self.leave(entry.operation, reason);
                    dropped.insert(entry.operation);
                }
                None => again.push(entry),
            }
        }
        for entry in again.into_iter().rev() {
            self.queue.push_front(entry);
        }
        // What waited for a folder that was not queued has nowhere to go.
        // The queue lists folders before what they hold.
        for entry in std::mem::take(&mut self.queue) {
            if entry
                .depends_on
                .is_some_and(|parent| dropped.contains(&parent))
            {
                self.leave(entry.operation, "parent_failed");
                dropped.insert(entry.operation);
            } else {
                self.queue.push_back(entry);
            }
        }
    }

    /// "Stop": nothing more is queued; returns what to cancel. A block not
    /// answered may have been queued in part, so it is watched too.
    pub fn stop(&mut self) -> Vec<Watched> {
        self.stopped = true;
        self.queue.clear();
        self.outstanding.extend(
            std::mem::take(&mut self.sent)
                .into_iter()
                .map(|entry| Watched {
                    operation: entry.operation,
                    depends_on: entry.depends_on,
                }),
        );
        self.outstanding.clone()
    }

    /// The oldest file on its way: the one most likely being sent.
    pub fn current(&self) -> Option<&str> {
        self.outstanding
            .iter()
            .filter_map(|watched| self.names.get(&watched.operation))
            .find(|named| named.file)
            .map(|named| named.relative.as_str())
    }

    /// The bytes of the uploads on their way: no more of what is moving can
    /// belong to this run.
    pub fn pending_bytes(&self) -> u64 {
        self.outstanding
            .iter()
            .filter_map(|watched| self.names.get(&watched.operation))
            .map(|named| named.size)
            .sum()
    }

    /// What the run settled, without the queue: to write it down elsewhere.
    pub fn settled(&self) -> Run {
        Run {
            left: self.left.clone(),
            confirmed: self.confirmed.clone(),
            stopped: self.stopped,
            shows_lost: self.shows_lost,
            ..Run::default()
        }
    }

    /// "Stop" left part of the plan undone.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    pub fn outstanding(&self) -> usize {
        self.outstanding.len()
    }
}
