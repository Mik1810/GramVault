use super::{usecases_flow, *};
use gramvault_app::{operations::OperationService, usecases::OpsError};
use gramvault_catalog::CatalogError;
use gramvault_domain::{DomainError, NodeKind};
use std::collections::BTreeMap;

const ROOT: usize = 0;
const NAMES: &[&str] = &["A", "B", "Foto", "FOTO", "Archivio", "Lavoro", "Note"];

#[derive(Debug, Clone, Copy)]
enum Edit {
    Create { parent: usize, name: &'static str },
    Rename { node: usize, name: &'static str },
    Move { node: usize, parent: usize },
}

#[derive(Debug, PartialEq, Eq)]
enum Rejection {
    NameTaken,
    Cycle,
}

struct Folder {
    parent: usize,
    name: &'static str,
    revision: u64,
}

#[derive(Default)]
struct Tree {
    // Folder indices start at one. The root has neither a name nor a parent.
    folders: Vec<Folder>,
}

impl Tree {
    fn next_id(&self) -> usize {
        self.folders.len() + 1
    }

    fn apply(&mut self, edit: Edit) -> Result<(), Rejection> {
        let (node, parent, name) = match edit {
            Edit::Create { parent, name } => (self.next_id(), parent, name),
            Edit::Rename { node, name } => (node, self.folders[node - 1].parent, name),
            Edit::Move { node, parent } => {
                let mut ancestor = parent;
                while ancestor != ROOT {
                    if ancestor == node {
                        return Err(Rejection::Cycle);
                    }
                    ancestor = self.folders[ancestor - 1].parent;
                }
                (node, parent, self.folders[node - 1].name)
            }
        };
        // Generated names are ASCII. Check sibling equivalence independently
        // of the production name normalization and catalog validator.
        if self.folders.iter().enumerate().any(|(index, folder)| {
            index + 1 != node && folder.parent == parent && folder.name.eq_ignore_ascii_case(name)
        }) {
            return Err(Rejection::NameTaken);
        }
        match edit {
            Edit::Create { .. } => self.folders.push(Folder {
                parent,
                name,
                revision: 1,
            }),
            _ => {
                let folder = &mut self.folders[node - 1];
                folder.parent = parent;
                folder.name = name;
                folder.revision += 1;
            }
        }
        Ok(())
    }
}

struct Generator(u64);

impl Generator {
    fn choice(&mut self, count: usize) -> usize {
        // A fixed LCG keeps the sequence identical across platforms and runs.
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 32) as usize) % count
    }

    fn edit(&mut self, tree: &Tree) -> Edit {
        match self.choice(3) {
            0 => Edit::Create {
                parent: self.choice(tree.next_id()),
                name: NAMES[self.choice(NAMES.len())],
            },
            1 => Edit::Rename {
                node: 1 + self.choice(tree.folders.len()),
                name: NAMES[self.choice(NAMES.len())],
            },
            _ => Edit::Move {
                node: 1 + self.choice(tree.folders.len()),
                parent: self.choice(tree.next_id()),
            },
        }
    }
}

fn node_id(rig: &Rig, index: usize) -> NodeId {
    if index == ROOT {
        rig.seed.root_id
    } else {
        NodeId::from_uuid(uuid(100 + index as u128)).unwrap()
    }
}

async fn submit(rig: &Rig, edit: Edit, next_id: usize) -> Result<OperationSnapshot, OpsError> {
    let ops = usecases_flow::ops(rig);
    match edit {
        Edit::Create { parent, name } => {
            let catalog = rig.catalog.handle();
            let service = OperationService::new(catalog.clone());
            let draft = service.draft(
                rig.seed.vault_id,
                Action::CreateDirectory {
                    node_id: node_id(rig, next_id),
                    parent_id: node_id(rig, parent),
                    name: LogicalName::new(name).unwrap(),
                },
                DataPlan::None,
            );
            catalog.validate(draft.command.clone()).await?;
            Ok(service.submit(draft).await?)
        }
        Edit::Rename { node, name } => {
            ops.rename(node_id(rig, node), LogicalName::new(name).unwrap())
                .await
        }
        Edit::Move { node, parent } => ops.move_to(node_id(rig, node), node_id(rig, parent)).await,
    }
}

async fn compare_catalog(rig: &Rig, tree: &Tree, confirmed: u64, context: &str) {
    let vault = rig.seed.vault_id;
    let catalog = rig.catalog.handle();
    let ids = catalog
        .active_subtree(vault, rig.seed.root_id)
        .await
        .unwrap();
    assert_eq!(ids.len(), tree.next_id(), "{context}");
    let mut actual = BTreeMap::new();
    for id in ids {
        let entry = catalog.node(vault, id).await.unwrap().unwrap();
        assert_eq!(entry.kind, NodeKind::Directory, "{context}");
        assert!(!entry.trashed, "{context}");
        actual.insert(
            id,
            (
                entry.parent_id,
                entry.name.map(|name| name.as_str().to_owned()),
                entry.revision.get(),
            ),
        );
    }
    let mut expected = BTreeMap::from([(rig.seed.root_id, (None, None, 1))]);
    expected.extend(tree.folders.iter().enumerate().map(|(index, folder)| {
        (
            node_id(rig, index + 1),
            (
                Some(node_id(rig, folder.parent)),
                Some(folder.name.to_owned()),
                folder.revision,
            ),
        )
    }));
    assert_eq!(actual, expected, "{context}");
    assert_eq!(
        catalog.vault(vault).await.unwrap().head_seq,
        confirmed,
        "{context}"
    );
}

#[tokio::test]
async fn generated_folder_edits_match_the_tree_model_after_each_operation() {
    // Force a move collision, a successful retry, a cycle, and
    // case-insensitive collisions on both creation and rename.
    use Edit::*;
    const PREFIX: [Edit; 10] = [
        Create {
            parent: ROOT,
            name: "A",
        },
        Create {
            parent: ROOT,
            name: "B",
        },
        Create {
            parent: 1,
            name: "Foto",
        },
        Create {
            parent: 2,
            name: "Foto",
        },
        Move { node: 3, parent: 2 },
        Rename {
            node: 4,
            name: "Archivio",
        },
        Move { node: 3, parent: 2 },
        Move { node: 2, parent: 3 },
        Create {
            parent: 2,
            name: "FOTO",
        },
        Rename {
            node: 4,
            name: "FOTO",
        },
    ];
    for seed in [42, 0x1234, 0x87fa, 0xdead_beef] {
        let rig = Rig::new().await;
        let mut tree = Tree::default();
        let mut generator = Generator(seed);
        let mut trace = Vec::new();
        let mut confirmed = 0;
        for step in 0..48 {
            let edit = PREFIX
                .get(step)
                .copied()
                .unwrap_or_else(|| generator.edit(&tree));
            let next_id = tree.next_id();
            trace.push(edit);
            let context = format!("seed={seed:#x}, step={step}, trace={trace:?}");
            let expected = tree.apply(edit);
            let actual = match submit(&rig, edit, next_id).await {
                Ok(operation) => {
                    usecases_flow::settle(&rig).await;
                    let result = rig
                        .catalog
                        .handle()
                        .operation(rig.seed.vault_id, operation.intention.command.operation_id)
                        .await
                        .unwrap();
                    assert_eq!(
                        result.state,
                        OperationState::Complete,
                        "{context}, result={result:?}"
                    );
                    confirmed += 1;
                    Ok(())
                }
                Err(OpsError::Catalog(CatalogError::Domain(DomainError::NameConflict {
                    ..
                }))) => Err(Rejection::NameTaken),
                Err(OpsError::Catalog(CatalogError::Domain(DomainError::Cycle { .. }))) => {
                    Err(Rejection::Cycle)
                }
                Err(error) => panic!("{context}, unexpected catalog error: {error:?}"),
            };
            assert_eq!(actual, expected, "{context}");
            compare_catalog(&rig, &tree, confirmed, &context).await;
        }
    }
}
