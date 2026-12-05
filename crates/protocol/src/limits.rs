//! Parser limits of protocol v1. These are client policies frozen together
//! with the format, not Telegram limits and not performance results.

/// 1 MiB, binary.
pub const MIB: u64 = 1_048_576;

/// Bootstrap, event and checkpoint root documents.
pub const MAX_CONTROL_DOCUMENT_BYTES: u64 = MIB;
/// A single checkpoint part (JSONL).
pub const MAX_CHECKPOINT_PART_BYTES: u64 = 16 * MIB;
/// A single checkpoint record line, newline included.
pub const MAX_CHECKPOINT_RECORD_BYTES: u64 = 16 * 1024;

/// Largest integer accepted for seq, revision, size and counters: the
/// non-negative range of a SQLite INTEGER.
pub const MAX_WIRE_INTEGER: u64 = i64::MAX as u64;

/// Absolute v1 caps; a bootstrap may publish stricter vault policies.
pub const MAX_NAME_UTF8_BYTES: u64 = 255;
pub const MAX_DEPTH: u64 = 256;

/// Longest caption accepted as a marker candidate.
pub const MAX_CAPTION_BYTES: usize = 256;

/// Structural budget applied while parsing JSON, before typed decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonBudget {
    /// Nesting of objects/arrays; the top-level object has depth 1.
    pub max_depth: usize,
    /// UTF-8 bytes of any string value or object key.
    pub max_string_bytes: usize,
    /// Elements of any array.
    pub max_array_len: usize,
    /// Keys of any object.
    pub max_object_keys: usize,
}

/// Budget for bootstrap and events: the deepest v1 path is
/// envelope > payload > blob > new_parts > parts[] > part > remote (7, #87;
/// 5 before files in parts). The only array is the list of parts.
pub const CONTROL_JSON: JsonBudget = JsonBudget {
    max_depth: 8,
    max_string_bytes: 1024,
    max_array_len: MAX_BLOB_PARTS,
    max_object_keys: 16,
};

/// A file in parts (#87) has 2 to 999 of them: names end in .001 to .999.
pub const MIN_BLOB_PARTS: usize = 2;
pub const MAX_BLOB_PARTS: usize = 999;
/// Largest single part: Telegram's limit with Premium (4000 MiB). The
/// client picks a smaller default; this only rejects impossible parts.
pub const MAX_BLOB_PART_BYTES: u64 = 4000 * MIB;

/// Budget for checkpoint root: envelope > parts[] > part > remote (4).
pub const CHECKPOINT_ROOT_JSON: JsonBudget = JsonBudget {
    max_depth: 5,
    max_string_bytes: 1024,
    max_array_len: DEFAULT_MAX_CHECKPOINT_PARTS,
    max_object_keys: 16,
};

/// Budget for one checkpoint record: record > body > remote (3).
pub const CHECKPOINT_RECORD_JSON: JsonBudget = JsonBudget {
    max_depth: 4,
    max_string_bytes: 1024,
    max_array_len: 0,
    max_object_keys: 16,
};

pub const DEFAULT_MAX_CHECKPOINT_PARTS: usize = 1024;

/// Aggregate restore budget: each part being small does not authorise an
/// unbounded snapshot. Configurable by the caller, validated on use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointBudget {
    pub max_parts: usize,
    pub max_total_bytes: u64,
    pub max_records: u64,
}

impl Default for CheckpointBudget {
    fn default() -> Self {
        Self {
            max_parts: DEFAULT_MAX_CHECKPOINT_PARTS,
            max_total_bytes: 16 * 1024 * MIB,
            max_records: 20_000_000,
        }
    }
}
