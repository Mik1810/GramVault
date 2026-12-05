//! Changes made to an archive folder outside the app (#52, phase 2): what a
//! rename or a deletion seen there means for the archive, and how a burst of
//! them (a folder deleted file by file, several files moved at once) becomes
//! few commands. Platform-neutral; the adapter only reports the paths.
use super::{Snapshot, local::temporary};
use crate::driver::Command;
use gramvault_domain::{NodeId, VaultId};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One change to the archive, as asked from the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalEdit {
    Rename {
        node: NodeId,
        name: String,
    },
    Move {
        node: NodeId,
        parent: NodeId,
    },
    /// `path` is the node's place in the folder, to tell what is inside.
    Trash {
        node: NodeId,
        path: PathBuf,
    },
}

/// What to answer Windows for a rename or a deletion in the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Nothing changes in the archive (same place and name).
    Allow,
    Edit(LocalEdit),
    /// Not something the archive can do in one step: Windows undoes it.
    Refuse,
}

/// `source` is where the item is now and `target` the new path, both below
/// the archive folder; `target` is None when the item leaves it (the Recycle
/// Bin, a deletion, another folder outside). Renames to or from a temporary
/// name, and deleting such a file, are a program saving through a temporary
/// copy: nothing changes in the archive, and the saved file is uploaded as a
/// new version once it settles.
pub fn decide(snapshot: &Snapshot, node: NodeId, source: &Path, target: Option<&Path>) -> Decision {
    let is_temporary = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(temporary)
    };
    if is_temporary(source) || target.is_some_and(is_temporary) {
        return Decision::Allow;
    }
    let Some(item) = snapshot.items.get(&node) else {
        return Decision::Refuse;
    };
    let Some(target) = target else {
        return Decision::Edit(LocalEdit::Trash {
            node,
            path: item.path.clone(),
        });
    };
    let (Some(name), Some(parent)) = (target.file_name(), target.parent()) else {
        return Decision::Refuse;
    };
    let Some(name) = name.to_str() else {
        return Decision::Refuse;
    };
    let same_parent = same_path(parent, item.path.parent().unwrap_or(Path::new("")));
    let same_name = item.path.file_name().and_then(|own| own.to_str()) == Some(name);
    match (same_parent, same_name) {
        (true, true) => Decision::Allow,
        (true, false) => Decision::Edit(LocalEdit::Rename {
            node,
            name: name.to_owned(),
        }),
        (false, true) => match snapshot.folder_at(parent) {
            Some(parent) => Decision::Edit(LocalEdit::Move { node, parent }),
            None => Decision::Refuse,
        },
        // Moved and renamed at once: two steps in the archive.
        (false, false) => Decision::Refuse,
    }
}

/// Windows compares names ignoring case.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    let names = |path: &Path| {
        path.components()
            .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
    };
    names(a) == names(b)
}

/// How long a burst of changes is waited for before it is sent.
pub const SETTLE: Duration = Duration::from_millis(800);

/// Changes waiting to become commands.
#[derive(Debug, Default)]
pub struct EditQueue {
    pending: Vec<(VaultId, LocalEdit)>,
    last: Option<Instant>,
}

impl EditQueue {
    pub const fn new() -> Self {
        Self {
            pending: Vec::new(),
            last: None,
        }
    }

    pub fn push(&mut self, vault: VaultId, edit: LocalEdit, now: Instant) {
        self.pending.push((vault, edit));
        self.last = Some(now);
    }

    /// Once nothing new came for `SETTLE`: the commands, renames one by one,
    /// moves to the same folder together, trashed items together without
    /// those inside another one trashed with them.
    pub fn due(&mut self, now: Instant) -> Vec<(VaultId, Command)> {
        if self
            .last
            .is_none_or(|last| now.duration_since(last) < SETTLE)
        {
            return Vec::new();
        }
        self.last = None;
        let pending = std::mem::take(&mut self.pending);
        let mut commands: Vec<(VaultId, Command)> = Vec::new();
        for (vault, edit) in &pending {
            match edit {
                LocalEdit::Rename { node, name } => commands.push((
                    *vault,
                    Command::Rename {
                        node: *node,
                        name: name.clone(),
                    },
                )),
                LocalEdit::Move { node, parent } => {
                    let joined = commands
                        .iter_mut()
                        .find_map(|(known, command)| match command {
                            Command::Move {
                                nodes, parent: to, ..
                            } if known == vault && to == parent => Some(nodes),
                            _ => None,
                        });
                    match joined {
                        Some(nodes) => nodes.push(*node),
                        None => commands.push((
                            *vault,
                            Command::Move {
                                node: None,
                                nodes: vec![*node],
                                parent: *parent,
                            },
                        )),
                    }
                }
                LocalEdit::Trash { node, path } => {
                    let inside_another = pending.iter().any(|(other_vault, other)| {
                        matches!(other, LocalEdit::Trash { path: outer, node: other_node }
                            if other_vault == vault && other_node != node && path.starts_with(outer))
                    });
                    if inside_another {
                        continue;
                    }
                    let joined = commands
                        .iter_mut()
                        .find_map(|(known, command)| match command {
                            Command::Trash { nodes, .. } if known == vault => Some(nodes),
                            _ => None,
                        });
                    match joined {
                        Some(nodes) if !nodes.contains(node) => nodes.push(*node),
                        Some(_) => {}
                        None => commands.push((
                            *vault,
                            Command::Trash {
                                node: None,
                                nodes: vec![*node],
                            },
                        )),
                    }
                }
            }
        }
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::tests::{ROOT, dir, file, id, vault};

    fn source(snapshot: &Snapshot, n: u128) -> PathBuf {
        snapshot
            .items
            .get(&id(n))
            .map(|item| item.path.clone())
            .unwrap_or_else(|| PathBuf::from("gone.txt"))
    }

    fn tree() -> Snapshot {
        Snapshot::from_tree(
            id(ROOT),
            vec![
                dir(1, ROOT, "Docs"),
                file(2, 1, "a.txt"),
                dir(3, ROOT, "Other"),
                file(4, ROOT, "b.txt"),
            ],
        )
    }

    #[test]
    fn a_new_name_renames_a_new_folder_moves_and_leaving_trashes() {
        let snapshot = tree();
        assert_eq!(
            decide(
                &snapshot,
                id(2),
                &source(&snapshot, 2),
                Some(&Path::new("Docs").join("c.txt"))
            ),
            Decision::Edit(LocalEdit::Rename {
                node: id(2),
                name: "c.txt".into()
            })
        );
        assert_eq!(
            decide(
                &snapshot,
                id(2),
                &source(&snapshot, 2),
                Some(&Path::new("other").join("a.txt"))
            ),
            Decision::Edit(LocalEdit::Move {
                node: id(2),
                parent: id(3)
            }),
            "folders are found ignoring case"
        );
        assert_eq!(
            decide(
                &snapshot,
                id(4),
                &source(&snapshot, 4),
                Some(&Path::new("Docs").join("b.txt"))
            ),
            Decision::Edit(LocalEdit::Move {
                node: id(4),
                parent: id(1)
            })
        );
        assert_eq!(
            decide(
                &snapshot,
                id(2),
                &source(&snapshot, 2),
                Some(Path::new("a.txt"))
            ),
            Decision::Edit(LocalEdit::Move {
                node: id(2),
                parent: id(ROOT)
            }),
            "to the top of the archive"
        );
        assert_eq!(
            decide(&snapshot, id(1), &source(&snapshot, 1), None),
            Decision::Edit(LocalEdit::Trash {
                node: id(1),
                path: "Docs".into()
            })
        );
    }

    #[test]
    fn two_steps_at_once_or_unknown_places_are_refused() {
        let snapshot = tree();
        assert_eq!(
            decide(
                &snapshot,
                id(2),
                &source(&snapshot, 2),
                Some(&Path::new("Other").join("c.txt"))
            ),
            Decision::Refuse
        );
        assert_eq!(
            decide(
                &snapshot,
                id(2),
                &source(&snapshot, 2),
                Some(&Path::new("Nope").join("a.txt"))
            ),
            Decision::Refuse
        );
        assert_eq!(
            decide(&snapshot, id(99), &source(&snapshot, 99), None),
            Decision::Refuse
        );
        assert_eq!(
            decide(
                &snapshot,
                id(2),
                &source(&snapshot, 2),
                Some(&Path::new("Docs").join("a.txt"))
            ),
            Decision::Allow
        );
    }

    #[test]
    fn a_program_saving_through_a_temporary_copy_changes_nothing() {
        let snapshot = tree();
        let parked = Path::new("Docs").join("~WRL0005.tmp");
        assert_eq!(
            decide(&snapshot, id(2), &source(&snapshot, 2), Some(&parked)),
            Decision::Allow
        );
        assert_eq!(decide(&snapshot, id(2), &parked, None), Decision::Allow);
    }

    #[test]
    fn a_burst_waits_to_settle_then_becomes_few_commands() {
        let start = Instant::now();
        let mut queue = EditQueue::default();
        let trash = |n: u128, path: &str| LocalEdit::Trash {
            node: id(n),
            path: PathBuf::from(path),
        };
        // A folder deleted file by file, then itself.
        queue.push(vault(), trash(2, "Docs/a.txt"), start);
        queue.push(vault(), trash(1, "Docs"), start);
        queue.push(vault(), trash(4, "b.txt"), start);
        queue.push(
            vault(),
            LocalEdit::Move {
                node: id(5),
                parent: id(3),
            },
            start,
        );
        queue.push(
            vault(),
            LocalEdit::Move {
                node: id(6),
                parent: id(3),
            },
            start,
        );
        queue.push(
            vault(),
            LocalEdit::Rename {
                node: id(7),
                name: "x".into(),
            },
            start + Duration::from_millis(500),
        );
        assert!(
            queue.due(start + Duration::from_millis(900)).is_empty(),
            "the last change is still recent"
        );
        let commands = queue.due(start + Duration::from_millis(1400));
        assert_eq!(commands.len(), 3);
        assert!(commands.iter().all(|(known, _)| *known == vault()));
        assert!(
            matches!(&commands[0].1, Command::Trash { node: None, nodes } if nodes == &[id(1), id(4)]),
            "the folder's file goes with the folder"
        );
        assert!(matches!(
            &commands[1].1,
            Command::Move { node: None, nodes, parent } if nodes == &[id(5), id(6)] && *parent == id(3)
        ));
        assert!(matches!(
            &commands[2].1,
            Command::Rename { node, name } if *node == id(7) && name == "x"
        ));
        assert!(queue.due(start + Duration::from_secs(5)).is_empty());
    }
}
