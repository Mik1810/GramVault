//! Errors as the window shows them (#76). The core no longer speaks a
//! language: it sends a stable code the window translates, the values its
//! text needs, and a technical detail in English for the "Details" box and
//! bug reports.
//!
//! The message says what the user can do, not how GramVault works inside.
//! The detail never holds personal data: paths under the user profile,
//! long numbers (phone numbers, chat IDs, api_id) and long hexadecimal runs
//! (hashes, keys) are removed before it leaves the core.
use crate::bootstrap::BootstrapError;
use crate::cache::CacheError;
use crate::driver::CommandError;
use crate::folders::{ExportError, ImportError};
use crate::live_session::LiveError;
use crate::profile::ProfileError;
use crate::recovery::RecoveryError;
use crate::remote::RemoteError;
use crate::session::SessionError;
use crate::transfers::{DownloadError, StagingError, UploadError};
use crate::usecases::OpsError;
use crate::vault::VaultError;
use gramvault_catalog::CatalogError;
use gramvault_telegram::auth::AuthError;
use gramvault_telegram::requests::{Error as TelegramError, ErrorClass};
use serde::{Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;

macro_rules! codes {
    ($($name:ident = $text:literal,)*) => {
        /// Every error the window can be told about. Each one has a text in
        /// every language of the app (a test checks the dictionaries).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Code { $($name,)* }

        impl Code {
            pub const ALL: &'static [Code] = &[$(Code::$name,)*];

            pub fn as_str(self) -> &'static str {
                match self { $(Code::$name => $text,)* }
            }
        }
    };
}

codes! {
    // General
    Unexpected = "unexpected",
    InvalidRequest = "invalid_request",
    BusyRetry = "busy_retry",
    Offline = "offline",
    TelegramSlow = "telegram_slow",
    TelegramSyncing = "telegram_syncing",
    TelegramRefused = "telegram_refused",
    TooManyAttempts = "too_many_attempts",
    NoPermission = "no_permission",
    WriteCheckPending = "write_check_pending",
    SessionClosed = "session_closed",
    NotSignedIn = "not_signed_in",
    AccountChanged = "account_changed",
    // Sign-in
    ApiCredentialsRefused = "api_credentials_refused",
    AuthChanged = "auth_changed",
    AuthNotAsked = "auth_not_asked",
    AuthOtherDevice = "auth_other_device",
    AnswerInvalid = "answer_invalid",
    // Channel and archive
    NoArchive = "no_archive",
    ArchiveChanged = "archive_changed",
    ArchiveUnverified = "archive_unverified",
    ArchiveNewer = "archive_newer",
    ArchiveInUse = "archive_in_use",
    ArchiveTitleInvalid = "archive_title_invalid",
    NoSavedChannel = "no_saved_channel",
    SavedMessagesOff = "saved_messages_off",
    ChatsOff = "chats_off",
    ChannelNotArchive = "channel_not_archive",
    ChannelManyArchives = "channel_many_archives",
    ChannelNotEmpty = "channel_not_empty",
    ChannelHasArchive = "channel_has_archive",
    ChannelUnusable = "channel_unusable",
    ChannelChanging = "channel_changing",
    PublicationPending = "publication_pending",
    ArchivePassword = "archive_password",
    PasswordPublicationPending = "password_publication_pending",
    PasswordCleanupPending = "password_cleanup_pending",
    PendingPasswordMismatch = "pending_password_mismatch",
    ArchiveNotEncrypted = "archive_not_encrypted",
    ArchiveRecoveryKey = "archive_recovery_key",
    ArchiveUnlockFailed = "archive_unlock_failed",
    ArchiveKeyDocumentMissing = "archive_key_document_missing",
    ArchiveKeyStorage = "archive_key_storage",
    ArchiveRestoreIncomplete = "archive_restore_incomplete",
    ArchiveNotBehind = "archive_not_behind",
    QueueChanged = "queue_changed",
    // Edits
    NameInvalid = "name_invalid",
    NameReserved = "name_reserved",
    NameWindows = "name_windows",
    MoveIntoItself = "move_into_itself",
    NoSelection = "no_selection",
    TooManySelected = "too_many_selected",
    TooManyDropped = "too_many_dropped",
    TooManyPurge = "too_many_purge",
    ItemInUse = "item_in_use",
    ItemUnconfirmed = "item_unconfirmed",
    EditNameTaken = "edit_name_taken",
    EditMissing = "edit_missing",
    EditNotFolder = "edit_not_folder",
    EditChanged = "edit_changed",
    EditCycle = "edit_cycle",
    EditTooDeep = "edit_too_deep",
    EditReadOnly = "edit_read_only",
    EditInTrash = "edit_in_trash",
    EditNotInTrash = "edit_not_in_trash",
    EditHasChildren = "edit_has_children",
    EditFolderChanged = "edit_folder_changed",
    VersionChanged = "version_changed",
    VersionCurrent = "version_current",
    VersionUnavailable = "version_unavailable",
    // Files
    SourceMissing = "source_missing",
    SourceUnreadable = "source_unreadable",
    SourceChanged = "source_changed",
    ArchiveFileChanged = "archive_file_changed",
    SyncFolderAway = "sync_folder_away",
    SyncFolderLink = "sync_folder_link",
    SyncFolderReserved = "sync_folder_reserved",
    SyncFolderOverlaps = "sync_folder_overlaps",
    SyncTargetShared = "sync_target_shared",
    SyncExcludeInvalid = "sync_exclude_invalid",
    SyncExcludeOutside = "sync_exclude_outside",
    FileTooLarge = "file_too_large",
    FileInUse = "file_in_use",
    FileCorrupt = "file_corrupt",
    RemoteMissing = "remote_missing",
    NoAppToOpen = "no_app_to_open",
    NoDownloadsFolder = "no_downloads_folder",
    DestinationUnusable = "destination_unusable",
    WriteFailed = "write_failed",
    ExportInvalid = "export_invalid",
    UploadsPending = "uploads_pending",
    NoCheckpoint = "no_checkpoint",
    DiskFull = "disk_full",
    // Local catalog
    CatalogChanged = "catalog_changed",
    CatalogMissing = "catalog_missing",
    CatalogIncompatible = "catalog_incompatible",
    CatalogCorrupt = "catalog_corrupt",
    LocalFiles = "local_files",
    // App and setup
    DataFolderUnavailable = "data_folder_unavailable",
    InstallBroken = "install_broken",
    DevCredentials = "dev_credentials",
    DevCredentialsInUse = "dev_credentials_in_use",
    SessionsAmbiguous = "sessions_ambiguous",
    CredentialsUnreadable = "credentials_unreadable",
    SessionUnreadable = "session_unreadable",
    KeyringUnavailable = "keyring_unavailable",
    AlreadyRunning = "already_running",
    TelegramStartFailed = "telegram_start_failed",
    SessionStopped = "session_stopped",
    CloseUnconfirmed = "close_unconfirmed",
    ApiIdInvalid = "api_id_invalid",
    ApiHashInvalid = "api_hash_invalid",
    LogoutFirst = "logout_first",
    TelegramNotClosed = "telegram_not_closed",
    CredentialsNotSaved = "credentials_not_saved",
    ProxyInvalid = "proxy_invalid",
    ProxyNoAnswer = "proxy_no_answer",
    ProxyRefused = "proxy_refused",
    ProxyNotSaved = "proxy_not_saved",
    PickerFailed = "picker_failed",
    OpenBrowserFailed = "open_browser_failed",
    InstalledOnly = "installed_only",
    OpenFailed = "open_failed",
}

impl Serialize for Code {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// One error for the window: `code` picks the text, `params` fill it in,
/// `detail` is technical, in English, without personal data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UserError {
    pub code: Code,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<&'static str, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl UserError {
    pub fn new(code: Code) -> Self {
        Self {
            code,
            params: BTreeMap::new(),
            detail: None,
        }
    }

    /// A value the text shows, such as a limit. Never a name or a path.
    pub fn with(mut self, key: &'static str, value: impl ToString) -> Self {
        self.params.insert(key, value.to_string());
        self
    }

    /// The technical cause, cleaned of personal data.
    pub fn detail(mut self, detail: impl fmt::Display) -> Self {
        self.detail = Some(redact(&detail.to_string()));
        self
    }

    /// Replaces a generic code with a more telling one for the context
    /// (for example "Telegram did not start" instead of "unexpected").
    pub fn or(mut self, code: Code) -> Self {
        if self.code == Code::Unexpected {
            self.code = code;
        }
        self
    }

    fn of(code: Code, error: &impl fmt::Display) -> Self {
        Self::new(code).detail(error)
    }
}

impl fmt::Display for UserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code.as_str())?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for UserError {}

/// Removes what could identify the user from a technical text: the profile
/// folder, runs of 6 or more digits and runs of 16 or more hex digits.
pub fn redact(text: &str) -> String {
    let mut text = text.to_owned();
    for var in ["USERPROFILE", "HOME"] {
        if let Some(home) = std::env::var_os(var).and_then(|home| home.into_string().ok())
            && home.len() > 3
        {
            text = replace_ignoring_case(&text, &home, "%USERPROFILE%");
        }
    }
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        while i < chars.len() && chars[i].is_ascii_hexdigit() {
            i += 1;
        }
        if i > start {
            let run = &chars[start..i];
            let digits = run.iter().all(char::is_ascii_digit);
            if (digits && run.len() >= 6) || run.len() >= 16 {
                out.push('…');
            } else {
                out.extend(run);
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn replace_ignoring_case(text: &str, needle: &str, with: &str) -> String {
    let lower = text.to_lowercase();
    let wanted = needle.to_lowercase();
    if lower.len() != text.len() || wanted.is_empty() {
        return text.replace(needle, with);
    }
    let mut out = String::new();
    let mut rest = 0;
    while let Some(found) = lower[rest..].find(&wanted) {
        out.push_str(&text[rest..rest + found]);
        out.push_str(with);
        rest += found + wanted.len();
    }
    out.push_str(&text[rest..]);
    out
}

impl From<CommandError> for UserError {
    fn from(error: CommandError) -> Self {
        use CommandError as E;
        let code = match error {
            E::Page
            | E::Channel
            | E::RelativePath
            | E::CopyChecks
            | E::CheckpointEvery
            | E::CheckEvery
            | E::Confirmation
            | E::ArchiveDescription => Code::InvalidRequest,
            E::StaleChallenge => Code::AuthChanged,
            E::NotAsked => Code::AuthNotAsked,
            E::Unsupported => Code::AuthOtherDevice,
            E::Value => Code::AnswerInvalid,
            E::NoVault => Code::NoArchive,
            E::Name => Code::NameInvalid,
            E::MoveIntoItself => Code::MoveIntoItself,
            E::NoSelection => Code::NoSelection,
            E::Offline => Code::Offline,
            E::DroppedItems => {
                return Self::of(Code::TooManyDropped, &error)
                    .with("max", crate::vault::MAX_DROPPED);
            }
            E::NoDownloads => Code::NoDownloadsFolder,
            E::NoSavedChannel => Code::NoSavedChannel,
            E::SavedMessagesOff => Code::SavedMessagesOff,
            E::ChatsOff => Code::ChatsOff,
            E::NoVaultInChannel => Code::ChannelNotArchive,
            E::ManyVaults => Code::ChannelManyArchives,
            E::StillSyncing => Code::TelegramSyncing,
            E::VaultChanged => Code::ArchiveChanged,
            E::ArchiveTitle => {
                return Self::of(Code::ArchiveTitleInvalid, &error)
                    .with("max", crate::driver::MAX_TITLE);
            }
            E::ChannelNotEmpty => Code::ChannelNotEmpty,
            E::ChannelHasArchive => Code::ChannelHasArchive,
            E::ArchivePassword => Code::ArchivePassword,
            E::ArchiveRecoveryKey => Code::ArchiveRecoveryKey,
            E::ArchiveUnlockValue => Code::ArchiveUnlockFailed,
            E::PublicationPending => Code::PublicationPending,
        };
        Self::of(code, &error)
    }
}

impl From<TelegramError> for UserError {
    fn from(error: TelegramError) -> Self {
        use TelegramError as E;
        let code = match &error {
            E::Timeout | E::Backpressure => Code::TelegramSlow,
            E::Closed | E::CloseTimeout => Code::SessionClosed,
            E::TdLib { code: 429, .. } => Code::TooManyAttempts,
            E::TdLib { class, .. } => match class {
                ErrorClass::ApiCredentials => Code::ApiCredentialsRefused,
                ErrorClass::ProxyCredentials => Code::ProxyRefused,
                ErrorClass::Permission => Code::NoPermission,
                ErrorClass::Retry => Code::TelegramSlow,
                ErrorClass::Authentication | ErrorClass::Parameters | ErrorClass::Other => {
                    Code::TelegramRefused
                }
            },
            _ => Code::Unexpected,
        };
        Self::of(code, &error)
    }
}

impl From<AuthError> for UserError {
    fn from(error: AuthError) -> Self {
        let code = match error {
            AuthError::StaleChallenge => Code::AuthChanged,
            AuthError::AlreadyPending => Code::BusyRetry,
            AuthError::WrongInput | AuthError::InvalidInput => Code::AnswerInvalid,
            _ => Code::Unexpected,
        };
        Self::of(code, &error)
    }
}

impl From<SessionError> for UserError {
    fn from(error: SessionError) -> Self {
        use SessionError as E;
        let code = match error {
            E::Auth(auth) => return UserError::from(auth),
            E::NotAuthorized => Code::NotSignedIn,
            E::InvalidChannel => Code::ChannelUnusable,
            E::AccountChanged => Code::AccountChanged,
            E::BootstrapUnverified => Code::ArchiveUnverified,
            E::StaleDestination => Code::WriteCheckPending,
            _ => Code::Unexpected,
        };
        Self::of(code, &error)
    }
}

impl From<ProfileError> for UserError {
    fn from(error: ProfileError) -> Self {
        let code = match error {
            ProfileError::Lock => Code::AlreadyRunning,
            ProfileError::AccountMismatch => Code::AccountChanged,
            ProfileError::Secret => Code::SessionUnreadable,
            ProfileError::Keyring => Code::KeyringUnavailable,
            _ => Code::LocalFiles,
        };
        Self::of(code, &error)
    }
}

impl From<LiveError> for UserError {
    fn from(error: LiveError) -> Self {
        match error {
            LiveError::Profile(error) => error.into(),
            LiveError::Session(error) => error.into(),
            LiveError::Telegram(error) => error.into(),
            LiveError::AuthTimeout => Self::of(Code::TelegramSlow, &error),
        }
    }
}

impl From<RemoteError> for UserError {
    fn from(error: RemoteError) -> Self {
        let code = match error {
            RemoteError::Missing => Code::RemoteMissing,
            RemoteError::Denied => Code::NoPermission,
            RemoteError::Budget => Code::FileTooLarge,
            RemoteError::Unavailable => Code::TelegramSlow,
            _ => Code::Unexpected,
        };
        Self::of(code, &error)
    }
}

impl From<CatalogError> for UserError {
    fn from(error: CatalogError) -> Self {
        use CatalogError as E;
        let code = match &error {
            E::Domain(domain) => edit_code(crate::vault::precondition_cause(domain)),
            E::StaleCursor | E::InvalidCursor => Code::CatalogChanged,
            E::NotFound => Code::CatalogMissing,
            E::NewerSchema { .. } | E::MigrationHistory | E::ForeignDatabase => {
                Code::CatalogIncompatible
            }
            E::Corrupt => Code::CatalogCorrupt,
            E::WrongKey | E::Locked => Code::ArchiveUnlockFailed,
            E::DiskBudget => Code::DiskFull,
            E::Busy
            | E::Superseded
            | E::OperationChanged
            | E::DependenciesPending
            | E::CommitterOccupied
            | E::TransferOccupied => Code::BusyRetry,
            _ => Code::LocalFiles,
        };
        Self::of(code, &error)
    }
}

/// The codes of a refused edit, from the cause the catalog gives.
fn edit_code(cause: &str) -> Code {
    match cause {
        "name_taken" => Code::EditNameTaken,
        "missing" => Code::EditMissing,
        "not_folder" => Code::EditNotFolder,
        "changed" => Code::EditChanged,
        "cycle" => Code::EditCycle,
        "too_deep" => Code::EditTooDeep,
        "read_only" => Code::EditReadOnly,
        "in_trash" => Code::EditInTrash,
        "not_in_trash" => Code::EditNotInTrash,
        "has_children" => Code::EditHasChildren,
        "content_missing" => Code::VersionUnavailable,
        _ => Code::EditFolderChanged,
    }
}

impl From<BootstrapError> for UserError {
    fn from(error: BootstrapError) -> Self {
        use BootstrapError as E;
        let code = match error {
            E::Session(error) => return error.into(),
            E::Live(error) => return error.into(),
            E::Remote(error) => return error.into(),
            E::Catalog(error) => return error.into(),
            E::Lock(_) => Code::ArchiveInUse,
            E::Paths(_) => Code::LocalFiles,
            E::IncompleteHistory | E::HistoryChanged => Code::ChannelChanging,
            E::ChannelNotEmpty => Code::ChannelNotEmpty,
            E::NewerVersion => Code::ArchiveNewer,
            E::MissingKeyDocument => Code::ArchiveKeyDocumentMissing,
            E::PublicationPending => Code::PublicationPending,
            E::PasswordPublicationPending => Code::PasswordPublicationPending,
            E::PasswordCleanupPending => Code::PasswordCleanupPending,
            E::PendingPasswordMismatch => Code::PendingPasswordMismatch,
            E::ArchiveNotEncrypted => Code::ArchiveNotEncrypted,
            E::InvalidDocument
            | E::Conflict
            | E::CatalogMismatch
            | E::Draft
            | E::ConfirmationMismatch
            | E::MissingBootstrapDocument => Code::ArchiveUnverified,
            E::NoLocalCatalog | E::CatalogExists => Code::Unexpected,
        };
        Self::of(code, &error)
    }
}

impl From<OpsError> for UserError {
    fn from(error: OpsError) -> Self {
        let code = match error {
            OpsError::Catalog(error) => return error.into(),
            OpsError::Leased { .. } => Code::ItemInUse,
            OpsError::MissingNode => Code::EditMissing,
            OpsError::Unconfirmed => Code::ItemUnconfirmed,
            OpsError::NameReserved => Code::NameReserved,
            OpsError::VersionChanged => Code::VersionChanged,
            OpsError::VersionCurrent => Code::VersionCurrent,
            OpsError::VersionUnavailable => Code::VersionUnavailable,
            OpsError::TooMany => {
                return Self::of(Code::TooManyPurge, &error).with("max", 10_000);
            }
        };
        Self::of(code, &error)
    }
}

impl From<CacheError> for UserError {
    fn from(error: CacheError) -> Self {
        let code = match error {
            CacheError::Catalog(error) => return error.into(),
            CacheError::Corrupt => Code::FileCorrupt,
            CacheError::InvalidName => Code::NameWindows,
            CacheError::InvalidDestination => Code::DestinationUnusable,
            CacheError::Io => Code::FileInUse,
            _ => Code::Unexpected,
        };
        Self::of(code, &error)
    }
}

impl From<StagingError> for UserError {
    fn from(error: StagingError) -> Self {
        let code = match error {
            StagingError::InvalidSource => Code::SourceUnreadable,
            StagingError::SourceChanged => Code::SourceChanged,
            StagingError::Budget | StagingError::Full => Code::FileTooLarge,
            StagingError::Io => Code::FileInUse,
        };
        Self::of(code, &error)
    }
}

impl From<UploadError> for UserError {
    fn from(error: UploadError) -> Self {
        match error {
            UploadError::Catalog(error) => error.into(),
            UploadError::Staging(error) => error.into(),
            UploadError::Remote(error) => error.into(),
            UploadError::Worker => Self::of(Code::Unexpected, &error),
        }
    }
}

impl From<ImportError> for UserError {
    fn from(error: ImportError) -> Self {
        let code = match error {
            ImportError::Catalog(error) => return error.into(),
            ImportError::Upload(error) => return error.into(),
            ImportError::InvalidSource => Code::SourceUnreadable,
            ImportError::InvalidName => Code::NameInvalid,
        };
        Self::of(code, &error)
    }
}

impl From<ExportError> for UserError {
    fn from(error: ExportError) -> Self {
        let code = match error {
            ExportError::Catalog(error) => return error.into(),
            ExportError::InvalidDestination => Code::DestinationUnusable,
            ExportError::Io => Code::WriteFailed,
            ExportError::Manifest => Code::ExportInvalid,
        };
        Self::of(code, &error)
    }
}

impl From<RecoveryError> for UserError {
    fn from(error: RecoveryError) -> Self {
        let code = match error {
            RecoveryError::Catalog(error) => return error.into(),
            RecoveryError::Denied => Code::NoPermission,
            RecoveryError::Unavailable => Code::Offline,
            RecoveryError::Io => Code::LocalFiles,
            // Handled by restoring again without it; left here only if the
            // caller has no other candidate to try.
            RecoveryError::LosingCheckpoint(_) => Code::ArchiveRestoreIncomplete,
        };
        Self::of(code, &error)
    }
}

impl From<DownloadError> for UserError {
    fn from(error: DownloadError) -> Self {
        let code = match error {
            DownloadError::Catalog(error) => return error.into(),
            DownloadError::Cache(error) => return error.into(),
            DownloadError::NoCopy => Code::RemoteMissing,
            DownloadError::Denied => Code::NoPermission,
            DownloadError::Offline => Code::Offline,
            DownloadError::DestinationUnavailable => Code::DestinationUnusable,
            DownloadError::Corrupt => Code::FileCorrupt,
            DownloadError::Open => Code::NoAppToOpen,
            DownloadError::InProgress => Code::Unexpected,
        };
        Self::of(code, &error)
    }
}

impl From<VaultError> for UserError {
    fn from(error: VaultError) -> Self {
        use VaultError as E;
        let code = match error {
            E::Bootstrap(error) => return error.into(),
            E::Catalog(error) => return error.into(),
            E::Session(error) => return error.into(),
            E::Live(error) => return error.into(),
            E::Recovery(error) => return error.into(),
            E::Import(error) => return error.into(),
            E::Export(error) => return error.into(),
            E::Cache(error) => return error.into(),
            E::Staging(error) => return error.into(),
            E::Ops(error) => return error.into(),
            E::Download(error) => return error.into(),
            E::Remote(error) => return error.into(),
            // The window's player (#117) says that it cannot play the file.
            E::Stream(crate::stream::StreamError::Unsupported) => Code::Unexpected,
            E::Stream(_) => return crate::remote::RemoteError::Unavailable.into(),
            E::Lock(_) => Code::ArchiveInUse,
            E::Paths(_) | E::Io => Code::LocalFiles,
            E::Pending => Code::UploadsPending,
            E::NoConnection => Code::Offline,
            E::KeyStorage => Code::ArchiveKeyStorage,
            E::RecoveryIncomplete => Code::ArchiveRestoreIncomplete,
            E::NotBehind => Code::ArchiveNotBehind,
            E::QueueChanged => Code::QueueChanged,
            E::NoCheckpoint => Code::NoCheckpoint,
            E::SourceMissing => Code::SourceMissing,
            E::ArchiveFileChanged => Code::ArchiveFileChanged,
            E::TooMany => {
                return Self::of(Code::TooManySelected, &error)
                    .with("max", crate::vault::MAX_DROPPED);
            }
        };
        Self::of(code, &error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unique_and_snake_case() {
        let mut seen = std::collections::HashSet::new();
        for code in Code::ALL {
            let text = code.as_str();
            assert!(seen.insert(text), "{text} twice");
            assert!(
                text.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{text}"
            );
        }
    }

    #[test]
    fn details_lose_numbers_hashes_and_the_profile_folder() {
        assert_eq!(redact("chat -1001234567890 failed"), "chat -… failed");
        assert_eq!(redact("phone +393331234567"), "phone +…");
        assert_eq!(redact("hash 0123456789abcdef0123456789abcdef"), "hash …");
        // Short codes and words made of hex letters stay readable.
        assert_eq!(
            redact("TDLib error 400 (Parameters)"),
            "TDLib error 400 (Parameters)"
        );
        assert_eq!(redact("cafe bad face"), "cafe bad face");
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let home = home.to_string_lossy();
            if home.len() > 3 {
                let text = format!("cannot open {home}/file.txt");
                assert!(!redact(&text).contains(home.as_ref()));
            }
        }
    }

    #[test]
    fn serialized_as_code_params_and_detail() {
        let error = UserError::from(CommandError::DroppedItems);
        let value = serde_json::to_value(&error).unwrap();
        assert_eq!(value["code"], "too_many_dropped");
        assert_eq!(value["params"]["max"], "1000");
        assert!(value["detail"].is_string());
        let plain = serde_json::to_value(UserError::new(Code::Offline)).unwrap();
        assert_eq!(plain, serde_json::json!({ "code": "offline" }));
    }

    #[test]
    fn a_generic_code_can_be_made_specific() {
        assert_eq!(
            UserError::new(Code::Unexpected)
                .or(Code::TelegramStartFailed)
                .code,
            Code::TelegramStartFailed
        );
        assert_eq!(
            UserError::new(Code::Offline)
                .or(Code::TelegramStartFailed)
                .code,
            Code::Offline
        );
    }
}
