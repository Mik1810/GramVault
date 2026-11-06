use crate::{DomainError, LogicalName, NameKey, NodeId, VaultId, errors::ConflictReason};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

pub const MAX_DEPTH: u16 = 256;
pub const MAX_REVISION: u64 = i64::MAX as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(u64);
impl Revision {
    pub const ONE: Self = Self(1);
    pub const fn new(value: u64) -> Result<Self, DomainError> {
        if value == 0 || value > MAX_REVISION {
            Err(DomainError::InvalidRevision)
        } else {
            Ok(Self(value))
        }
    }
    pub const fn get(self) -> u64 {
        self.0
    }
    pub fn next(self, node: NodeId) -> Result<Self, DomainError> {
        self.0
            .checked_add(1)
            .and_then(|v| Self::new(v).ok())
            .ok_or(DomainError::Conflict {
                node: Some(node),
                reason: ConflictReason::RevisionOverflow,
            })
    }
}
impl Serialize for Revision {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(self.0)
    }
}
impl<'de> Deserialize<'de> for Revision {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(u64::deserialize(d)?).map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultPolicy {
    max_depth: u16,
    max_name_utf8_bytes: u16,
}
impl Default for VaultPolicy {
    fn default() -> Self {
        Self {
            max_depth: MAX_DEPTH,
            max_name_utf8_bytes: 255,
        }
    }
}
impl VaultPolicy {
    pub fn new(max_depth: u16, max_name_utf8_bytes: u16) -> Result<Self, DomainError> {
        if !(1..=MAX_DEPTH).contains(&max_depth) || !(1..=255).contains(&max_name_utf8_bytes) {
            return Err(DomainError::InvalidPolicy);
        }
        Ok(Self {
            max_depth,
            max_name_utf8_bytes,
        })
    }
    pub const fn max_depth(self) -> u16 {
        self.max_depth
    }
    pub const fn max_name_utf8_bytes(self) -> usize {
        self.max_name_utf8_bytes as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Directory,
    File,
}

/// Owned catalog projection. A TreeView must read one consistent snapshot.
/// These fields are data, not authority: command validation checks shape/ancestry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub vault_id: VaultId,
    pub parent_id: Option<NodeId>,
    pub name: Option<LogicalName>,
    pub kind: NodeKind,
    pub revision: Revision,
    pub trashed: bool,
}
impl Node {
    pub fn root(vault_id: VaultId, id: NodeId) -> Self {
        Self {
            id,
            vault_id,
            parent_id: None,
            name: None,
            kind: NodeKind::Directory,
            revision: Revision::ONE,
            trashed: false,
        }
    }
    pub fn child(
        vault_id: VaultId,
        id: NodeId,
        parent_id: NodeId,
        name: LogicalName,
        kind: NodeKind,
    ) -> Result<Self, DomainError> {
        if id == parent_id {
            return Err(DomainError::Cycle { node: id });
        }
        Ok(Self {
            id,
            vault_id,
            parent_id: Some(parent_id),
            name: Some(name),
            kind,
            revision: Revision::ONE,
            trashed: false,
        })
    }
}

pub type Children<'a> = Box<dyn Iterator<Item = Result<Node, DomainError>> + 'a>;

/// Catalog port: children include active AND trashed rows and are streamed.
/// No SQL, TDLib types, I/O paths, or whole-catalog cache is required here.
pub trait TreeView {
    fn node(&self, id: NodeId) -> Result<Option<Node>, DomainError>;
    fn children(&self, parent: NodeId) -> Result<Children<'_>, DomainError>;

    /// A SQLite adapter should override this with the active-name unique index.
    /// Default implementation is useful for small adapters and tests.
    fn active_name_owner(
        &self,
        vault: VaultId,
        parent: NodeId,
        key: &NameKey,
        exclude: Option<NodeId>,
    ) -> Result<Option<NodeId>, DomainError> {
        for child in self.children(parent)? {
            let child = child?;
            if child.parent_id != Some(parent) {
                return Err(DomainError::Conflict {
                    node: Some(child.id),
                    reason: ConflictReason::InvalidSnapshot,
                });
            }
            if child.vault_id != vault {
                return Err(DomainError::ForeignVault {
                    node: child.id,
                    expected: vault,
                    actual: child.vault_id,
                });
            }
            if !child.trashed && Some(child.id) != exclude {
                let name = child.name.as_ref().ok_or(DomainError::Conflict {
                    node: Some(child.id),
                    reason: ConflictReason::InvalidSnapshot,
                })?;
                if name.key() == key {
                    return Ok(Some(child.id));
                }
            }
        }
        Ok(None)
    }
}
