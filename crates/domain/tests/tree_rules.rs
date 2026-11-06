use gramvault_domain::{
    commands::{Action, Command, ValidationContext, validate},
    errors::{ConflictReason, ReadOnlyReason},
    nodes::Children,
    *,
};
use std::collections::BTreeMap;

#[derive(Clone)]
struct Catalog {
    nodes: BTreeMap<NodeId, Node>,
    ctx: ValidationContext,
}
impl Catalog {
    fn new() -> Self {
        let vault_id = VaultId::new_random();
        let root_id = NodeId::new_random();
        let ctx = ValidationContext {
            vault_id,
            root_id,
            policy: VaultPolicy::default(),
            read_only: None,
        };
        Self {
            nodes: BTreeMap::from([(root_id, Node::root(vault_id, root_id))]),
            ctx,
        }
    }
    fn add(&mut self, parent: NodeId, name: &str, kind: NodeKind) -> NodeId {
        let id = NodeId::new_random();
        self.nodes.insert(
            id,
            Node::child(
                self.ctx.vault_id,
                id,
                parent,
                LogicalName::new(name).unwrap(),
                kind,
            )
            .unwrap(),
        );
        id
    }
    fn command(&self, action: Action) -> Command {
        Command {
            operation_id: OperationId::new_random(),
            vault_id: self.ctx.vault_id,
            action,
        }
    }
    fn run(
        &self,
        action: Action,
    ) -> Result<gramvault_domain::commands::ValidatedCommand, DomainError> {
        validate(&self.command(action), self, &self.ctx)
    }
    fn chain(&mut self, count: u16) -> NodeId {
        let mut parent = self.ctx.root_id;
        for _ in 0..count {
            parent = self.add(parent, "chain", NodeKind::Directory);
        }
        parent
    }
}
impl TreeView for Catalog {
    fn node(&self, id: NodeId) -> Result<Option<Node>, DomainError> {
        Ok(self.nodes.get(&id).cloned())
    }
    fn children(&self, parent: NodeId) -> Result<Children<'_>, DomainError> {
        Ok(Box::new(
            self.nodes
                .values()
                .filter(move |n| n.parent_id == Some(parent))
                .cloned()
                .map(Ok),
        ))
    }
}
fn name(text: &str) -> LogicalName {
    LogicalName::new(text).unwrap()
}
fn rename(node_id: NodeId, text: &str) -> Action {
    Action::Rename {
        node_id,
        expected_revision: Revision::ONE,
        name: name(text),
    }
}
fn mov(node_id: NodeId, parent_id: NodeId) -> Action {
    Action::Move {
        node_id,
        expected_revision: Revision::ONE,
        parent_id,
    }
}

#[test]
fn insertion_starts_at_one_and_does_not_modify_parent_or_snapshot() {
    let mut c = Catalog::new();
    let parent = c.add(c.ctx.root_id, "folder", NodeKind::Directory);
    c.nodes.get_mut(&parent).unwrap().revision = Revision::new(7).unwrap();
    let before = c.nodes.clone();
    for action in [
        Action::CreateDirectory {
            node_id: NodeId::new_random(),
            parent_id: parent,
            name: name("new"),
        },
        Action::CreateFile {
            node_id: NodeId::new_random(),
            parent_id: parent,
            name: name("new-file"),
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
        },
    ] {
        assert_eq!(c.run(action).unwrap().resulting_revision(), Revision::ONE);
    }
    assert_eq!(c.nodes, before);
    assert_eq!(c.nodes[&parent].revision.get(), 7);
}

#[test]
fn nfc_and_unicode_lowercase_collide_in_the_same_active_namespace() {
    let mut c = Catalog::new();
    let existing = c.add(c.ctx.root_id, "CAFÉ", NodeKind::File);
    let action = Action::CreateDirectory {
        node_id: NodeId::new_random(),
        parent_id: c.ctx.root_id,
        name: name("cafe\u{301}"),
    };
    assert!(
        matches!(c.run(action.clone()),Err(DomainError::NameConflict {existing:id,..}) if id==existing)
    );
    assert!(c.run(rename(existing, "cafe\u{301}")).is_ok()); // same node, spelling-only change
    c.nodes.get_mut(&existing).unwrap().trashed = true;
    assert!(c.run(action).is_ok()); // tombstone does not reserve the active name
}

#[test]
fn every_existing_node_command_requires_current_revision() {
    let mut c = Catalog::new();
    let file = c.add(c.ctx.root_id, "file", NodeKind::File);
    c.nodes.get_mut(&file).unwrap().revision = Revision::new(2).unwrap();
    let actions = [
        rename(file, "other"),
        mov(file, c.ctx.root_id),
        Action::Trash {
            node_id: file,
            expected_revision: Revision::ONE,
        },
        Action::Restore {
            node_id: file,
            expected_revision: Revision::ONE,
            parent_id: c.ctx.root_id,
            name: name("restored"),
        },
        Action::AddFileVersion {
            node_id: file,
            expected_revision: Revision::ONE,
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
        },
    ];
    let before = c.nodes.clone();
    for action in actions {
        assert!(
            matches!(c.run(action),Err(DomainError::RevisionMismatch {node,expected,actual}) if node==file && expected.get()==1 && actual.get()==2)
        );
    }
    assert_eq!(c.nodes, before);
}

#[test]
fn root_is_immutable_for_all_existing_node_commands() {
    let c = Catalog::new();
    let root = c.ctx.root_id;
    let actions = [
        rename(root, "renamed"),
        mov(root, root),
        Action::Trash {
            node_id: root,
            expected_revision: Revision::ONE,
        },
        Action::Restore {
            node_id: root,
            expected_revision: Revision::ONE,
            parent_id: root,
            name: name("restored"),
        },
        Action::AddFileVersion {
            node_id: root,
            expected_revision: Revision::ONE,
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
        },
    ];
    for action in actions {
        assert!(matches!(c.run(action),Err(DomainError::RootModification {root:id}) if id==root));
    }
}

#[test]
fn wrong_parent_missing_parent_and_cross_vault_are_rejected() {
    let mut c = Catalog::new();
    let file = c.add(c.ctx.root_id, "file", NodeKind::File);
    let folder = c.add(c.ctx.root_id, "folder", NodeKind::Directory);
    assert!(matches!(
        c.run(mov(folder, file)),
        Err(DomainError::ParentNotDirectory { .. })
    ));
    assert!(matches!(
        c.run(mov(folder, NodeId::new_random())),
        Err(DomainError::MissingParent { .. })
    ));
    c.nodes.get_mut(&file).unwrap().kind = NodeKind::Directory;
    c.nodes.get_mut(&file).unwrap().vault_id = VaultId::new_random();
    assert!(matches!(
        c.run(mov(folder, file)),
        Err(DomainError::ForeignVault { .. })
    ));
    let mut cmd = c.command(rename(folder, "ok"));
    cmd.vault_id = VaultId::new_random();
    assert!(matches!(
        validate(&cmd, &c, &c.ctx),
        Err(DomainError::ForeignVault { .. })
    ));
}

#[test]
fn a_move_checks_ancestors_and_rejects_self_and_descendant_cycles() {
    let mut c = Catalog::new();
    let folder = c.add(c.ctx.root_id, "a", NodeKind::Directory);
    let child = c.add(folder, "b", NodeKind::Directory);
    let before = c.nodes.clone();
    assert!(matches!(
        c.run(mov(folder, folder)),
        Err(DomainError::Cycle { .. })
    ));
    assert!(matches!(
        c.run(mov(folder, child)),
        Err(DomainError::Cycle { .. })
    ));
    assert_eq!(c.nodes, before);
}

#[test]
fn corrupt_ancestor_cycle_or_detached_root_is_not_accepted() {
    let mut c = Catalog::new();
    let a = c.add(c.ctx.root_id, "a", NodeKind::Directory);
    let b = c.add(a, "b", NodeKind::Directory);
    c.nodes.get_mut(&a).unwrap().parent_id = Some(b);
    assert!(matches!(
        c.run(rename(a, "x")),
        Err(DomainError::Cycle { .. })
    ));
    c.nodes.get_mut(&a).unwrap().parent_id = None;
    assert!(matches!(
        c.run(rename(a, "x")),
        Err(DomainError::Conflict {
            reason: ConflictReason::InvalidSnapshot,
            ..
        })
    ));
}

#[test]
fn creation_accepts_depth_256_but_not_257() {
    let mut c = Catalog::new();
    let at255 = c.chain(255);
    let action = |parent| Action::CreateDirectory {
        node_id: NodeId::new_random(),
        parent_id: parent,
        name: name("new"),
    };
    assert!(c.run(action(at255)).is_ok());
    let at256 = c.add(at255, "last", NodeKind::Directory);
    assert!(matches!(
        c.run(action(at256)),
        Err(DomainError::TooDeep { limit: 256 })
    ));
}

#[test]
fn move_checks_deepest_descendant_including_trashed_nodes() {
    let mut c = Catalog::new();
    let source = c.add(c.ctx.root_id, "source", NodeKind::Directory);
    let child = c.add(source, "child", NodeKind::Directory);
    let leaf = c.add(child, "leaf", NodeKind::File);
    c.nodes.get_mut(&leaf).unwrap().trashed = true;
    let at253 = c.chain(253);
    assert!(c.run(mov(source, at253)).is_ok()); // moved depth 254 + height 2 = 256
    let at254 = c.add(at253, "one-more", NodeKind::Directory);
    let before = c.nodes.clone();
    assert!(matches!(
        c.run(mov(source, at254)),
        Err(DomainError::TooDeep { limit: 256 })
    ));
    assert_eq!(c.nodes, before);
}

#[test]
fn stricter_vault_limits_apply_to_names_and_subtree_moves() {
    let mut c = Catalog::new();
    c.ctx.policy = VaultPolicy::new(2, 8).unwrap();
    let source = c.add(c.ctx.root_id, "source", NodeKind::Directory);
    c.add(source, "child", NodeKind::File);
    let dest = c.add(c.ctx.root_id, "dest", NodeKind::Directory);
    assert!(matches!(
        c.run(mov(source, dest)),
        Err(DomainError::TooDeep { limit: 2 })
    ));
    assert!(matches!(
        c.run(rename(source, "ninechars")),
        Err(DomainError::InvalidName { .. })
    ));
    assert!(VaultPolicy::new(0, 255).is_err());
    assert!(VaultPolicy::new(257, 255).is_err());
    assert!(VaultPolicy::new(256, 256).is_err());
}

#[test]
fn trash_requires_bottom_up_order_and_restore_requires_active_parent_and_free_name() {
    let mut c = Catalog::new();
    let parent = c.add(c.ctx.root_id, "folder", NodeKind::Directory);
    let file = c.add(parent, "file", NodeKind::File);
    let trash = Action::Trash {
        node_id: parent,
        expected_revision: Revision::ONE,
    };
    assert!(matches!(
        c.run(trash.clone()),
        Err(DomainError::Conflict {
            reason: ConflictReason::ActiveChildren,
            ..
        })
    ));
    c.nodes.get_mut(&file).unwrap().trashed = true;
    assert_eq!(c.run(trash).unwrap().resulting_revision().get(), 2);
    c.nodes.get_mut(&parent).unwrap().trashed = true;
    let restore_file = Action::Restore {
        node_id: file,
        expected_revision: Revision::ONE,
        parent_id: parent,
        name: name("file"),
    };
    assert!(matches!(
        c.run(restore_file.clone()),
        Err(DomainError::Conflict {
            reason: ConflictReason::TrashedNode,
            ..
        })
    ));
    let restore_parent = Action::Restore {
        node_id: parent,
        expected_revision: Revision::ONE,
        parent_id: c.ctx.root_id,
        name: name("folder"),
    };
    assert!(c.run(restore_parent.clone()).is_ok());
    c.add(c.ctx.root_id, "FOLDER", NodeKind::File);
    assert!(matches!(
        c.run(restore_parent),
        Err(DomainError::NameConflict { .. })
    ));
    c.nodes.get_mut(&parent).unwrap().trashed = false;
    assert!(c.run(restore_file).is_ok());
}

#[test]
fn read_only_rejects_intents_before_querying_catalog_and_errors_propagate() {
    struct Unavailable;
    impl TreeView for Unavailable {
        fn node(&self, _: NodeId) -> Result<Option<Node>, DomainError> {
            Err(DomainError::RemoteUnavailable)
        }
        fn children(&self, _: NodeId) -> Result<Children<'_>, DomainError> {
            Err(DomainError::RemoteUnavailable)
        }
    }
    let mut c = Catalog::new();
    let command = c.command(rename(NodeId::new_random(), "new"));
    c.ctx.read_only = Some(ReadOnlyReason::EventGap);
    assert_eq!(
        validate(&command, &Unavailable, &c.ctx),
        Err(DomainError::ReadOnly {
            reason: ReadOnlyReason::EventGap
        })
    );
    c.ctx.read_only = None;
    assert_eq!(
        validate(&command, &Unavailable, &c.ctx),
        Err(DomainError::RemoteUnavailable)
    );
}

#[test]
fn file_version_checks_kind_and_revision_overflow_without_mutation() {
    let mut c = Catalog::new();
    let folder = c.add(c.ctx.root_id, "folder", NodeKind::Directory);
    let action = |expected_revision| Action::AddFileVersion {
        node_id: folder,
        expected_revision,
        version_id: VersionId::new_random(),
        blob_id: BlobId::new_random(),
    };
    assert!(matches!(
        c.run(action(Revision::ONE)),
        Err(DomainError::NotFile { .. })
    ));
    c.nodes.get_mut(&folder).unwrap().kind = NodeKind::File;
    assert_eq!(
        c.run(action(Revision::ONE))
            .unwrap()
            .resulting_revision()
            .get(),
        2
    );
    c.nodes.get_mut(&folder).unwrap().revision = Revision::new(i64::MAX as u64).unwrap();
    assert!(matches!(
        c.run(action(c.nodes[&folder].revision)),
        Err(DomainError::Conflict {
            reason: ConflictReason::RevisionOverflow,
            ..
        })
    ));
}

#[test]
fn malformed_or_failed_descendant_stream_does_not_approve_a_move() {
    struct Broken {
        catalog: Catalog,
        source: NodeId,
        mode: u8,
    }
    impl TreeView for Broken {
        fn node(&self, id: NodeId) -> Result<Option<Node>, DomainError> {
            self.catalog.node(id)
        }
        fn children(&self, parent: NodeId) -> Result<Children<'_>, DomainError> {
            if parent != self.source {
                return self.catalog.children(parent);
            }
            let entry = match self.mode {
                0 => Ok(self.catalog.nodes[&self.source].clone()),
                1 => Ok(self.catalog.nodes[&self.catalog.ctx.root_id].clone()),
                _ => Err(DomainError::RemoteUnavailable),
            };
            Ok(Box::new(std::iter::once(entry)))
        }
    }
    let mut c = Catalog::new();
    let source = c.add(c.ctx.root_id, "source", NodeKind::Directory);
    let dest = c.add(c.ctx.root_id, "destination", NodeKind::Directory);
    for mode in 0..3 {
        let broken = Broken {
            catalog: c.clone(),
            source,
            mode,
        };
        let result = validate(&c.command(mov(source, dest)), &broken, &c.ctx);
        match mode {
            0 => assert!(matches!(result, Err(DomainError::Cycle { .. }))),
            1 => assert!(matches!(
                result,
                Err(DomainError::Conflict {
                    reason: ConflictReason::InvalidSnapshot,
                    ..
                })
            )),
            _ => assert_eq!(result, Err(DomainError::RemoteUnavailable)),
        }
    }
}
