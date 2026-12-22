//! One "Sync now" being applied (#96): what is still to queue, what is on
//! its way and how it ended. It lives with the caller, which sends one block
//! at a time; closing the app leaves the rest for the next sync.
use super::{
    apply::{Block, BlockResult, Content, Entry, Link, Watched},
    plan::{Change, ParentRef, Plan},
};
use gramvault_domain::{NodeId, OperationId};
use std::collections::{HashMap, HashSet, VecDeque};

/// More is queued only while fewer operations than this are on their way. A
/// queued file is soon being sent, and "Stop" does not cancel those, so the
/// window is what still finishes after it.
const OUTSTANDING: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// Below the synced folder, with `/`.
    pub relative: String,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Run {
    queue: VecDeque<Entry>,
    /// The block sent and not yet answered.
    sent: Vec<Entry>,
    /// In queue order.
    outstanding: Vec<Watched>,
    /// Path and whether it is a file, of every entry.
    names: HashMap<OperationId, (String, bool)>,
    pub uploaded: u64,
    pub left: Vec<Left>,
    /// Files in the plan.
    pub files: u64,
    /// After "Stop" what did not finish is not a failure.
    stopped: bool,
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
            files: plan.items.len() as u64,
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
            run.names
                .insert(operation, (folder.relative.clone(), false));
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
            let (parent, depends_on, chain) = place(&created, item.parent);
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
            };
            run.names.insert(operation, (item.relative.clone(), true));
            run.queue.push_back(Entry {
                operation,
                depends_on,
                parent,
                node,
                name: item.name.as_str().to_owned(),
                chain,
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
            entries: self.sent.clone(),
            watch: self.outstanding.clone(),
        })
    }

    fn leave(&mut self, operation: OperationId, reason: &str) {
        if let Some((relative, _)) = self.names.get(&operation) {
            self.left.push(Left {
                relative: relative.clone(),
                reason: reason.to_owned(),
            });
        }
    }

    /// Takes the answer to the last block.
    pub fn record(&mut self, result: &BlockResult) {
        let ended: HashMap<_, _> = result.finished.iter().copied().collect();
        for (operation, confirmed) in &result.finished {
            if !self.outstanding.iter().any(|w| w.operation == *operation) {
                continue;
            }
            let file = self.names.get(operation).is_some_and(|(_, file)| *file);
            if !confirmed && !self.stopped {
                self.leave(*operation, "failed");
            } else if *confirmed && file {
                self.uploaded += 1;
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

    pub fn outstanding(&self) -> usize {
        self.outstanding.len()
    }
}
