use thiserror::Error;

/// Stable parser/validation outcomes. Messages never echo document content
/// beyond bounded schema details; callers map them to diagnostics and to
/// `read_only_reason` codes (see [`ProtocolError::is_unknown_protocol`]).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProtocolError {
    #[error("document is {actual} bytes, limit is {limit}")]
    TooLarge { limit: u64, actual: u64 },
    #[error("document starts with a UTF-8 byte order mark")]
    ByteOrderMark,
    #[error("JSON syntax error at line {line}, column {column}")]
    Syntax { line: usize, column: usize },
    #[error("JSON nesting deeper than {limit}")]
    TooDeep { limit: usize },
    #[error("JSON string or key longer than {limit} bytes")]
    StringTooLong { limit: usize },
    #[error("JSON array longer than {limit} elements")]
    ArrayTooLong { limit: usize },
    #[error("JSON object with more than {limit} keys")]
    TooManyKeys { limit: usize },
    #[error("duplicate JSON key")]
    DuplicateKey,
    #[error("JSON number is not an integer in the accepted range")]
    NonIntegerNumber,
    #[error("unsupported protocol_version {found}")]
    UnknownProtocolVersion { found: u64 },
    #[error("unsupported normalization_version {found}")]
    UnknownNormalizationVersion { found: u64 },
    #[error("unsupported checkpoint_version {found}")]
    UnknownCheckpointVersion { found: u64 },
    #[error("unknown event kind")]
    UnknownEventKind { kind: String },
    #[error("unknown checkpoint record type")]
    UnknownRecordType,
    #[error("document does not match the v1 schema: {detail}")]
    Schema { detail: String },
    #[error("invalid field {field}: {reason}")]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },
    #[error("identifiers that must be distinct are equal: {what}")]
    IdentityCollision { what: &'static str },
    #[error("document does not belong to this context: {what}")]
    ContextMismatch { what: &'static str },
    #[error("checkpoint part violates the stream format: {reason}")]
    PartFormat { reason: &'static str },
    #[error("checkpoint content disagrees with its root: {reason}")]
    CheckpointMismatch { reason: &'static str },
    /// An encrypted (v2) document that does not open with the archive's key
    /// or passphrase, or is damaged: invalid, never "a newer version".
    #[error("encrypted document cannot be opened: {reason}")]
    Sealed { reason: &'static str },
    #[error("checkpoint exceeds the restore budget: {what}")]
    BudgetExceeded { what: &'static str },
    #[error("I/O error while reading a checkpoint part: {0}")]
    Io(String),
}

impl ProtocolError {
    /// True when the document may be valid for a newer client: replay must
    /// stop before it and the vault opens with `unknown_protocol`.
    pub fn is_unknown_protocol(&self) -> bool {
        matches!(
            self,
            Self::UnknownProtocolVersion { .. }
                | Self::UnknownNormalizationVersion { .. }
                | Self::UnknownEventKind { .. }
        )
    }

    /// Stable identifier for diagnostics and negative fixtures.
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooLarge { .. } => "too_large",
            Self::ByteOrderMark => "byte_order_mark",
            Self::Syntax { .. } => "syntax",
            Self::TooDeep { .. } => "too_deep",
            Self::StringTooLong { .. } => "string_too_long",
            Self::ArrayTooLong { .. } => "array_too_long",
            Self::TooManyKeys { .. } => "too_many_keys",
            Self::DuplicateKey => "duplicate_key",
            Self::NonIntegerNumber => "non_integer_number",
            Self::UnknownProtocolVersion { .. } => "unknown_protocol_version",
            Self::UnknownNormalizationVersion { .. } => "unknown_normalization_version",
            Self::UnknownCheckpointVersion { .. } => "unknown_checkpoint_version",
            Self::UnknownEventKind { .. } => "unknown_event_kind",
            Self::UnknownRecordType => "unknown_record_type",
            Self::Schema { .. } => "schema",
            Self::InvalidField { .. } => "invalid_field",
            Self::IdentityCollision { .. } => "identity_collision",
            Self::ContextMismatch { .. } => "context_mismatch",
            Self::PartFormat { .. } => "part_format",
            Self::CheckpointMismatch { .. } => "checkpoint_mismatch",
            Self::Sealed { .. } => "sealed",
            Self::BudgetExceeded { .. } => "budget_exceeded",
            Self::Io(_) => "io",
        }
    }

    pub(crate) fn schema(error: serde_json::Error) -> Self {
        let mut detail = error.to_string();
        if detail.len() > 160 {
            let mut cut = 160;
            while !detail.is_char_boundary(cut) {
                cut -= 1;
            }
            detail.truncate(cut);
            detail.push('…');
        }
        Self::Schema { detail }
    }
}
