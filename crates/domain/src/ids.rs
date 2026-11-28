//! UUID roles cannot be interchanged accidentally.
//! ```compile_fail
//! use gramvault_domain::{NodeId, VaultId};
//! let node: NodeId = VaultId::new_random();
//! ```
use crate::DomainError;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::{fmt, str::FromStr};
use uuid::Uuid;

macro_rules! identity {
    ($name:ident) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Uuid);
        impl $name {
            pub fn new_random() -> Self {
                Self(Uuid::new_v4())
            }
            pub fn from_uuid(value: Uuid) -> Result<Self, DomainError> {
                if value.is_nil() || value.is_max() {
                    return Err(DomainError::InvalidId {
                        kind: stringify!($name),
                    });
                }
                Ok(Self(value))
            }
            pub fn from_bytes(bytes: [u8; 16]) -> Result<Self, DomainError> {
                Self::from_uuid(Uuid::from_bytes(bytes))
            }
            pub const fn as_bytes(&self) -> &[u8; 16] {
                self.0.as_bytes()
            }
            pub const fn into_bytes(self) -> [u8; 16] {
                self.0.into_bytes()
            }
            pub const fn as_uuid(self) -> Uuid {
                self.0
            }
        }
        impl FromStr for $name {
            type Err = DomainError;
            fn from_str(text: &str) -> Result<Self, Self::Err> {
                let uuid = Uuid::try_parse(text).map_err(|_| DomainError::InvalidId {
                    kind: stringify!($name),
                })?;
                if uuid.hyphenated().to_string() != text {
                    return Err(DomainError::InvalidId {
                        kind: stringify!($name),
                    });
                }
                Self::from_uuid(uuid)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0.hyphenated(), f)
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({self})", stringify!($name))
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer)?
                    .parse()
                    .map_err(de::Error::custom)
            }
        }
    };
}
identity!(VaultId);
identity!(NodeId);
identity!(BlobId);
identity!(VersionId);
identity!(OperationId);
identity!(EventId);
identity!(WriterId);
identity!(JobId);
identity!(CheckpointId);

/// Digest bytes; computing the digest belongs to the streaming/protocol layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash256([u8; 32]);
impl Hash256 {
    pub const fn from_bytes(value: [u8; 32]) -> Self {
        Self(value)
    }
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
    pub const fn into_bytes(self) -> [u8; 32] {
        self.0
    }
}
impl FromStr for Hash256 {
    type Err = DomainError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() != 64 {
            return Err(DomainError::InvalidHash);
        }
        fn hex(byte: u8) -> Result<u8, DomainError> {
            match byte {
                b'0'..=b'9' => Ok(byte - b'0'),
                b'a'..=b'f' => Ok(byte - b'a' + 10),
                _ => Err(DomainError::InvalidHash),
            }
        }
        let mut bytes = [0; 32];
        for (out, pair) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
            *out = (hex(pair[0])? << 4) | hex(pair[1])?;
        }
        Ok(Self(bytes))
    }
}
impl fmt::Display for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}
impl Serialize for Hash256 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}
impl<'de> Deserialize<'de> for Hash256 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(de::Error::custom)
    }
}
