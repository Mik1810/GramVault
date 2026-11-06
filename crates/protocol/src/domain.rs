//! Explicit conversions at the domain/wire boundary. Encoding and fixture bytes
//! remain unchanged; wire IDs gain their semantic role from the destination field.
use crate::{
    Hash256,
    scalars::{WireId, WireInt, WireName},
};
use gramvault_domain::{self as domain, DomainError, LogicalName, Revision};

macro_rules! id_conversion {
    ($($name:ident),+)=>{$(
        impl From<domain::$name> for WireId {
            fn from(id:domain::$name)->Self { Self::from_uuid(id.as_uuid()).expect("domain UUID excludes nil/max") }
        }
        impl From<WireId> for domain::$name {
            fn from(id:WireId)->Self { Self::from_uuid(*id.as_uuid()).expect("wire UUID excludes nil/max") }
        }
    )+};
}
id_conversion!(
    VaultId,
    NodeId,
    BlobId,
    VersionId,
    OperationId,
    EventId,
    WriterId
);

impl From<domain::Hash256> for Hash256 {
    fn from(hash: domain::Hash256) -> Self {
        Self::from_bytes(hash.into_bytes())
    }
}
impl From<Hash256> for domain::Hash256 {
    fn from(hash: Hash256) -> Self {
        Self::from_bytes(*hash.as_bytes())
    }
}
impl From<Revision> for WireInt {
    fn from(revision: Revision) -> Self {
        Self::new(revision.get()).expect("domain revision fits SQLite INTEGER")
    }
}
impl TryFrom<WireInt> for Revision {
    type Error = DomainError;
    fn try_from(value: WireInt) -> Result<Self, Self::Error> {
        Self::new(value.get())
    }
}
impl From<LogicalName> for WireName {
    fn from(name: LogicalName) -> Self {
        Self::parse(name.as_str()).expect("domain name satisfies wire syntax")
    }
}
impl TryFrom<WireName> for LogicalName {
    type Error = DomainError;
    fn try_from(name: WireName) -> Result<Self, Self::Error> {
        Self::new(name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_id_roles_and_hash_bytes_roundtrip_without_changing_wire_forms() {
        macro_rules! check {($($name:ident),+)=>{$({let id=domain::$name::new_random();let wire=WireId::from(id);assert_eq!(wire.to_string(),id.to_string());assert_eq!(domain::$name::from(wire),id);})+};}
        check!(
            VaultId,
            NodeId,
            BlobId,
            VersionId,
            OperationId,
            EventId,
            WriterId
        );
        let hash = crate::hashing::sha256(b"abc");
        let domain = domain::Hash256::from(hash);
        assert_eq!(domain.to_string(), hash.to_string());
        assert_eq!(Hash256::from(domain), hash);
    }
    #[test]
    fn wire_names_keep_original_bytes_and_domain_adds_the_frozen_key() {
        let wire = WireName::parse("CAFE\u{301}").unwrap();
        let original = serde_json::to_vec(&wire).unwrap();
        let name = LogicalName::try_from(wire).unwrap();
        assert_eq!(name.key().as_str(), "café");
        assert_eq!(serde_json::to_vec(&WireName::from(name)).unwrap(), original);
    }
    #[test]
    fn zero_wire_integer_is_not_a_domain_revision() {
        assert!(Revision::try_from(WireInt::ZERO).is_err());
        let max = Revision::new(i64::MAX as u64).unwrap();
        assert_eq!(Revision::try_from(WireInt::from(max)).unwrap(), max);
    }
}
