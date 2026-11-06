use crate::{
    DomainError,
    errors::{ExportReason, NameReason},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use unicode_normalization::UnicodeNormalization;

pub const NORMALIZATION_VERSION: u64 = 1;
pub const MAX_NAME_UTF8_BYTES: usize = 255;
pub const NORMALIZATION_UNICODE_VERSION: (u8, u8, u8) = (17, 0, 0);
pub const LOWERCASE_UNICODE_VERSION: (u8, u8, u8) = (17, 0, 0);
// Rust/normalization upgrades must not silently reinterpret persisted v1 keys.
const _: () = {
    let n = unicode_normalization::UNICODE_VERSION;
    let l = char::UNICODE_VERSION;
    assert!(
        n.0 == 17 && n.1 == 0 && n.2 == 0,
        "normalization v1 Unicode tables changed"
    );
    assert!(
        l.0 == 17 && l.1 == 0 && l.2 == 0,
        "lowercase v1 Unicode tables changed"
    );
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NameKey(String);
impl NameKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Frozen v1 normalization for search input, including empty/partial names.
    /// This constructs an equivalence key, not a valid file name.
    pub fn for_prefix(text: &str) -> Self {
        let normalized: String = text.nfc().collect();
        Self(normalized.to_lowercase().nfc().collect())
    }
}

/// Original spelling plus its frozen Unicode equivalence key; never a host path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LogicalName {
    original: String,
    key: NameKey,
}
impl LogicalName {
    pub fn new(text: impl Into<String>) -> Result<Self, DomainError> {
        Self::with_limit(text, MAX_NAME_UTF8_BYTES)
    }
    pub fn with_limit(text: impl Into<String>, max_utf8_bytes: usize) -> Result<Self, DomainError> {
        if !(1..=MAX_NAME_UTF8_BYTES).contains(&max_utf8_bytes) {
            return Err(DomainError::InvalidPolicy);
        }
        let original = text.into();
        let reason = if original.is_empty() {
            Some(NameReason::Empty)
        } else if original == "." || original == ".." {
            Some(NameReason::Dot)
        } else if original.contains(['/', '\\']) {
            Some(NameReason::Separator)
        } else if original.chars().any(char::is_control) {
            Some(NameReason::Control)
        } else if original.len() > max_utf8_bytes {
            Some(NameReason::TooLong)
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(DomainError::InvalidName {
                reason,
                max_utf8_bytes,
            });
        }
        // str lowercase includes contextual Greek final sigma. This is NOT case folding.
        let key = NameKey::for_prefix(&original);
        Ok(Self { original, key })
    }
    pub fn as_str(&self) -> &str {
        &self.original
    }
    pub fn key(&self) -> &NameKey {
        &self.key
    }
}
impl Serialize for LogicalName {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for LogicalName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(d)?).map_err(de::Error::custom)
    }
}

/// A checked relative export intent. Platform code adds the chosen absolute root,
/// checks containment/reparse points/collisions and performs I/O; this type does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportPath {
    components: Vec<LogicalName>,
}
impl ExportPath {
    pub fn new(components: Vec<LogicalName>) -> Result<Self, DomainError> {
        if components.is_empty() {
            return Err(DomainError::InvalidExportPath {
                component: 0,
                reason: ExportReason::EmptyPath,
            });
        }
        if components.len() > 256 {
            return Err(DomainError::InvalidExportPath {
                component: 256,
                reason: ExportReason::TooManyComponents,
            });
        }
        for (component, name) in components.iter().enumerate() {
            let text = name.as_str();
            let stem = text
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end_matches(' ')
                .to_ascii_uppercase();
            let device = matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|n| {
                    matches!(
                        n,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            });
            let reason = if text.contains(['<', '>', ':', '"', '|', '?', '*']) {
                Some(ExportReason::ForbiddenCharacter)
            } else if text.ends_with(['.', ' ']) {
                Some(ExportReason::TrailingDotOrSpace)
            } else if device {
                Some(ExportReason::ReservedDevice)
            } else {
                None
            };
            if let Some(reason) = reason {
                return Err(DomainError::InvalidExportPath { component, reason });
            }
        }
        Ok(Self { components })
    }
    pub fn components(&self) -> &[LogicalName] {
        &self.components
    }
}
