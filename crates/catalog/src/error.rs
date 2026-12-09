use gramvault_domain::DomainError;

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("invalid catalog options or path")]
    InvalidOptions,
    #[error("catalog I/O failed")]
    Io,
    #[error("catalog SQLite error ({code})")]
    Sqlite { code: i32 },
    #[error("database belongs to another application")]
    ForeignDatabase,
    #[error("catalog schema {found} is newer than supported schema {supported}")]
    NewerSchema { found: u32, supported: u32 },
    #[error("catalog migration history/checksum mismatch")]
    MigrationHistory,
    #[error("catalog backup failed or exceeded its deadline")]
    Backup,
    #[error("insufficient free disk for catalog backup")]
    DiskBudget,
    #[error("catalog integrity or stored domain value is invalid")]
    Corrupt,
    #[error("catalog record not found")]
    NotFound,
    #[error("catalog cursor belongs to another query")]
    InvalidCursor,
    #[error("catalog changed; reload from the first page")]
    StaleCursor,
    #[error("search request was superseded")]
    Superseded,
    #[error("invalid or unsupported local intention")]
    InvalidIntention,
    #[error("invalid event document or remote reference")]
    InvalidEvent,
    #[error("operation revision changed")]
    OperationChanged,
    #[error("operation transition is not allowed")]
    InvalidTransition,
    #[error("operation dependencies are not complete")]
    DependenciesPending,
    #[error("an immutable outbox event already occupies the committer")]
    CommitterOccupied,
    #[error("another operation owns the transfer for this content")]
    TransferOccupied,
    #[error("catalog request queue is full")]
    Busy,
    #[error("catalog is closed")]
    Closed,
    #[error("catalog worker failed")]
    Worker,
    /// An encrypted archive (#90) whose key the catalog was not given.
    #[error("the encrypted archive is locked")]
    Locked,
    #[error("the key is not the key of this encrypted archive")]
    WrongKey,
    #[error(transparent)]
    Domain(#[from] DomainError),
}
impl From<rusqlite::Error> for CatalogError {
    fn from(error: rusqlite::Error) -> Self {
        // No SQL, path, payload, credential or server description is emitted.
        Self::Sqlite {
            code: error.sqlite_error().map_or(-1, |e| e.extended_code),
        }
    }
}
impl From<std::io::Error> for CatalogError {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}
