//! Session driver for interactive frontends (#23): one ordered loop owns the
//! TDLib session and the open vault, takes typed commands from a bounded
//! queue and publishes a redacted state snapshot after every change.
//!
//! The loop keeps consuming TDLib updates while it waits for a command, so a
//! quiet UI never stalls the session. Secrets typed by the user (phone, code,
//! password) only reach [`AuthInput`]: they are never echoed in a snapshot,
//! an outcome or a log line.
use crate::live_session::{LiveError, LiveSession};
use crate::recovery::{
    ArchiveCheck, CheckScope, CheckStage, CheckStep, CheckpointJob, CheckpointStep,
};
use crate::stream::{OpenStream, Player};
use crate::transfer_progress::{Direction, TransferProgress};
use crate::user_error::UserError;
use crate::vault::{Batch, CopyCheck, DownloadRunner, LiveVault, checkpoint_json};
use gramvault_domain::{JobId, NodeId, Revision, VaultId, VersionId};
use gramvault_protocol::crypto::{ArchiveKey, ExposeSecret, SecretString};
use gramvault_telegram::auth::{AuthInput, AuthKind, Challenge};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

/// Upper bound for the copies re-checked by one reconciliation.
pub const MAX_COPY_CHECKS: u64 = 10_000;
/// Upper bound for the automatic checkpoint frequency, in changes.
pub const MAX_CHECKPOINT_EVERY: u64 = 100_000;
/// Longest text in the name of a downloaded version, in bytes.
pub const MAX_VERSION_LABEL: usize = 64;
/// Upper bound for one page of the channel list.
pub const MAX_CHANNEL_PAGE: usize = 1000;
/// Telegram's limit for a channel title, in characters.
pub(crate) const MAX_TITLE: usize = 128;
/// Telegram's limit for a channel description, in characters.
pub(crate) const MAX_DESCRIPTION: usize = 255;
/// Description of a new archive's channel when the window sends none.
const DEFAULT_DESCRIPTION: &str =
    "GramVault archive: the messages in this channel are managed by the app.";
/// `loadChats` rounds of 200 chats at most for one channel list.
const CHANNEL_LOADS: usize = 50;
/// How often an idle driver republishes a changed snapshot.
const REFRESH: Duration = Duration::from_secs(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveEncryption {
    #[serde(deserialize_with = "archive_secret")]
    password: SecretString,
    #[serde(deserialize_with = "archive_secret")]
    recovery_key: SecretString,
    recovery_saved: bool,
}

fn archive_secret<'de, D: serde::Deserializer<'de>>(input: D) -> Result<SecretString, D::Error> {
    String::deserialize(input).map(SecretString::from)
}

impl ArchiveEncryption {
    fn validate(&self) -> Result<(), CommandError> {
        validate_archive_password(&self.password)?;
        if !self.recovery_saved || self.recovery_key.expose_secret().len() > 4096 {
            return Err(CommandError::ArchiveRecoveryKey);
        }
        Ok(())
    }

    fn into_key_and_password(self) -> Result<(ArchiveKey, SecretString), CommandError> {
        self.validate()?;
        let key = ArchiveKey::from_recovery_key(self.recovery_key.expose_secret())
            .map_err(|_| CommandError::ArchiveRecoveryKey)?;
        Ok((key, self.password))
    }
}

fn validate_archive_password(password: &SecretString) -> Result<(), CommandError> {
    let password = password.expose_secret();
    if password.trim().is_empty() || !(12..=1024).contains(&password.chars().count()) {
        return Err(CommandError::ArchivePassword);
    }
    Ok(())
}

/// A version of a file whose small picture is wanted.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PictureOf {
    pub node: NodeId,
    pub version: VersionId,
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Answers the current authentication challenge. The kind of answer
    /// (phone, code, password, email) is taken from the challenge itself, so
    /// a stale form can never send a code as a password.
    Answer {
        generation: u64,
        value: String,
    },
    /// One step from a channel to an open vault: finds the vault from the
    /// channel's bootstrap, saves the choice and opens the local catalog.
    /// Without `chat_id` the channel saved in the profile is used. When this
    /// PC has no catalog yet, the result asks for an explicit adoption.
    Start {
        #[serde(default)]
        chat_id: Option<i64>,
    },
    /// Creates a private channel owned by the account and makes it a new,
    /// empty archive: publishes the bootstrap and opens the catalog.
    CreateArchive {
        title: String,
        /// The channel description, written by the window in the user's
        /// language; the English default without it.
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        encryption: Option<ArchiveEncryption>,
    },
    /// Makes an empty channel owned by the account a new archive.
    InitializeChannel {
        chat_id: i64,
    },
    ListChannels {
        #[serde(default)]
        offset: usize,
        #[serde(default = "default_page")]
        limit: usize,
    },
    SelectChannel {
        chat_id: i64,
        vault_id: Uuid,
    },
    OpenVault,
    AdoptVault {
        confirm_chat_id: i64,
        genesis_hash: String,
    },
    /// STORAGE-03: the open copy lost a fork. Rebuilds its catalog from the
    /// channel and replaces it, cancelling the `queued` operations not sent
    /// yet (the count the window showed) and keeping what was left out.
    RealignVault {
        vault_id: Uuid,
        queued: u64,
    },
    /// STORAGE-03, phase 3: the changes of this PC a realignment left out,
    /// with what each would do now (local read).
    LeftOut,
    /// Makes again the chosen changes left out, as new operations.
    ApplyLeftOut {
        vault_id: Uuid,
        operations: Vec<gramvault_domain::OperationId>,
    },
    UnlockArchive {
        confirm_chat_id: i64,
        genesis_hash: String,
        #[serde(default)]
        previous_writer_stopped: bool,
        #[serde(default)]
        recovery_key: bool,
        #[serde(deserialize_with = "archive_secret")]
        value: SecretString,
    },
    ChangeArchivePassword {
        confirm_vault_id: Uuid,
        #[serde(deserialize_with = "archive_secret")]
        password: SecretString,
    },
    VaultStatus,
    /// Unfinished operations and the latest closed ones (local, read-only).
    Transfers,
    /// Queues again what a failed or cancelled operation tried to do.
    RetryOperation {
        operation: gramvault_domain::OperationId,
    },
    /// Cancels an operation not yet confirmed (local; never deletes remotely).
    CancelOperation {
        operation: gramvault_domain::OperationId,
    },
    DrainUploads,
    /// Imports a local folder below `parent` (the vault root by default).
    ImportFolder {
        source: PathBuf,
        #[serde(default)]
        parent: Option<NodeId>,
    },
    /// Uploads files and folders dropped on Explorer below `parent`.
    ImportPaths {
        paths: Vec<PathBuf>,
        #[serde(default)]
        parent: Option<NodeId>,
    },
    /// Uploads `source` as the new content of the file `node`, which keeps
    /// its name and place: a file changed in a folder outside the app (#52).
    UploadVersion {
        node: NodeId,
        source: PathBuf,
    },
    /// One block of a synced folder being uploaded (#96).
    SyncStep {
        vault_id: Uuid,
        block: crate::sync::Block,
    },
    /// Stops a sync: cancels its operations not being sent yet.
    SyncStop {
        vault_id: Uuid,
        operations: Vec<crate::sync::Watched>,
    },
    /// Saves a verified copy of a file; without `destination` it goes to the
    /// user's Downloads folder.
    DownloadFile {
        node: NodeId,
        #[serde(default)]
        destination: Option<PathBuf>,
    },
    QueueDownloads {
        vault_id: VaultId,
        nodes: Vec<NodeId>,
        #[serde(default)]
        destination: Option<PathBuf>,
    },
    /// Queues an earlier version of a file for download (#115). `label` is what
    /// its name gets, with the date as the window shows it.
    DownloadVersion {
        vault_id: VaultId,
        node: NodeId,
        version: VersionId,
        label: String,
        #[serde(default)]
        destination: Option<PathBuf>,
    },
    CancelDownload {
        job: JobId,
    },
    /// Opens a file for the player of the window (#117), in place of the one
    /// open before; the answer has the address of its bytes.
    OpenStream {
        vault_id: VaultId,
        node: NodeId,
    },
    /// Looks for the small pictures of versions shown in the grid (#121). Which
    /// have one, and then each picture, the window takes from
    /// [`DriverSink::pictures`]: Telegram's answer does not hold the driver.
    OpenPictures {
        vault_id: VaultId,
        files: Vec<PictureOf>,
    },
    /// Closes it, unless another took its place; what was downloaded of it is
    /// deleted.
    CloseStream {
        token: String,
    },
    /// Disk used by GramVault's cache and by TDLib's own files.
    CacheUsage,
    /// Deletes TDLib's copies of files already verified or copied (files used
    /// in the last hour are kept). GramVault's own cache is untouched.
    FreeSpace,
    /// Creates an empty folder below `parent` (the vault root by default).
    CreateFolder {
        #[serde(default)]
        parent: Option<NodeId>,
        name: String,
    },
    Rename {
        node: NodeId,
        name: String,
    },
    /// Makes an earlier version of a file current again (#115), if the file
    /// is still at revision `seen`. Sent only once the synced folders hold
    /// the content that `added`, the version it makes, takes the place of.
    RestoreVersion {
        vault_id: Uuid,
        node: NodeId,
        version: VersionId,
        seen: Revision,
        added: VersionId,
    },
    /// Moves nodes below another folder of the vault: `node`, or the
    /// selected `nodes`.
    Move {
        #[serde(default)]
        node: Option<NodeId>,
        #[serde(default)]
        nodes: Vec<NodeId>,
        parent: NodeId,
    },
    /// Moves files, or folders with their contents, to the trash.
    Trash {
        #[serde(default)]
        node: Option<NodeId>,
        #[serde(default)]
        nodes: Vec<NodeId>,
    },
    /// Removes nodes in the trash from the archive; without `nodes`, empties
    /// the whole trash. Their data stays on the channel unless
    /// `delete_remote` (a setting, off by default) asks to delete it too.
    Purge {
        #[serde(default)]
        nodes: Option<Vec<NodeId>>,
        #[serde(default)]
        delete_remote: bool,
    },
    /// Restores trashed nodes to their original folder and name.
    Restore {
        #[serde(default)]
        node: Option<NodeId>,
        #[serde(default)]
        nodes: Vec<NodeId>,
    },
    /// Saves the file into the downloads folder like DownloadFile (reusing a
    /// copy already there and intact) and opens it with the application
    /// associated by the system.
    OpenFile {
        node: NodeId,
        #[serde(default)]
        destination: Option<PathBuf>,
    },
    ExportVault {
        destination: PathBuf,
    },
    CreateCheckpoint,
    /// Automatic checkpoints every `every` confirmed changes since the newest
    /// complete one; 0 turns them off. With `prune`, superseded checkpoints
    /// are deleted from the channel after each new one (#65). Set by the
    /// window from Settings.
    AutoCheckpoint {
        every: u64,
        #[serde(default)]
        prune: bool,
    },
    /// Head, newest complete checkpoint and changes since; local read.
    CheckpointStatus,
    VerifyRestore,
    /// Local check of the catalog (FEAT-02); reads only and works offline.
    CheckCatalog,
    /// Space taken by the archive's files; local read.
    StorageSpace,
    /// Starts an archive check (#124), which goes on beside other commands.
    /// Reads only.
    StartCheck {
        scope: CheckScope,
    },
    StopCheck,
    /// What the archive checks found; local read.
    CheckStatus,
    /// A quick check every `days` while the app is open; 0 never. Set by
    /// the window from Settings.
    AutoCheck {
        days: u32,
    },
    Reconcile {
        #[serde(default = "default_copy_checks")]
        copy_checks: u64,
    },
    /// Closes TDLib and keeps the session.
    Close,
    /// Logs out and removes the protected session key.
    Logout,
}

impl Command {
    /// Whether it leaves the open archive: a checkpoint in progress or a file
    /// in the player cannot go on past it.
    fn leaves_archive(&self) -> bool {
        matches!(
            self,
            Self::Start { .. }
                | Self::CreateArchive { .. }
                | Self::InitializeChannel { .. }
                | Self::SelectChannel { .. }
                | Self::OpenVault
                | Self::AdoptVault { .. }
                | Self::RealignVault { .. }
                | Self::UnlockArchive { .. }
                | Self::Close
                | Self::Logout
        )
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print an answer, a title or a path.
        write!(f, "Command({})", self.label())
    }
}

fn default_page() -> usize {
    200
}

fn default_copy_checks() -> u64 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("channel page size out of range (1-1000)")]
    Page,
    #[error("invalid channel selection")]
    Channel,
    #[error("path is not absolute")]
    RelativePath,
    #[error("copy checks out of range")]
    CopyChecks,
    #[error("checkpoint frequency out of range")]
    CheckpointEvery,
    #[error("check frequency out of range")]
    CheckEvery,
    #[error("confirmation needs the channel and the genesis hash")]
    Confirmation,
    #[error("authentication state changed since the request")]
    StaleChallenge,
    #[error("Telegram is not asking for input now")]
    NotAsked,
    #[error("this sign-in step needs another Telegram device")]
    Unsupported,
    #[error("answer is empty or too long")]
    Value,
    #[error("no vault is open")]
    NoVault,
    #[error("name is empty or too long")]
    Name,
    #[error("a folder cannot move into itself")]
    MoveIntoItself,
    #[error("nothing selected")]
    NoSelection,
    #[error("TDLib has no usable connection")]
    Offline,
    #[error("dropped items out of range (1-1000)")]
    DroppedItems,
    #[error("system Downloads folder not found")]
    NoDownloads,
    #[error("no channel saved in the profile")]
    NoSavedChannel,
    #[error("channel has other messages and no vault bootstrap")]
    NoVaultInChannel,
    #[error("channel announces more than one vault")]
    ManyVaults,
    #[error("TDLib still catching up with updates after the wait limit")]
    StillSyncing,
    #[error("interrupted: another vault was opened")]
    VaultChanged,
    #[error("archive title empty or longer than 128 characters")]
    ArchiveTitle,
    #[error("channel description longer than 255 characters")]
    ArchiveDescription,
    #[error("archive password must contain at least 12 characters")]
    ArchivePassword,
    #[error("a valid recovery key must be saved before creating an encrypted archive")]
    ArchiveRecoveryKey,
    #[error("the archive unlock credential is empty or too long")]
    ArchiveUnlockValue,
    #[error("channel is not empty")]
    ChannelNotEmpty,
    #[error("channel already holds a vault")]
    ChannelHasArchive,
    #[error("bootstrap publication not yet confirmed by Telegram")]
    PublicationPending,
}

impl Command {
    /// Short, non-sensitive name for status lines and progress.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Answer { .. } => "answer",
            Self::Start { .. } => "start",
            Self::CreateArchive { .. } => "create_archive",
            Self::InitializeChannel { .. } => "initialize_channel",
            Self::ListChannels { .. } => "list_channels",
            Self::SelectChannel { .. } => "select_channel",
            Self::OpenVault => "open_vault",
            Self::AdoptVault { .. } => "adopt_vault",
            Self::RealignVault { .. } => "realign_vault",
            Self::LeftOut => "left_out",
            Self::ApplyLeftOut { .. } => "apply_left_out",
            Self::UnlockArchive { .. } => "unlock_archive",
            Self::ChangeArchivePassword { .. } => "change_archive_password",
            Self::VaultStatus => "vault_status",
            Self::Transfers => "transfers",
            Self::RetryOperation { .. } => "retry_operation",
            Self::CancelOperation { .. } => "cancel_operation",
            Self::DrainUploads => "drain_uploads",
            Self::ImportFolder { .. } => "import_folder",
            Self::ImportPaths { .. } => "import_paths",
            Self::UploadVersion { .. } => "upload_version",
            Self::SyncStep { .. } => "sync_step",
            Self::SyncStop { .. } => "sync_stop",
            Self::CacheUsage => "cache_usage",
            Self::FreeSpace => "free_space",
            Self::DownloadFile { .. } => "download_file",
            Self::QueueDownloads { .. } => "queue_downloads",
            Self::DownloadVersion { .. } => "download_version",
            Self::OpenStream { .. } => "open_stream",
            Self::OpenPictures { .. } => "open_pictures",
            Self::CloseStream { .. } => "close_stream",
            Self::CancelDownload { .. } => "cancel_download",
            Self::CreateFolder { .. } => "create_folder",
            Self::Rename { .. } => "rename",
            Self::RestoreVersion { .. } => "restore_version",
            Self::Move { .. } => "move",
            Self::Trash { .. } => "trash",
            Self::Purge { .. } => "purge",
            Self::Restore { .. } => "restore",
            Self::OpenFile { .. } => "open_file",
            Self::ExportVault { .. } => "export_vault",
            Self::CreateCheckpoint => "create_checkpoint",
            Self::AutoCheckpoint { .. } => "auto_checkpoint",
            Self::CheckpointStatus => "checkpoint_status",
            Self::VerifyRestore => "verify_restore",
            Self::CheckCatalog => "check_catalog",
            Self::StorageSpace => "storage_space",
            Self::StartCheck { .. } => "start_check",
            Self::StopCheck => "stop_check",
            Self::CheckStatus => "check_status",
            Self::AutoCheck { .. } => "auto_check",
            Self::Reconcile { .. } => "reconcile",
            Self::Close => "close",
            Self::Logout => "logout",
        }
    }

    /// Checks done before a command is queued; nothing remote happens here.
    pub fn validate(&self) -> Result<(), CommandError> {
        match self {
            Self::Answer { value, .. } if value.trim().is_empty() || value.len() > 256 => {
                Err(CommandError::Value)
            }
            Self::ListChannels { limit, .. } if *limit == 0 || *limit > MAX_CHANNEL_PAGE => {
                Err(CommandError::Page)
            }
            Self::Start {
                chat_id: Some(chat_id),
            }
            | Self::InitializeChannel { chat_id }
                if *chat_id >= 0 =>
            {
                Err(CommandError::Channel)
            }
            Self::CreateArchive { title, .. }
                if title.trim().is_empty() || title.trim().chars().count() > MAX_TITLE =>
            {
                Err(CommandError::ArchiveTitle)
            }
            Self::CreateArchive {
                description: Some(description),
                ..
            } if description.trim().chars().count() > MAX_DESCRIPTION => {
                Err(CommandError::ArchiveDescription)
            }
            Self::CreateArchive {
                encryption: Some(encryption),
                ..
            } => encryption.validate(),
            Self::SelectChannel { chat_id, vault_id } if *chat_id >= 0 || vault_id.is_nil() => {
                Err(CommandError::Channel)
            }
            Self::AdoptVault {
                confirm_chat_id,
                genesis_hash,
            } if *confirm_chat_id >= 0 || genesis_hash.trim().is_empty() => {
                Err(CommandError::Confirmation)
            }
            Self::UnlockArchive {
                confirm_chat_id,
                genesis_hash,
                ..
            } if *confirm_chat_id >= 0
                || genesis_hash.parse::<gramvault_domain::Hash256>().is_err() =>
            {
                Err(CommandError::Confirmation)
            }
            Self::UnlockArchive { value, .. }
                if value.expose_secret().trim().is_empty()
                    || value.expose_secret().len() > 4096 =>
            {
                Err(CommandError::ArchiveUnlockValue)
            }
            Self::ChangeArchivePassword {
                confirm_vault_id,
                password,
            } => {
                if confirm_vault_id.is_nil() {
                    return Err(CommandError::Confirmation);
                }
                validate_archive_password(password)
            }
            Self::SyncStep { block, .. } if block.sources().any(|path| !path.is_absolute()) => {
                Err(CommandError::RelativePath)
            }
            Self::SyncStep { block, .. }
                if block.entries.len() > crate::sync::MAX_BLOCK_ENTRIES
                    || block.watch.len() > crate::sync::MAX_WATCHED =>
            {
                Err(CommandError::DroppedItems)
            }
            Self::SyncStop { operations, .. } if operations.len() > crate::sync::MAX_WATCHED => {
                Err(CommandError::DroppedItems)
            }
            Self::ImportFolder { source: path, .. }
            | Self::UploadVersion { source: path, .. }
            | Self::ExportVault { destination: path }
                if !path.is_absolute() =>
            {
                Err(CommandError::RelativePath)
            }
            Self::Reconcile { copy_checks } if *copy_checks > MAX_COPY_CHECKS => {
                Err(CommandError::CopyChecks)
            }
            Self::AutoCheck { days } if *days > MAX_CHECK_DAYS => Err(CommandError::CheckEvery),
            Self::AutoCheckpoint { every, .. } if *every > MAX_CHECKPOINT_EVERY => {
                Err(CommandError::CheckpointEvery)
            }
            Self::Move {
                node,
                nodes,
                parent,
            } if node.as_ref() == Some(parent) || nodes.contains(parent) => {
                Err(CommandError::MoveIntoItself)
            }
            Self::Move { node, nodes, .. }
            | Self::Trash { node, nodes }
            | Self::Restore { node, nodes }
                if node.is_none() && nodes.is_empty() =>
            {
                Err(CommandError::NoSelection)
            }
            Self::ImportPaths { paths, .. }
                if paths.is_empty() || paths.len() > crate::vault::MAX_DROPPED =>
            {
                Err(CommandError::DroppedItems)
            }
            Self::ImportPaths { paths, .. } if paths.iter().any(|path| !path.is_absolute()) => {
                Err(CommandError::RelativePath)
            }
            Self::QueueDownloads { nodes, .. }
                if nodes.is_empty()
                    || nodes.len() > gramvault_catalog::downloads::MAX_DOWNLOAD_BATCH =>
            {
                Err(CommandError::NotAsked)
            }
            Self::QueueDownloads {
                destination: Some(path),
                ..
            }
            | Self::DownloadFile {
                destination: Some(path),
                ..
            }
            | Self::DownloadVersion {
                destination: Some(path),
                ..
            }
            | Self::OpenFile {
                destination: Some(path),
                ..
            } if !path.is_absolute() => Err(CommandError::RelativePath),
            Self::OpenPictures { files, .. }
                if files.is_empty() || files.len() > crate::previews::MAX_ASKED =>
            {
                Err(CommandError::NoSelection)
            }
            Self::ApplyLeftOut { operations, .. }
                if operations.is_empty() || operations.len() > 1000 =>
            {
                Err(CommandError::NoSelection)
            }
            Self::DownloadVersion { label, .. }
                if label.trim().is_empty() || label.len() > MAX_VERSION_LABEL =>
            {
                Err(CommandError::Name)
            }
            Self::CreateFolder { name, .. } | Self::Rename { name, .. }
                if name.trim().is_empty() || name.len() > 1024 =>
            {
                Err(CommandError::Name)
            }
            _ => Ok(()),
        }
    }

    /// Commands that talk to Telegram. Status, close and logout stay available
    /// offline; logout is completed by TDLib when the network returns.
    pub fn needs_connection(&self) -> bool {
        !matches!(
            self,
            Self::Answer { .. }
                | Self::VaultStatus
                | Self::Transfers
                | Self::LeftOut
                | Self::QueueDownloads { .. }
                | Self::DownloadVersion { .. }
                | Self::CancelDownload { .. }
                | Self::CloseStream { .. }
                | Self::AutoCheckpoint { .. }
                | Self::CheckpointStatus
                | Self::CheckCatalog
                | Self::StorageSpace
                | Self::StopCheck
                | Self::CheckStatus
                | Self::AutoCheck { .. }
                | Self::CancelOperation { .. }
                | Self::Close
                | Self::Logout
                // These wait for the connection themselves (see `connected`):
                // right after launch TDLib is often still connecting.
                | Self::Start { .. }
                | Self::CreateArchive { .. }
                | Self::InitializeChannel { .. }
                | Self::ListChannels { .. }
        )
    }

    /// Commands that change the channel or the catalog; the explorer reloads
    /// its view after they finish.
    pub fn changes_catalog(&self) -> bool {
        // A step that only asks how a sync is doing changes nothing.
        if let Self::SyncStep { block, .. } = self {
            return !block.entries.is_empty();
        }
        matches!(
            self,
            Self::Start { .. }
                | Self::RetryOperation { .. }
                | Self::CancelOperation { .. }
                | Self::CreateArchive { .. }
                | Self::InitializeChannel { .. }
                | Self::OpenVault
                | Self::AdoptVault { .. }
                | Self::RealignVault { .. }
                | Self::ApplyLeftOut { .. }
                | Self::UnlockArchive { .. }
                | Self::DrainUploads
                | Self::ImportFolder { .. }
                | Self::ImportPaths { .. }
                | Self::UploadVersion { .. }
                | Self::SyncStop { .. }
                | Self::CreateFolder { .. }
                | Self::Rename { .. }
                | Self::RestoreVersion { .. }
                | Self::Move { .. }
                | Self::Trash { .. }
                | Self::Purge { .. }
                | Self::Restore { .. }
                | Self::CreateCheckpoint
                | Self::Reconcile { .. }
        )
    }
}

/// TDLib has no usable connection: requests would only wait.
pub fn offline(connection: crate::session::Connection) -> bool {
    use crate::session::Connection;
    matches!(
        connection,
        Connection::WaitingForNetwork | Connection::Connecting
    )
}

/// Maps an answer onto the challenge it was typed for.
pub fn auth_input(
    current: Challenge,
    generation: u64,
    value: String,
) -> Result<AuthInput, CommandError> {
    if generation != current.generation {
        return Err(CommandError::StaleChallenge);
    }
    let value = value.trim().to_owned();
    Ok(match current.kind {
        AuthKind::Phone => AuthInput::Phone(value),
        AuthKind::Code => AuthInput::Code(value),
        AuthKind::Password => AuthInput::Password(value),
        AuthKind::EmailAddress => AuthInput::EmailAddress(value),
        AuthKind::EmailCode => AuthInput::EmailCode(value),
        AuthKind::OtherDeviceConfirmation
        | AuthKind::PremiumPurchase
        | AuthKind::Registration
        | AuthKind::Unsupported => return Err(CommandError::Unsupported),
        _ => return Err(CommandError::NotAsked),
    })
}

/// What the frontend shows. It holds no secret, no channel title and no path.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    /// Authentication state, e.g. `Phone`, `Code`, `Ready`, `Closed`.
    pub state: String,
    pub generation: u64,
    pub code_delivery: Option<String>,
    pub account_verified: bool,
    pub selection: Option<SelectedChannel>,
    /// The channel saved in the profile, offered as the default choice.
    pub saved_selection: Option<SelectedChannel>,
    pub write_authorized: bool,
    pub vault_open: bool,
    pub vault_encrypted: bool,
    /// Label of the command being executed, if any.
    pub busy: Option<&'static str>,
    /// A checkpoint asked for is being published; other commands go on.
    pub checkpointing: bool,
    /// The archive check going on (#124).
    pub check: Option<CheckState>,
    /// TDLib connection: `Ready`, `Updating`, `Connecting`, `WaitingForNetwork`.
    pub connection: String,
    /// The signed-in Telegram account, for the File Explorer folders (#52).
    /// Never sent to the window.
    #[serde(skip)]
    pub account_id: Option<i64>,
    /// Local intentions not yet confirmed on the channel (open vault only).
    /// They are not part of the confirmed catalog until their event lands.
    pub pending_operations: Option<u64>,
    pub pending_downloads: Option<u64>,
    /// Trash or restore jobs interrupted before the end (open vault only).
    pub interrupted_jobs: Option<u64>,
    /// The open copy lost a fork and must realign (STORAGE-03): its
    /// operations still queued, by kind. None otherwise.
    pub fork: Option<crate::vault::ForkQueue>,
    /// Label of a download or open running in the background, if any: other
    /// commands are accepted meanwhile.
    pub task: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SelectedChannel {
    pub chat_id: i64,
    pub vault_id: Uuid,
}

impl Snapshot {
    fn of(
        live: &LiveSession,
        challenge: Challenge,
        vault: Option<&LiveVault>,
        busy: Option<&'static str>,
        work: Work,
        task: Option<&'static str>,
    ) -> Self {
        let session = live.session();
        let channel = |selection: crate::session::Selection| SelectedChannel {
            chat_id: selection.chat_id,
            vault_id: selection.vault_id,
        };
        Self {
            state: format!("{:?}", challenge.kind),
            generation: challenge.generation,
            code_delivery: session
                .auth()
                .code_delivery()
                .map(|delivery| format!("{delivery:?}")),
            account_verified: session.account_id().is_some(),
            selection: session.selected_channel().map(channel),
            saved_selection: live.saved_selection().map(channel),
            write_authorized: session.destination().is_ok(),
            vault_open: vault.is_some(),
            vault_encrypted: vault.is_some_and(LiveVault::encrypted),
            busy,
            checkpointing: false,
            check: None,
            connection: format!("{:?}", session.connection()),
            account_id: session.account_id(),
            pending_operations: work.operations,
            pending_downloads: work.downloads,
            interrupted_jobs: work.jobs,
            fork: work.fork,
            task,
        }
    }

    /// The final state published when the loop has ended.
    pub fn closed() -> Self {
        Self {
            state: "Closed".into(),
            generation: 0,
            code_delivery: None,
            account_verified: false,
            selection: None,
            saved_selection: None,
            write_authorized: false,
            vault_open: false,
            vault_encrypted: false,
            busy: None,
            checkpointing: false,
            check: None,
            connection: "Unknown".into(),
            account_id: None,
            pending_operations: None,
            pending_downloads: None,
            interrupted_jobs: None,
            fork: None,
            task: None,
        }
    }
}

/// Receives the driver's output, in order.
pub trait DriverSink<I> {
    fn state(&mut self, snapshot: &Snapshot);
    /// The command `id` finished. `Ok` carries a report without secrets.
    fn finished(&mut self, id: I, label: &'static str, outcome: Result<Value, UserError>);
    /// The open catalog changed (after `finished`): views must reload.
    fn catalog_changed(&mut self) {}
    /// Work started by the driver itself (completing pending uploads).
    fn background(&mut self, _label: &'static str, _outcome: Result<Value, UserError>) {}
    /// File content requested from outside the window (the File Explorer
    /// folder, #52), served by the driver with the session. None without it.
    fn mirror(&self) -> Option<crate::mirror::Hydrations> {
        None
    }
    /// Where the file open for the window's player is offered (#117).
    fn player(&self) -> Option<Player> {
        None
    }
    /// Where the window takes the small pictures (#121).
    fn pictures(&self) -> Option<crate::previews::Pictures> {
        None
    }
    /// STORAGE-03: a realignment is about to rebuild and replace the catalog
    /// of `vault` (Some), or is over (None). A window that keeps the catalog
    /// open lets it go meanwhile: Windows renames no open file.
    fn rebuilding(&mut self, _vault: Option<Uuid>) {}
}

/// Work left in the open vault: queued operations and interrupted jobs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Work {
    operations: Option<u64>,
    jobs: Option<u64>,
    downloads: Option<u64>,
    /// The open copy lost a fork (STORAGE-03): its queued operations.
    fork: Option<crate::vault::ForkQueue>,
}

impl Work {
    async fn of(vault: Option<&LiveVault>) -> Self {
        let Some(open) = vault else {
            return Self::default();
        };
        Self {
            operations: open.pending_operations().await.ok(),
            downloads: open.pending_downloads().await.ok(),
            jobs: open
                .resumable_jobs()
                .await
                .ok()
                .map(|jobs| jobs.len() as u64),
            fork: open.fork_queue().await.ok().flatten(),
        }
    }

    /// Total for the background decision; `None` without an open vault.
    pub(crate) fn total(self) -> Option<u64> {
        match (self.operations, self.jobs) {
            (None, None) => None,
            (operations, jobs) => Some(operations.unwrap_or(0) + jobs.unwrap_or(0)),
        }
    }
}

/// TDLib's own files are temporary sources: while idle the driver keeps them
/// below this size (files used in the last hour are always kept).
pub const TDLIB_CACHE_TARGET: u64 = 256 * 1024 * 1024;
/// How often an idle driver applies that limit.
const TRIM_EVERY: Duration = Duration::from_secs(10 * 60);

/// Label of the report listing queued operations that failed.
pub const QUEUE_FAILED: &str = "queue_failed";

/// Pause of the queue after the session revoked the write authority.
const STOP_PAUSE: Duration = Duration::from_secs(2);

/// Label of the automatic completion of pending operations.
pub const BACKGROUND_DRAIN: &str = "background_drain";
/// Label of the channel check run once after an archive opens.
pub const STARTUP_CHECK: &str = "startup_check";
/// Label of the channel check run again after the connection came back.
pub const RECONNECT_CHECK: &str = "reconnect_check";
/// Label of the light channel read after another PC wrote to the channel,
/// or after a while with nothing heard (STORAGE-02).
pub const CHANNEL_RECHECK: &str = "channel_recheck";
/// Remote copies verified by the startup and reconnect checks: none, so the
/// archive opens at once; [`CopySweep`] reads them right after.
const STARTUP_COPY_CHECKS: u64 = 0;
/// Remote copies read by one step of the sweep (a getMessage each), between
/// two looks at the commands: small, so a command waits at most a moment.
const SWEEP_BATCH: u64 = 10;
/// How often an idle driver looks for copies still to check, once a sweep
/// has finished (files uploaded elsewhere arrive with unknown copies).
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Reads every remote copy whose availability is unknown, a few at a time,
/// when nothing else runs: after a rebuild from the channel all of them are,
/// and the explorer shows them as "to check" until read.
#[derive(Debug, Default)]
pub(crate) struct CopySweep {
    last: Option<Instant>,
    /// Copies still unknown after the last step, while they keep decreasing.
    remaining: Option<u64>,
}

impl CopySweep {
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.remaining.is_some_and(|left| left > 0)
            || self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= SWEEP_EVERY)
    }

    /// Records a step. A step that leaves as many unknown copies as before
    /// (network trouble, a copy that keeps failing) ends the sweep until the
    /// next look, instead of reading the same copies every second.
    pub(crate) fn record(&mut self, now: Instant, unknown: Option<u64>) {
        let progressing = match (unknown, self.remaining) {
            (Some(left), Some(before)) => left < before,
            (Some(left), None) => left > 0,
            (None, _) => false,
        };
        self.last = Some(now);
        self.remaining = if progressing { unknown } else { None };
    }
}
/// Shortest time between two checks after a reconnection: a flaky Wi-Fi
/// must not turn into a check every few seconds.
const RECHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Wait after the last message from another PC before reading the channel:
/// a burst of changes is read once.
const ACTIVITY_SETTLE: Duration = Duration::from_secs(2);
/// A channel read when nothing was heard for this long: the safety net for
/// a message whose update never arrived (STORAGE-02).
const IDLE_RECHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Which channel check is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckKind {
    /// Once after an archive opens.
    Startup,
    /// After the connection was lost and came back.
    Reconnect,
    /// A message from another PC reached the channel.
    Activity,
    /// Nothing heard for [`IDLE_RECHECK_EVERY`].
    Idle,
}

impl CheckKind {
    fn label(self) -> &'static str {
        match self {
            Self::Startup => STARTUP_CHECK,
            Self::Reconnect => RECONNECT_CHECK,
            Self::Activity | Self::Idle => CHANNEL_RECHECK,
        }
    }

    /// A light recheck waits while a file is being sent: it would read the
    /// uncertain send back to verify it, which holds the driver for minutes
    /// and reports the channel unreachable when that read stalls. The
    /// scheduler resolves sends on its own.
    fn waits_for(self, transfer: Option<TransferProgress>) -> bool {
        matches!(self, Self::Activity | Self::Idle)
            && transfer.is_some_and(|transfer| transfer.direction == Direction::Upload)
    }

    /// Startup and reconnect checks also start the sweep of remote copies;
    /// the light rechecks only read the new history.
    fn sweeps_copies(self) -> bool {
        matches!(self, Self::Startup | Self::Reconnect)
    }
}

/// When the driver checks the channel: once after an archive opens; again
/// after the connection was lost and came back (what happened on the
/// channel while offline is not known from updates alone), at most every
/// [`RECHECK_EVERY`]; shortly after another PC wrote to the channel; and
/// every [`IDLE_RECHECK_EVERY`] without a check (STORAGE-02).
#[derive(Debug, Default)]
pub(crate) struct ChannelCheck {
    checked: Option<gramvault_domain::VaultId>,
    lost: bool,
    last: Option<Instant>,
    /// The latest message from another PC not read yet.
    activity: Option<Instant>,
}

impl ChannelCheck {
    /// Remembers a lost connection once the open archive has been checked.
    pub(crate) fn observe(&mut self, connection: crate::session::Connection) {
        if self.checked.is_some() && offline(connection) {
            self.lost = true;
        }
    }

    /// Remembers a message from another PC; before the first check of an
    /// archive the startup check reads it anyway.
    pub(crate) fn activity(&mut self, now: Instant) {
        if self.checked.is_some() {
            self.activity = Some(now);
        }
    }

    pub(crate) fn due(&self, vault: gramvault_domain::VaultId, now: Instant) -> Option<CheckKind> {
        if self.checked != Some(vault) {
            return Some(CheckKind::Startup);
        }
        let since = |at: Instant| now.saturating_duration_since(at);
        if self.lost && self.last.is_none_or(|last| since(last) >= RECHECK_EVERY) {
            return Some(CheckKind::Reconnect);
        }
        if self.activity.is_some_and(|at| since(at) >= ACTIVITY_SETTLE) {
            return Some(CheckKind::Activity);
        }
        self.last
            .is_some_and(|last| since(last) >= IDLE_RECHECK_EVERY)
            .then_some(CheckKind::Idle)
    }

    pub(crate) fn done(&mut self, vault: gramvault_domain::VaultId, now: Instant) {
        self.checked = Some(vault);
        self.lost = false;
        self.last = Some(now);
        self.activity = None;
    }
}

/// Whether a light recheck found something the user did not know yet: changes
/// applied, lost access, or a read-only state that differs from the one
/// `known` from the previous check. Copies already known missing or a block
/// already shown are not repeated every few minutes.
pub(crate) fn recheck_worth_showing(report: &Value, known: &Value) -> bool {
    report["read_only"] != *known
        || report["access"]
            .as_str()
            .is_some_and(|access| access != "Ok")
        || report["replay_applied"].as_u64().unwrap_or(0) > 0
}

/// Label of the end of an archive check (#124).
pub const ARCHIVE_CHECK: &str = "archive_check_done";
/// Longest time between two automatic checks.
const MAX_CHECK_DAYS: u32 = 366;
/// How often the driver looks whether an automatic check is due.
const CHECK_LOOK_EVERY: Duration = Duration::from_secs(60);
/// Wait after an automatic check that could not be made.
const CHECK_RETRY: Duration = Duration::from_secs(15 * 60);
/// Wait after the user stopped a check, whoever began it.
const CHECK_STOPPED: Duration = Duration::from_secs(24 * 3600);
/// Refusals in a row that end a check: one may come from a connection that is
/// just changing.
const CHECK_REFUSED: u32 = 3;
/// Between two steps of a check that has more to do at once.
const CHECK_POLL: Duration = Duration::from_millis(50);

/// Why a check is not going on now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckPause {
    /// No connection, or the archive's channel cannot be read now.
    Network,
    /// The user's own transfers go first.
    Transfers,
}

/// The archive check going on, as the window shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CheckState {
    pub scope: CheckScope,
    /// Started by the driver.
    pub automatic: bool,
    pub stage: CheckStage,
    pub done: u64,
    pub total: u64,
    pub paused: Option<CheckPause>,
}

struct Checking {
    job: ArchiveCheck,
    work: PathBuf,
    automatic: bool,
    paused: Option<CheckPause>,
    /// Its last step has more to do at once.
    busy: bool,
    refused: u32,
    /// Bytes here of the document being read; they stay while it waits.
    reading: u64,
}

impl Checking {
    fn state(&self, live: &LiveSession) -> CheckState {
        let progress = self.job.progress();
        let waiting = if self.paused.is_some() {
            self.reading
        } else {
            0
        };
        CheckState {
            scope: self.job.scope(),
            automatic: self.automatic,
            stage: progress.stage,
            done: (progress.done + live.aside_done().max(waiting)).min(progress.total),
            total: progress.total,
            paused: self.paused,
        }
    }

    fn new(job: ArchiveCheck, work: PathBuf, automatic: bool) -> Self {
        Self {
            job,
            work,
            automatic,
            paused: None,
            busy: true,
            refused: 0,
            reading: 0,
        }
    }

    async fn end(self, live: &mut LiveSession, open: Option<&LiveVault>) {
        if let Some(open) = open {
            open.stop_check_download(live, false).await;
        }
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

/// Automatic quick checks (#124): off until the window sends its setting. One
/// overdue runs at the first quiet moment, so nothing is lost while closed.
#[derive(Debug, Default)]
pub(crate) struct AutoCheck {
    days: u32,
    not_before: Option<Instant>,
}

impl AutoCheck {
    pub(crate) fn set(&mut self, days: u32) {
        *self = Self {
            days,
            not_before: None,
        };
    }

    pub(crate) fn due_to_look(&self, now: Instant) -> bool {
        self.days > 0 && self.not_before.is_none_or(|at| now >= at)
    }

    pub(crate) fn looked(&mut self, now: Instant) {
        self.not_before = Some(now + CHECK_LOOK_EVERY);
    }

    pub(crate) fn failed(&mut self, now: Instant) {
        self.not_before = Some(now + CHECK_RETRY);
    }

    pub(crate) fn stopped(&mut self, now: Instant) {
        self.not_before = Some(now + CHECK_STOPPED);
    }

    /// Whether the check that ended at `last` is old enough at `now`, both in
    /// Unix seconds. One in the future comes from a clock set back.
    pub(crate) fn wanted(&self, last: Option<i64>, now: i64) -> bool {
        last.is_none_or(|last| last > now || now - last >= i64::from(self.days) * 86_400)
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Label of a checkpoint the driver created by itself.
pub const AUTO_CHECKPOINT: &str = "auto_checkpoint_done";
/// Label of a cleanup of superseded checkpoints the driver ran (#65).
pub const CHECKPOINTS_PRUNED: &str = "checkpoints_pruned";
/// How often the driver looks whether a checkpoint is due.
const CHECKPOINT_LOOK_EVERY: Duration = Duration::from_secs(60);
/// Wait after a failed automatic checkpoint.
const CHECKPOINT_RETRY: Duration = Duration::from_secs(15 * 60);

/// Automatic checkpoints (#27): one every `every` confirmed changes since the
/// newest complete checkpoint. Off until the window sends its setting, so a
/// user who turned them off never gets one at startup.
#[derive(Debug, Default)]
pub(crate) struct AutoCheckpoint {
    every: Option<u64>,
    looked: Option<Instant>,
    retry_after: Option<Instant>,
    /// STORAGE-03: a realignment just read many changes again; one
    /// checkpoint comes sooner than `every`, so the next rebuild starts
    /// from it.
    soon: bool,
    /// #65: delete superseded checkpoints after each new one (Settings).
    prune: bool,
    /// A cleanup is waiting for a quiet moment.
    prune_due: bool,
    prune_retry_after: Option<Instant>,
}

/// Changes since the newest checkpoint after which a realignment asks for a
/// checkpoint at once.
pub(crate) const CHECKPOINT_AFTER_REALIGN: u64 = 100;

/// Checkpoint bytes worth one change of replay (#65): about 0.4 MB/s of
/// download times 0.1 s to fetch and apply one change after the parallel
/// replay (GV-26).
pub const CHECKPOINT_BYTES_PER_CHANGE: u64 = 40_000;

/// The balanced frequency for a checkpoint of `estimated_bytes` (#65): a new
/// checkpoint once replaying the changes since the last one would cost
/// about as much as downloading it, so a restore stays within about twice
/// the checkpoint download. The setting in Settings is the minimum; this
/// only raises it for large archives.
pub fn balanced_checkpoint_every(estimated_bytes: u64) -> u64 {
    estimated_bytes
        .div_ceil(CHECKPOINT_BYTES_PER_CHANGE)
        .min(MAX_CHECKPOINT_EVERY)
}

impl AutoCheckpoint {
    pub(crate) fn set(&mut self, every: u64) {
        self.every = (every > 0).then_some(every);
        self.looked = None;
        self.retry_after = None;
    }

    /// After a realignment: a checkpoint at the first quiet moment, if
    /// automatic checkpoints are on and enough changes are not covered.
    pub(crate) fn after_realign(&mut self) {
        self.soon = true;
        self.looked = None;
    }

    /// Whether `since` changes call for a checkpoint now, with `every` the
    /// frequency in use. The request after a realignment stays until a
    /// checkpoint is made, or goes when few changes are left to cover.
    pub(crate) fn wanted(&mut self, since: u64, every: u64) -> bool {
        if since < CHECKPOINT_AFTER_REALIGN {
            self.soon = false;
        }
        since >= every || self.soon
    }

    pub(crate) fn created(&mut self) {
        self.soon = false;
        self.prune_due = self.prune;
    }

    /// Turning the cleanup on asks for one at once, for the checkpoints
    /// already superseded; turning it off drops a waiting one.
    pub(crate) fn set_prune(&mut self, on: bool) {
        self.prune_due = on && (self.prune_due || !self.prune);
        self.prune = on;
        self.prune_retry_after = None;
    }

    /// Whether a cleanup should run now: on, asked for, not waiting after a
    /// failure.
    pub(crate) fn prune_wanted(&self, now: Instant) -> bool {
        self.prune && self.prune_due && self.prune_retry_after.is_none_or(|at| now >= at)
    }

    /// A cleanup ran: done, or tried again after `CHECKPOINT_RETRY`.
    pub(crate) fn pruned(&mut self, ok: bool, now: Instant) {
        if ok {
            self.prune_due = false;
            self.prune_retry_after = None;
        } else {
            self.prune_retry_after = Some(now + CHECKPOINT_RETRY);
        }
    }

    /// The frequency to check against now, if it is time to look: on, not
    /// looked at in the last minute, not waiting after a failure.
    pub(crate) fn due_to_look(&self, now: Instant) -> Option<u64> {
        let every = self.every?;
        if self.retry_after.is_some_and(|at| now < at)
            || self
                .looked
                .is_some_and(|at| now.saturating_duration_since(at) < CHECKPOINT_LOOK_EVERY)
        {
            return None;
        }
        Some(every)
    }

    pub(crate) fn looked(&mut self, now: Instant) {
        self.looked = Some(now);
    }

    pub(crate) fn failed(&mut self, now: Instant) {
        self.retry_after = Some(now + CHECKPOINT_RETRY);
    }
}

/// Whether a check found something the user should see. A check after a
/// reconnection that found everything in order stays silent.
pub(crate) fn check_found_something(report: &Value) -> bool {
    let count = |key: &str| report[key].as_u64().unwrap_or(0);
    !report["read_only"].is_null()
        || report["access"]
            .as_str()
            .is_some_and(|access| access != "Ok")
        || count("copies_missing") > 0
        || count("copies_inaccessible") > 0
        || count("still_ambiguous") > 0
        || count("unresolved_events") > 0
        || count("replay_applied") > 0
}
/// First wait between automatic attempts; doubled after each failure.
const BACKGROUND_INTERVAL: Duration = Duration::from_secs(60);
const BACKGROUND_MAX: Duration = Duration::from_secs(15 * 60);

/// When the driver completes pending operations on its own: vault open,
/// something pending, a usable connection, and the backoff elapsed. A
/// failure doubles the wait so a broken channel is not hammered.
#[derive(Debug, Default)]
pub(crate) struct Background {
    last: Option<Instant>,
    failures: u32,
}

impl Background {
    /// No wait while steps succeed; after a failure one minute, doubling up
    /// to fifteen.
    pub(crate) fn wait(&self) -> Duration {
        match self.failures {
            0 => Duration::ZERO,
            failures => BACKGROUND_INTERVAL
                .saturating_mul(1 << (failures - 1).min(8))
                .min(BACKGROUND_MAX),
        }
    }

    pub(crate) fn due(
        &self,
        pending: Option<u64>,
        connection: crate::session::Connection,
        now: Instant,
    ) -> bool {
        pending.is_some_and(|count| count > 0)
            && !offline(connection)
            && self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= self.wait())
    }

    pub(crate) fn record(&mut self, at: Instant, ok: bool) {
        self.last = Some(at);
        self.failures = if ok { 0 } else { self.failures + 1 };
    }
}

/// How the session should end once the loop returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Close,
    Logout,
    /// TDLib closed by itself (e.g. the session was terminated elsewhere).
    Closed,
}

/// The nodes an edit applies to: `node`, the selected `nodes`, or both,
/// each once and in order.
fn selection(node: Option<NodeId>, nodes: Vec<NodeId>) -> Result<Vec<NodeId>, UserError> {
    let mut seen = std::collections::HashSet::new();
    let all: Vec<NodeId> = node
        .into_iter()
        .chain(nodes)
        .filter(|id| seen.insert(*id))
        .collect();
    if all.is_empty() {
        return Err(CommandError::NoSelection.into());
    }
    Ok(all)
}

/// Refused reauthorizations in a row, some seconds apart and with the
/// connection there, after which the player is closed.
const REFUSALS_TO_STOP: u32 = 3;

/// Between two looks at what a player left when the app was stopped.
const TIDY_EVERY: Duration = Duration::from_secs(60);

/// The file open in the window's player (#117), and where it is offered.
struct Watching {
    player: Player,
    open: Option<OpenStream>,
}

impl Watching {
    async fn close(&mut self, live: &mut LiveSession) {
        self.player.withdraw();
        if let Some(open) = self.open.take() {
            open.close(live).await;
        }
    }
}

/// What goes on beside the commands and ends with the archive.
struct Beside {
    /// The archive check going on, a short step at a time.
    checking: Option<Checking>,
    /// Chat and message of deletions heard of and not looked into yet.
    gone: Vec<(i64, i64)>,
    watching: Watching,
}

struct Publishing<I> {
    job: CheckpointJob,
    /// Not before this: an unconfirmed send is looked for now and then.
    resume_at: Instant,
    /// Since when no step can be taken (connection, write authority).
    blocked_since: Option<Instant>,
    /// The commands that asked for it; none for an automatic one.
    waiters: Vec<I>,
}

/// How long a checkpoint asked for may stay unable to take a step.
const STEP_LIMIT: Duration = Duration::from_secs(120);

fn overdue(blocked_since: Option<Instant>, now: Instant) -> bool {
    blocked_since.is_some_and(|since| now.saturating_duration_since(since) >= STEP_LIMIT)
}

impl<I> Publishing<I> {
    fn kept_waiting(&self, now: Instant) -> bool {
        !self.waiters.is_empty() && overdue(self.blocked_since, now)
    }

    fn answer(&mut self, sink: &mut dyn DriverSink<I>, outcome: Result<Value, UserError>) {
        for id in self.waiters.drain(..) {
            sink.finished(id, "create_checkpoint", outcome.clone());
        }
    }
}

fn asked_for<I>(publishing: &Option<Publishing<I>>) -> bool {
    publishing
        .as_ref()
        .is_some_and(|current| !current.waiters.is_empty())
}

/// The pause between two looks for a checkpoint document not yet confirmed.
const CONFIRM_INTERVAL: Duration = Duration::from_secs(2);

/// The next command, or None when the periodic work is due. The deadline
/// stays where it is while commands arrive (a shorter `tick` only brings it
/// closer), so a caller asking often cannot keep the queue from moving.
async fn next_command<T>(
    due: &mut Option<tokio::time::Instant>,
    tick: Duration,
    commands: &mut mpsc::Receiver<T>,
) -> Option<Option<T>> {
    let now = tokio::time::Instant::now();
    let deadline = due.map_or(now + tick, |at| at.min(now + tick));
    *due = Some(deadline);
    // Checked first: a command already waiting would win over the timeout.
    if now < deadline
        && let Ok(next) = tokio::time::timeout_at(deadline, commands.recv()).await
    {
        return Some(next);
    }
    // The next deadline is counted from after the work.
    *due = None;
    None
}

/// Runs the session until a `Close`/`Logout` command, the end of the queue
/// or TDLib closing. The open vault is closed before returning, so the caller
/// only has to close or log out the session according to [`Exit`].
pub async fn run<I>(
    live: &mut LiveSession,
    data_root: &Path,
    commands: &mut mpsc::Receiver<(I, Command)>,
    sink: &mut dyn DriverSink<I>,
) -> Result<Exit, LiveError> {
    let mut vault: Option<LiveVault> = None;
    let mut publishing = None;
    let mut beside = Beside {
        checking: None,
        gone: Vec::new(),
        watching: Watching {
            player: sink.player().unwrap_or_default(),
            open: None,
        },
    };
    let exit = drive(
        live,
        data_root,
        commands,
        sink,
        &mut vault,
        &mut publishing,
        &mut beside,
    )
    .await;
    beside.watching.close(live).await;
    if let Some(current) = beside.checking.take() {
        current.end(live, vault.as_ref()).await;
    }
    // However the session ends, a checkpoint in progress is given up and
    // whoever asked for it is told.
    if let Some(mut current) = publishing.take() {
        if let Some(open) = vault.as_ref() {
            open.abandon_checkpoint(&mut current.job).await;
        }
        current.answer(sink, Err(UserError::from(CommandError::VaultChanged)));
    }
    if let Some(open) = vault.take()
        && let Err(error) = open.close(live).await
    {
        tracing::warn!(event = "vault_close_failed", error = %error);
    }
    exit
}

async fn drive<I>(
    live: &mut LiveSession,
    data_root: &Path,
    commands: &mut mpsc::Receiver<(I, Command)>,
    sink: &mut dyn DriverSink<I>,
    vault: &mut Option<LiveVault>,
    // The checkpoint being published, a document at a time.
    publishing: &mut Option<Publishing<I>>,
    beside: &mut Beside,
) -> Result<Exit, LiveError> {
    let Beside {
        checking,
        gone,
        watching,
    } = beside;
    let mut last = None::<Snapshot>;
    let mut work = Work::default();
    let mut background = Background::default();
    // First housekeeping shortly after start, then every TRIM_EVERY.
    let mut tidied = None::<Instant>;
    let mut trimmed = Instant::now()
        .checked_sub(TRIM_EVERY - Duration::from_secs(30))
        .unwrap_or_else(Instant::now);
    let mut step_wait = Duration::from_secs(1);
    let mut work_due = None;
    let mut asked = Instant::now();
    let mut watched = std::collections::BTreeSet::new();
    let mut failed_in_batch = 0_usize;
    let mut reads: Vec<Read<I>> = Vec::new();
    let mut download_runner = DownloadRunner::default();
    let mirror = sink.mirror();
    let mut hydrating: Vec<crate::mirror::Hydration> = Vec::new();
    let mut reauthorized_at = None::<Instant>;
    let mut reauthorize_refused = None::<UserError>;
    let mut refusals = 0_u32;
    let mut network = NetworkWatch::default();
    // Channel checks: after an archive opens and after a reconnection.
    let mut checks = ChannelCheck::default();
    let mut sweep = CopySweep::default();
    let mut auto_checkpoint = AutoCheckpoint::default();
    let mut auto_check = AutoCheck::default();
    // The archive's channel as opened in TDLib, so that its new messages
    // arrive as updates (STORAGE-02), and the read-only state last reported.
    let mut open_chat = None::<i64>;
    let mut known_read_only = Value::Null;
    loop {
        let challenge = live.advance().await?;
        if let Some(available) =
            network.change(Instant::now(), gramvault_platform::network::internet())
            && let Err(error) = live.set_network(available).await
        {
            tracing::warn!(event = "set_network_failed", error = %error);
        }
        // A revoked authority (connection change, permissions) pauses the
        // queue briefly: the next step re-verifies before writing. It is not
        // a failure, so it never feeds the backoff; revocations are frequent
        // (every connection change) and would otherwise starve the queue.
        while let Some(effect) = live.take_effect() {
            match effect {
                crate::session::SessionEffect::StopJobs => {
                    step_wait = STOP_PAUSE;
                    work_due = None;
                }
                crate::session::SessionEffect::ChannelActivity => checks.activity(Instant::now()),
                _ => {}
            }
        }
        checks.observe(live.session().connection());
        if let Some(open) = vault.as_ref() {
            gone.extend(live.take_deleted());
            // A few at a time, and only while the channel can answer: losing
            // access to it is not a deletion.
            for _ in 0..5 {
                if live.session().connection() != crate::session::Connection::Ready
                    || live.session().destination().is_err()
                {
                    break;
                }
                let Some(message) = gone.last().copied() else {
                    break;
                };
                match open.note_deleted(live, message).await {
                    Ok(marked) => {
                        gone.pop();
                        if marked {
                            tracing::info!(event = "copy_deleted_elsewhere");
                            sink.catalog_changed();
                        }
                    }
                    // Asked again at the next turn, behind the others.
                    Err(error) => {
                        tracing::warn!(event = "deletion_not_noted", error = %error);
                        gone.rotate_right(1);
                        break;
                    }
                }
            }
        }
        let queue_ready = work.downloads.unwrap_or(0) > 0
            && live.session().connection() == crate::session::Connection::Ready;
        let task = reads
            .first()
            .map(|read| read.label)
            .or(queue_ready.then_some("download_file"));
        let mut snapshot = Snapshot::of(live, challenge, vault.as_ref(), None, work, task);
        snapshot.checkpointing = asked_for(publishing);
        snapshot.check = checking.as_ref().map(|current| current.state(live));
        if last.as_ref() != Some(&snapshot) {
            sink.state(&snapshot);
            last = Some(snapshot);
        }
        if matches!(
            challenge.kind,
            AuthKind::Closed | AuthKind::Closing | AuthKind::LoggingOut
        ) {
            return Ok(Exit::Closed);
        }
        // A short wait lets the snapshot follow changes that arrive without a
        // command (connection, authority revoked, session closed elsewhere).
        // With work queued the next step comes as soon as it is worth it.
        // File Explorer requests (#52) are picked up within REFRESH, then
        // followed as often as downloads.
        let tick = if !reads.is_empty() || !hydrating.is_empty() || queue_ready {
            READ_POLL
        } else if let Some(current) = checking.as_ref() {
            if current.busy { CHECK_POLL } else { READ_POLL }
        } else if work.total().unwrap_or(0) > 0 {
            step_wait.min(REFRESH)
        } else {
            REFRESH
        };
        let next = next_command(&mut work_due, tick, commands);
        let Some(next) = live.wait_for_input(next).await? else {
            advance_reads(live, vault.as_ref(), &mut reads, sink).await;
            if queue_ready
                && reads.is_empty()
                && live.session().destination().is_ok()
                && let Some(open) = vault.as_ref()
            {
                match open.step_download(live, &mut download_runner).await {
                    Ok(true) => work.downloads = open.pending_downloads().await.ok(),
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(event = "download_queue_step_failed", error = %error)
                    }
                }
            }
            if let Some(mirror) = &mirror {
                hydrating.extend(mirror.take().into_iter().map(crate::mirror::Hydration::new));
                let mut still = Vec::with_capacity(hydrating.len());
                for mut hydration in std::mem::take(&mut hydrating) {
                    if !hydration.advance(live, data_root).await {
                        still.push(hydration);
                    }
                }
                hydrating = still;
            }
            // An archive check, a short step at a time. Its downloads leave
            // the line to the user's own transfers.
            if let Some(open) = vault.as_ref()
                && let Some(current) = checking.as_mut()
            {
                let reachable = live.session().connection() == crate::session::Connection::Ready
                    && live.session().destination().is_ok();
                let others = !reads.is_empty()
                    || !hydrating.is_empty()
                    || watching.open.is_some()
                    || work.downloads.unwrap_or(0) > 0
                    || live.transfer_progress().is_some();
                let paused = if !reachable {
                    Some(CheckPause::Network)
                } else if others && current.job.stage() == CheckStage::Content {
                    Some(CheckPause::Transfers)
                } else {
                    None
                };
                if paused == Some(CheckPause::Transfers) && current.paused != paused {
                    open.stop_check_download(live, true).await;
                }
                if paused.is_none() {
                    current.reading = live.aside_done();
                }
                current.paused = paused;
                current.busy = false;
                if paused.is_none() {
                    let outcome = open
                        .step_archive_check(live, &mut current.job, &current.work)
                        .await;
                    let refused = matches!(
                        outcome,
                        Err(crate::vault::VaultError::Recovery(
                            crate::recovery::RecoveryError::Denied
                        ))
                    );
                    current.refused = if refused { current.refused + 1 } else { 0 };
                    let ended = match outcome {
                        Err(_) if refused && current.refused < CHECK_REFUSED => {
                            current.paused = Some(CheckPause::Network);
                            None
                        }
                        Ok(CheckStep::Working) => {
                            current.busy = true;
                            None
                        }
                        Ok(CheckStep::Waiting) => None,
                        Ok(CheckStep::Done) => Some(Ok(())),
                        Err(error) => Some(Err(error)),
                    };
                    if let Some(ended) = ended
                        && let Some(current) = checking.take()
                    {
                        let automatic = current.automatic;
                        if automatic && ended.is_err() {
                            auto_check.failed(Instant::now());
                        }
                        tracing::info!(event = "archive_checked", automatic, ok = ended.is_ok());
                        current.end(live, Some(open)).await;
                        // Files may have become missing, or be back.
                        sink.catalog_changed();
                        match ended {
                            // Nobody asked: it is tried again later.
                            Err(error) if automatic => {
                                tracing::warn!(event = "auto_check_failed", error = %error)
                            }
                            // With its archive: another may be open by then.
                            Err(error) => sink.background(
                                ARCHIVE_CHECK,
                                Ok(json!({
                                    "vault_id": open.vault().as_uuid(),
                                    "automatic": false,
                                    "error": UserError::from(error),
                                })),
                            ),
                            Ok(()) => {
                                let outcome = open.check_status().await.map(|mut status| {
                                    status["automatic"] = json!(automatic);
                                    status
                                });
                                sink.background(ARCHIVE_CHECK, outcome.map_err(UserError::from));
                            }
                        }
                    }
                }
            }
            let now = Instant::now();
            // Housekeeping waits for a pause in the commands, as the queue and
            // the channel checks do not.
            let quiet = now.saturating_duration_since(asked) >= REFRESH;
            let wanted = vault.as_ref().map(|open| open.chat_id());
            if wanted != open_chat
                && live.session().connection() == crate::session::Connection::Ready
            {
                if let Some(chat) = open_chat
                    && let Err(error) = live.set_chat_open(chat, false).await
                {
                    tracing::warn!(event = "close_chat_failed", error = %error);
                }
                if let Some(chat) = wanted
                    && let Err(error) = live.set_chat_open(chat, true).await
                {
                    tracing::warn!(event = "open_chat_failed", error = %error);
                }
                // Not retried on failure: the light rechecks still read the channel.
                open_chat = wanted;
                continue;
            }
            // Nor for an authority that does not come back (rights removed,
            // the channel no longer the archive, a connection stuck).
            // Time spent busy elsewhere does not count.
            if let Some(current) = publishing.as_mut() {
                let able = live.session().connection() == crate::session::Connection::Ready
                    && live.session().destination().is_ok();
                current.blocked_since = match able {
                    true => None,
                    false => current.blocked_since.or(Some(Instant::now())),
                };
            }
            if publishing
                .as_ref()
                .is_some_and(|current| current.kept_waiting(Instant::now()))
                && let Some(mut current) = publishing.take()
            {
                if let Some(open) = vault.as_ref() {
                    open.abandon_checkpoint(&mut current.job).await;
                }
                let refused = reauthorize_refused
                    .clone()
                    .unwrap_or_else(|| UserError::from(CommandError::Offline));
                current.answer(sink, Err(refused));
            }
            // The connection is back but the write authority is not: get it
            // back now (one bootstrap check), at most every few seconds.
            if let Some(open) = vault.as_ref()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_err()
                && reauthorized_at.is_none_or(|at: Instant| {
                    now.saturating_duration_since(at) >= REAUTHORIZE_EVERY
                })
            {
                reauthorized_at = Some(now);
                reauthorize_refused = None;
                if let Err(error) = open.reauthorize(live).await {
                    tracing::warn!(event = "reauthorize_failed", error = %error);
                    reauthorize_refused = Some(UserError::from(error));
                    refusals += 1;
                    // The archive is not ours to read any more, or not the
                    // same: no film from it goes on.
                    if refusals == REFUSALS_TO_STOP {
                        watching.close(live).await;
                    }
                } else {
                    refusals = 0;
                }
                continue;
            }
            // Whoever asked for it does not wait for the network to return.
            if asked_for(publishing)
                && offline(live.session().connection())
                && let Some(mut current) = publishing.take()
            {
                if let Some(open) = vault.as_ref() {
                    open.abandon_checkpoint(&mut current.job).await;
                }
                current.answer(sink, Err(UserError::from(CommandError::Offline)));
            }
            // One send or one look, then on with everything else.
            if let Some(open) = vault.as_ref()
                && publishing.as_ref().is_some_and(|p| now >= p.resume_at)
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
                && let Some(mut current) = publishing.take()
            {
                match open.step_checkpoint(live, &mut current.job).await {
                    Ok(CheckpointStep::Done(report)) => {
                        auto_checkpoint.created();
                        tracing::info!(event = "checkpoint", seq = report.seq);
                        if current.waiters.is_empty() {
                            sink.background(AUTO_CHECKPOINT, Ok(checkpoint_json(&report)));
                        } else {
                            current.answer(sink, Ok(checkpoint_json(&report)));
                            sink.catalog_changed();
                        }
                    }
                    Ok(step) => {
                        // Uploads of the queue share the line: look less
                        // often, so that the limit of looks lasts longer.
                        let pause = if work.total().unwrap_or(0) > 0 {
                            CONFIRM_INTERVAL * 5
                        } else {
                            CONFIRM_INTERVAL
                        };
                        current.resume_at = match step {
                            CheckpointStep::Waiting => Instant::now() + pause,
                            _ => Instant::now(),
                        };
                        *publishing = Some(current);
                    }
                    Err(error) => {
                        open.abandon_checkpoint(&mut current.job).await;
                        auto_checkpoint.failed(Instant::now());
                        tracing::warn!(event = "checkpoint_failed", error = %error);
                        current.answer(sink, Err(UserError::from(error)));
                    }
                }
            }
            // Once per opened archive, and again after the connection was
            // lost and came back, when the connection is ready and no
            // download is running: resolve uncertain sends, apply confirmed
            // events, check a few remote copies, and report what was found.
            // Never put off by commands: after a reconnection the channel is
            // read again before the queue writes more.
            if let Some(open) = vault.as_ref()
                && let Some(kind) = checks.due(open.vault(), now)
                && !kind.waits_for(live.transfer_progress())
                && reads.is_empty()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                match open
                    // Never holds the session to read a large file back.
                    .reconcile(live, STARTUP_COPY_CHECKS, kind.label(), false)
                    .await
                {
                    // Our own sends in flight can make the history look
                    // incomplete for a moment: try again at a later tick.
                    Err(crate::vault::VaultError::Bootstrap(
                        crate::live_session::BootstrapError::IncompleteHistory
                        | crate::live_session::BootstrapError::HistoryChanged,
                    )) => {}
                    outcome => {
                        checks.done(open.vault(), Instant::now());
                        // The copies are read right after, a few at a time.
                        if kind.sweeps_copies() {
                            sweep = CopySweep::default();
                        }
                        let changed = outcome
                            .as_ref()
                            .is_ok_and(|report| report["replay_applied"].as_u64() > Some(0));
                        work = Work::of(Some(open)).await;
                        // After a reconnection only findings are shown; a
                        // failure there is logged, the next loss retries.
                        let show = match (&outcome, kind) {
                            (_, CheckKind::Startup) => true,
                            (Ok(report), CheckKind::Reconnect) => check_found_something(report),
                            (Ok(report), CheckKind::Activity | CheckKind::Idle) => {
                                recheck_worth_showing(report, &known_read_only)
                            }
                            (Err(error), _) => {
                                tracing::warn!(event = "channel_recheck_failed", kind = kind.label(), error = %error);
                                false
                            }
                        };
                        if let Ok(report) = &outcome {
                            known_read_only = report["read_only"].clone();
                        }
                        tracing::info!(
                            event = "channel_checked",
                            kind = kind.label(),
                            shown = show
                        );
                        if show {
                            sink.background(kind.label(), outcome.map_err(UserError::from));
                        }
                        if changed {
                            sink.catalog_changed();
                        }
                    }
                }
                continue;
            }
            if let Some(open) = vault.as_ref()
                && background.due(work.total(), live.session().connection(), now)
                // Getting the authority back while still connecting would
                // hold the session until the connection is there.
                && (live.session().destination().is_ok()
                    || live.session().connection() == crate::session::Connection::Ready)
            {
                // One bounded step, then back to the commands: the window
                // stays usable while a large upload runs in TDLib.
                let before = work.total().unwrap_or(0);
                watched.extend(open.queued_ids().await);
                match open.step(live).await {
                    Ok(report) => {
                        background.record(Instant::now(), true);
                        step_wait = report.wait;
                        work = Work::of(Some(open)).await;
                        if report.completed > 0 {
                            sink.catalog_changed();
                        }
                        // Report each failed operation once, with its name.
                        let ids: Vec<_> = watched.iter().copied().collect();
                        let (settled, failed) = open.settled(&ids).await;
                        for id in settled {
                            watched.remove(&id);
                        }
                        if !failed.is_empty() {
                            failed_in_batch += failed.len();
                            sink.background(QUEUE_FAILED, Ok(json!({ "failed": failed })));
                        }
                        if before > 0 && work.total() == Some(0) {
                            sink.background(
                                BACKGROUND_DRAIN,
                                Ok(json!({
                                    "all_confirmed": failed_in_batch == 0,
                                    "failed": failed_in_batch,
                                })),
                            );
                            failed_in_batch = 0;
                        }
                    }
                    // Our own sends still in flight can make the history look
                    // incomplete for a moment: retry soon, without backoff.
                    Err(crate::vault::VaultError::Bootstrap(
                        crate::live_session::BootstrapError::IncompleteHistory
                        | crate::live_session::BootstrapError::HistoryChanged,
                    )) => step_wait = Duration::from_secs(2),
                    Err(error) => {
                        background.record(Instant::now(), false);
                        sink.background(BACKGROUND_DRAIN, Err(UserError::from(error)));
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && publishing.is_none()
                && let Some(every) = auto_checkpoint.due_to_look(now)
                && work.total() == Some(0)
                && reads.is_empty()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // With nothing queued: a checkpoint once `every` changes have
                // been confirmed since the newest complete one, or more for a
                // large archive (#65).
                auto_checkpoint.looked(now);
                match open.changes_since_checkpoint().await {
                    Ok((since, balanced)) if auto_checkpoint.wanted(since, every.max(balanced)) => {
                        match open.begin_checkpoint(live).await {
                            Ok(job) => {
                                tracing::info!(
                                    event = "auto_checkpoint_started",
                                    since,
                                    every,
                                    balanced
                                );
                                *publishing = Some(Publishing {
                                    job,
                                    resume_at: now,
                                    blocked_since: None,
                                    waiters: Vec::new(),
                                });
                            }
                            Err(error) => {
                                auto_checkpoint.failed(Instant::now());
                                tracing::warn!(event = "auto_checkpoint_failed", error = %error);
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(event = "auto_checkpoint_look_failed", error = %error)
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && publishing.is_none()
                && auto_checkpoint.prune_wanted(now)
                && work.total() == Some(0)
                && reads.is_empty()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // #65: after a new checkpoint, with the cleanup on in Settings,
                // superseded checkpoints leave the channel at a quiet moment.
                match open.prune_checkpoints(live).await {
                    Ok(report) => {
                        auto_checkpoint.pruned(true, Instant::now());
                        let pruned = report["pruned"].as_array().is_some_and(|p| !p.is_empty());
                        tracing::info!(event = "checkpoints_pruned", report = %report);
                        if pruned {
                            sink.background(CHECKPOINTS_PRUNED, Ok(report));
                        }
                    }
                    Err(error) => {
                        auto_checkpoint.pruned(false, Instant::now());
                        tracing::warn!(event = "checkpoint_prune_failed", error = %error);
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && checks.due(open.vault(), now).is_none()
                && sweep.due(now)
                && work.total() == Some(0)
                && reads.is_empty()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // A few remote copies of unknown availability, then back to
                // the commands; the explorer shows their new state.
                match open.check_unknown_copies(live, SWEEP_BATCH).await {
                    Ok((checked, unknown)) => {
                        sweep.record(Instant::now(), Some(unknown));
                        if checked > 0 {
                            tracing::info!(event = "copies_swept", checked, unknown);
                            sink.catalog_changed();
                        }
                    }
                    Err(error) => {
                        sweep.record(Instant::now(), None);
                        tracing::warn!(event = "copy_sweep_failed", error = %error);
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && checking.is_none()
                && publishing.is_none()
                && auto_check.due_to_look(now)
                && checks.due(open.vault(), now).is_none()
                && work.total() == Some(0)
                && work.downloads == Some(0)
                && reads.is_empty()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                auto_check.looked(now);
                let begun = match open.last_presence_check().await {
                    Ok(last) if auto_check.wanted(last, unix_now()) => {
                        open.begin_archive_check(CheckScope::Quick).map(Some)
                    }
                    Ok(_) => Ok(None),
                    Err(error) => Err(error),
                };
                match begun {
                    Ok(Some((job, work))) => {
                        *checking = Some(Checking::new(job, work, true));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        auto_check.failed(now);
                        tracing::warn!(event = "auto_check_failed", error = %error);
                    }
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && watching.open.is_none()
                && tidied.is_none_or(|at| now.saturating_duration_since(at) >= TIDY_EVERY)
                // The total leaves the downloads out.
                && work.downloads == Some(0)
                && work.total() == Some(0)
                && reads.is_empty()
                && hydrating.is_empty()
                && live.session().connection() == crate::session::Connection::Ready
                && live.session().destination().is_ok()
            {
                // What a film open at a crash or a power cut left on the disk.
                let cleared = open.clear_watched(live).await;
                tidied = Some(Instant::now());
                if cleared > 0 {
                    tracing::info!(event = "watched_copies_cleared", cleared);
                }
            } else if quiet
                && let Some(open) = vault.as_ref()
                && publishing.is_none()
                && now.saturating_duration_since(trimmed) >= TRIM_EVERY
                && !offline(live.session().connection())
                && live.transfer_progress().is_none()
            {
                // Quiet housekeeping: the result is not shown to the user.
                trimmed = now;
                open.clean_staging().await;
                open.settle_uploads(live).await;
                if let Err(error) = open.trim_tdlib_cache(live, TDLIB_CACHE_TARGET).await {
                    tracing::warn!(event = "tdlib_cache_trim_failed", error = %error);
                }
            }
            continue;
        };
        let Some((id, command)) = next else {
            return Ok(Exit::Close);
        };
        asked = Instant::now();
        let label = command.label();
        if let Err(error) = command.validate() {
            sink.finished(id, label, Err(UserError::from(error)));
            continue;
        }
        // Offline, nothing is queued: an edit would only wait for the network
        // while the UI showed it as done.
        if command.needs_connection() && offline(live.session().connection()) {
            sink.finished(id, label, Err(UserError::from(CommandError::Offline)));
            continue;
        }
        // Another archive, a checkpoint on command or the end of the session:
        // the one being published is given up.
        if command.leaves_archive() {
            watching.close(live).await;
            if let Some(current) = checking.take() {
                current.end(live, vault.as_ref()).await;
            }
        }
        if command.leaves_archive()
            && let Some(mut current) = publishing.take()
        {
            if let Some(open) = vault.as_ref() {
                open.abandon_checkpoint(&mut current.job).await;
            }
            current.answer(sink, Err(UserError::from(CommandError::VaultChanged)));
        }
        match command {
            Command::Close => {
                sink.finished(id, label, Ok(Value::Null));
                return Ok(Exit::Close);
            }
            Command::Logout => {
                sink.finished(id, label, Ok(Value::Null));
                return Ok(Exit::Logout);
            }
            Command::AutoCheckpoint { every, prune } => {
                auto_checkpoint.set(every);
                auto_checkpoint.set_prune(prune);
                // Turned off: the one it started stops too.
                if every == 0
                    && !asked_for(publishing)
                    && let Some(mut current) = publishing.take()
                    && let Some(open) = vault.as_ref()
                {
                    open.abandon_checkpoint(&mut current.job).await;
                }
                sink.finished(id, label, Ok(json!({ "every": every, "prune": prune })));
            }
            Command::AutoCheck { days } => {
                auto_check.set(days);
                if days == 0
                    && checking.as_ref().is_some_and(|current| current.automatic)
                    && let Some(current) = checking.take()
                {
                    current.end(live, vault.as_ref()).await;
                }
                sink.finished(id, label, Ok(json!({ "days": days })));
            }
            Command::StartCheck { scope } => {
                let Some(open) = vault.as_ref() else {
                    sink.finished(id, label, Err(UserError::from(CommandError::NoVault)));
                    continue;
                };
                // What the user asks for now replaces one going on.
                if let Some(current) = checking.take() {
                    current.end(live, Some(open)).await;
                }
                match open.begin_archive_check(scope) {
                    Ok((job, work)) => {
                        *checking = Some(Checking::new(job, work, false));
                        sink.finished(id, label, Ok(Value::Null));
                    }
                    Err(error) => sink.finished(id, label, Err(UserError::from(error))),
                }
            }
            Command::StopCheck => {
                if let Some(current) = checking.take() {
                    // Not started again by itself a minute later.
                    auto_check.stopped(Instant::now());
                    current.end(live, vault.as_ref()).await;
                }
                sink.finished(id, label, Ok(Value::Null));
            }
            // Published a document at a time like the automatic one, and
            // answered when it is complete.
            Command::CreateCheckpoint => {
                // Asked again while one is wanted: the same answers both.
                if let Some(current) = publishing.as_mut()
                    && !current.waiters.is_empty()
                {
                    current.waiters.push(id);
                    continue;
                }
                let Some(open) = vault.as_ref() else {
                    sink.finished(id, label, Err(UserError::from(CommandError::NoVault)));
                    continue;
                };
                // An automatic one is replaced: this state is the newer one.
                if let Some(mut current) = publishing.take() {
                    open.abandon_checkpoint(&mut current.job).await;
                }
                match open.begin_checkpoint(live).await {
                    Ok(job) => {
                        *publishing = Some(Publishing {
                            job,
                            resume_at: Instant::now(),
                            blocked_since: None,
                            waiters: vec![id],
                        });
                    }
                    Err(error) => sink.finished(id, label, Err(UserError::from(error))),
                }
            }
            Command::OpenStream { vault_id, node } => {
                watching.close(live).await;
                let Some(open) = vault.as_ref().filter(|open| open.vault() == vault_id) else {
                    sink.finished(id, label, Err(UserError::from(CommandError::NoVault)));
                    continue;
                };
                // Waiting for the connection would hold every other command.
                if live.session().destination().is_err()
                    && live.session().connection() != crate::session::Connection::Ready
                {
                    sink.finished(id, label, Err(UserError::from(CommandError::Offline)));
                    continue;
                }
                let outcome = open.open_stream(live, node).await.map(|(stream, name)| {
                    let token = watching.player.offer(stream.reader(), &name);
                    watching.open = Some(stream);
                    json!({ "token": token })
                });
                sink.finished(id, label, outcome.map_err(UserError::from));
            }
            Command::OpenPictures { vault_id, files } => {
                let outcome = match (vault.as_ref(), sink.pictures()) {
                    (Some(open), Some(pictures)) if open.vault() == vault_id => {
                        open.open_pictures(live, &pictures, &files).await;
                        Ok(Value::Null)
                    }
                    _ => Err(UserError::from(CommandError::NoVault)),
                };
                sink.finished(id, label, outcome);
            }
            Command::CloseStream { token } => {
                if watching.player.is(&token) {
                    watching.close(live).await;
                }
                sink.finished(id, label, Ok(Value::Null));
            }
            Command::DownloadFile { node, destination }
            | Command::OpenFile { node, destination } => {
                let open = label == "open_file";
                let Some(destination) = destination.or_else(downloads_dir) else {
                    sink.finished(id, label, Err(UserError::from(CommandError::NoDownloads)));
                    continue;
                };
                let read = Read {
                    id,
                    label,
                    job: Job::Download {
                        node,
                        destination,
                        open,
                        copy_check: CopyCheck::default(),
                    },
                };
                if let Some(read) = advance_read(live, vault.as_ref(), read, sink).await {
                    reads.push(read);
                }
            }
            Command::ExportVault { destination } => {
                let read = Read {
                    id,
                    label,
                    job: Job::Export {
                        destination,
                        root: None,
                    },
                };
                if let Some(read) = advance_read(live, vault.as_ref(), read, sink).await {
                    reads.push(read);
                }
            }
            command => {
                let mut busy =
                    Snapshot::of(live, challenge, vault.as_ref(), Some(label), work, task);
                busy.checkpointing = asked_for(publishing);
                busy.check = checking.as_ref().map(|current| current.state(live));
                sink.state(&busy);
                last = Some(busy);
                // Reads belong to the open vault: a vault change ends them.
                if matches!(
                    command,
                    Command::Start { .. }
                        | Command::CreateArchive { .. }
                        | Command::InitializeChannel { .. }
                        | Command::SelectChannel { .. }
                        | Command::OpenVault
                        | Command::AdoptVault { .. }
                        | Command::RealignVault { .. }
                        | Command::UnlockArchive { .. }
                ) {
                    download_runner = DownloadRunner::default();
                    // Its bar too: the download goes on when the vault is back.
                    live.set_download_frame(None);
                    live.end_upload_frames();
                    for read in reads.drain(..) {
                        sink.finished(
                            read.id,
                            read.label,
                            Err(UserError::from(CommandError::VaultChanged)),
                        );
                    }
                }
                let changes = command.changes_catalog();
                let realigning = match &command {
                    Command::RealignVault { vault_id, .. } => Some(*vault_id),
                    _ => None,
                };
                if realigning.is_some() {
                    sink.rebuilding(realigning);
                }
                // Another reader may be fetching what a cancelled download was.
                let shared = !reads.is_empty() || !hydrating.is_empty();
                let player = watching.open.as_ref();
                let outcome =
                    execute(live, data_root, vault, challenge, command, shared, player).await;
                if realigning.is_some() {
                    sink.rebuilding(None);
                    if outcome.is_ok() {
                        auto_checkpoint.after_realign();
                    }
                }
                if let Some(open) = vault.as_ref() {
                    open.in_background();
                }
                let changed = changes && outcome.is_ok();
                work = Work::of(vault.as_ref()).await;
                sink.finished(id, label, outcome);
                if changed {
                    sink.catalog_changed();
                }
            }
        }
    }
}

async fn execute(
    live: &mut LiveSession,
    data_root: &Path,
    vault: &mut Option<LiveVault>,
    challenge: Challenge,
    command: Command,
    shared: bool,
    player: Option<&OpenStream>,
) -> Result<Value, UserError> {
    match command {
        Command::Answer { generation, value } => {
            let input = auth_input(challenge, generation, value).map_err(UserError::from)?;
            live.answer(challenge, input)
                .await
                .map_err(UserError::from)?;
            Ok(Value::Null)
        }
        Command::ListChannels { offset, limit } => {
            connected(live).await?;
            // loadChats answers before all the chats it loads have arrived as
            // updates: load until TDLib says the lists are complete, then take
            // the updates still queued.
            for _ in 0..CHANNEL_LOADS {
                if live.channels_complete() {
                    break;
                }
                live.load_more_channels().await.map_err(UserError::from)?;
            }
            live.observe_until(Duration::from_millis(300), |_| false)
                .await
                .map_err(UserError::from)?;
            let page = live.channel_page(offset, limit).map_err(UserError::from)?;
            // The titles name the archive folders in File Explorer (#52),
            // also offline later. Best effort: a failure changes nothing here.
            if let Some(account) = live.session().account_id() {
                let titles: Vec<(i64, String)> = page
                    .iter()
                    .map(|channel| (channel.chat_id, channel.title.clone()))
                    .collect();
                if let Err(error) = crate::mirror::remember_names(data_root, account, &titles) {
                    tracing::warn!(event = "mirror_names_failed", error = %error);
                }
            }
            let channels = page
                .into_iter()
                .map(|channel| json!({"chat_id": channel.chat_id, "title": channel.title}))
                .collect::<Vec<_>>();
            Ok(
                json!({"channels": channels, "complete": live.channels_complete(), "not_owned": live.channels_not_owned()}),
            )
        }
        Command::SelectChannel { chat_id, vault_id } => {
            if let Some(open) = vault.take() {
                open.close(live).await.map_err(UserError::from)?;
            }
            live.select_channel(chat_id, vault_id)
                .await
                .map_err(UserError::from)?;
            Ok(Value::Null)
        }
        Command::Start { chat_id } => start(live, data_root, vault, chat_id).await,
        Command::CreateArchive {
            title,
            description,
            encryption,
        } => {
            let encryption = encryption
                .map(ArchiveEncryption::into_key_and_password)
                .transpose()
                .map_err(UserError::from)?;
            connected(live).await?;
            let description = description
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or(DEFAULT_DESCRIPTION);
            let chat = live
                .create_channel(title.trim(), description)
                .await
                .map_err(UserError::from)?;
            initialize(live, data_root, vault, chat, encryption).await
        }
        Command::InitializeChannel { chat_id } => {
            connected(live).await?;
            initialize(live, data_root, vault, chat_id, None).await
        }
        Command::RealignVault { vault_id, queued } => {
            let open = vault
                .take()
                .ok_or_else(|| UserError::from(CommandError::NoVault))?;
            if open.vault().as_uuid() != vault_id {
                *vault = Some(open);
                return Err(UserError::from(CommandError::VaultChanged));
            }
            match LiveVault::realign(open, live, data_root, queued).await {
                Ok((opened, mut report)) => {
                    let status = opened.status(live).await.map_err(UserError::from);
                    *vault = Some(opened);
                    report["vault"] = status?;
                    Ok(report)
                }
                Err((kept, error)) => {
                    *vault = match kept {
                        Some(open) => Some(*open),
                        // Closed for the rebuild: open again what is on disk.
                        None => LiveVault::open(live, data_root).await.ok(),
                    };
                    Err(UserError::from(error))
                }
            }
        }
        Command::OpenVault | Command::AdoptVault { .. } | Command::UnlockArchive { .. } => {
            if let Some(open) = vault.take() {
                open.close(live).await.map_err(UserError::from)?;
            }
            let (opened, mut report) = match command {
                Command::AdoptVault {
                    confirm_chat_id,
                    genesis_hash,
                } => LiveVault::adopt(live, data_root, confirm_chat_id, genesis_hash.trim())
                    .await
                    .map(|(opened, report)| (opened, json!({"restore": report}))),
                Command::UnlockArchive {
                    confirm_chat_id,
                    genesis_hash,
                    previous_writer_stopped,
                    recovery_key,
                    value,
                } => {
                    use crate::bootstrap::UnlockCredential;
                    let credential = if recovery_key {
                        UnlockCredential::RecoveryKey(value)
                    } else {
                        UnlockCredential::Password(value)
                    };
                    LiveVault::unlock(
                        live,
                        data_root,
                        confirm_chat_id,
                        &genesis_hash,
                        credential,
                        previous_writer_stopped,
                    )
                    .await
                    .map(|opened| (opened, json!({ "opened": true })))
                }
                _ => LiveVault::open(live, data_root)
                    .await
                    .map(|opened| (opened, json!({}))),
            }
            .map_err(UserError::from)?;
            let status = opened.status(live).await.map_err(UserError::from);
            *vault = Some(opened);
            report["vault"] = status?;
            Ok(report)
        }
        command => {
            let open = vault
                .as_ref()
                .ok_or_else(|| UserError::from(CommandError::NoVault))?;
            match command {
                Command::VaultStatus => open.status(live).await,
                Command::ChangeArchivePassword {
                    confirm_vault_id,
                    password,
                } => open.change_password(live, confirm_vault_id, password).await,
                Command::Transfers => open.transfers().await,
                Command::LeftOut => open.left_out().await,
                Command::ApplyLeftOut {
                    vault_id,
                    operations,
                } => {
                    if open.vault().as_uuid() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    open.apply_left_out(&operations).await
                }
                Command::QueueDownloads {
                    vault_id,
                    nodes,
                    destination,
                } => {
                    if open.vault() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    let destination = destination
                        .or_else(downloads_dir)
                        .ok_or_else(|| UserError::from(CommandError::NoDownloads))?;
                    open.enqueue_downloads(nodes, destination).await
                }
                Command::DownloadVersion {
                    vault_id,
                    node,
                    version,
                    label,
                    destination,
                } => {
                    if open.vault() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    let destination = destination
                        .or_else(downloads_dir)
                        .ok_or_else(|| UserError::from(CommandError::NoDownloads))?;
                    open.enqueue_version(node, version, &label, destination)
                        .await
                }
                Command::CancelDownload { job } => {
                    open.cancel_download(live, job, shared, player).await
                }
                Command::RetryOperation { operation } => open.retry_operation(operation).await,
                Command::CancelOperation { operation } => {
                    open.cancel_operation(live, operation).await
                }
                Command::DrainUploads => open.drain_uploads(live).await,
                Command::ImportFolder { source, parent } => {
                    open.import_folder(live, &source, parent).await
                }
                Command::CreateFolder { parent, name } => open.create_folder(parent, &name).await,
                Command::Rename { node, name } => open.rename(node, &name).await,
                Command::RestoreVersion {
                    vault_id,
                    node,
                    version,
                    seen,
                    added,
                } => {
                    if open.vault().as_uuid() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    open.restore_version(node, version, seen, added).await
                }
                Command::Move {
                    node,
                    nodes,
                    parent,
                } => {
                    open.edit_many(Batch::Move(parent), &selection(node, nodes)?)
                        .await
                }
                Command::Trash { node, nodes } => {
                    open.edit_many(Batch::Trash, &selection(node, nodes)?).await
                }
                Command::Purge {
                    nodes,
                    delete_remote,
                } => open.purge(nodes, delete_remote).await,
                Command::Restore { node, nodes } => {
                    open.edit_many(Batch::Restore, &selection(node, nodes)?)
                        .await
                }
                Command::CacheUsage => open.cache_usage(live).await,
                Command::FreeSpace => match open.trim_tdlib_cache(live, 0).await {
                    Ok(_) => open.cache_usage(live).await,
                    Err(error) => Err(error),
                },
                Command::ImportPaths { paths, parent } => open.import_paths(&paths, parent).await,
                Command::UploadVersion { node, source } => open.upload_version(node, &source).await,
                // The window may have switched archive since the preview.
                Command::SyncStep { vault_id, .. } | Command::SyncStop { vault_id, .. }
                    if open.vault().as_uuid() != vault_id =>
                {
                    return Err(UserError::from(CommandError::Confirmation));
                }
                Command::SyncStep { block, .. } => open.sync_step(&block).await,
                Command::SyncStop { operations, .. } => open.sync_stop(&operations).await,
                Command::CheckpointStatus => open.checkpoint_status().await,
                Command::VerifyRestore => open.verify_restore(live).await,
                Command::CheckCatalog => open.check_catalog().await,
                Command::StorageSpace => open.storage_space().await,
                Command::CheckStatus => open.check_status().await,
                Command::Reconcile { copy_checks } => {
                    open.reconcile(live, copy_checks, "command", true).await
                }
                _ => return Err(UserError::from(CommandError::NotAsked)),
            }
            .map_err(UserError::from)
        }
    }
}

/// Forwards the system's Internet access to TDLib, which does not watch the
/// network itself. Only changes seen while running are forwarded: a network
/// where Windows never reports Internet access (a blocked connectivity probe)
/// is never declared missing, so TDLib keeps trying there as before.
#[derive(Debug, Default)]
pub(crate) struct NetworkWatch {
    last: Option<gramvault_platform::network::Internet>,
    checked: Option<Instant>,
}

/// How often the system connectivity is read.
const NETWORK_CHECK: Duration = Duration::from_secs(1);

impl NetworkWatch {
    /// `Some(available)` when TDLib must be told; `reading` is the system's
    /// answer, `None` when it cannot tell.
    pub(crate) fn change(
        &mut self,
        now: Instant,
        reading: Option<gramvault_platform::network::Internet>,
    ) -> Option<bool> {
        use gramvault_platform::network::Internet;
        if self
            .checked
            .is_some_and(|at| now.saturating_duration_since(at) < NETWORK_CHECK)
        {
            return None;
        }
        self.checked = Some(now);
        let reading = reading?;
        let previous = self.last.replace(reading);
        match (previous, reading) {
            (Some(Internet::Available), Internet::Missing) => Some(false),
            (Some(Internet::Missing), Internet::Available) => Some(true),
            _ => None,
        }
    }
}

/// Least time between two automatic attempts to get the write authority back.
const REAUTHORIZE_EVERY: Duration = Duration::from_secs(5);

/// How often a download or export running in the background is looked at.
const READ_POLL: Duration = Duration::from_millis(500);

/// A download, open or export waiting for TDLib to finish fetching files.
struct Read<I> {
    id: I,
    label: &'static str,
    job: Job,
}

enum Job {
    /// Download, or Open when `open`: both save into `destination`.
    Download {
        node: NodeId,
        destination: PathBuf,
        open: bool,
        copy_check: CopyCheck,
    },
    /// `root` is the export folder once the first pass created it.
    Export {
        destination: PathBuf,
        root: Option<PathBuf>,
    },
}

/// Tries the read once. `Some` while TDLib is still fetching; otherwise
/// the outcome has been reported and the read is over.
async fn advance_read<I>(
    live: &mut LiveSession,
    vault: Option<&LiveVault>,
    mut read: Read<I>,
    sink: &mut dyn DriverSink<I>,
) -> Option<Read<I>> {
    let outcome = match vault {
        None => Err(UserError::from(CommandError::NoVault)),
        Some(open) => {
            let result = match &mut read.job {
                Job::Download {
                    node,
                    destination,
                    open: opening,
                    copy_check,
                } => {
                    open.deliver_file(live, *node, destination, *opening, copy_check)
                        .await
                }
                Job::Export { destination, root } => {
                    match open.export_step(live, destination, root.as_deref()).await {
                        Ok(crate::vault::ExportStep::Running(folder)) => {
                            *root = Some(folder);
                            return Some(read);
                        }
                        Ok(crate::vault::ExportStep::Done(report)) => Ok(report),
                        Err(error) => Err(error),
                    }
                }
            };
            match result {
                Err(crate::vault::VaultError::Download(
                    crate::transfers::DownloadError::InProgress,
                )) => return Some(read),
                result => result.map_err(UserError::from),
            }
        }
    };
    sink.finished(read.id, read.label, outcome);
    None
}

async fn advance_reads<I>(
    live: &mut LiveSession,
    vault: Option<&LiveVault>,
    reads: &mut Vec<Read<I>>,
    sink: &mut dyn DriverSink<I>,
) {
    for read in std::mem::take(reads) {
        if let Some(read) = advance_read(live, vault, read, sink).await {
            reads.push(read);
        }
    }
}

/// The user's Downloads folder, where a single download goes by default.
pub fn downloads_dir() -> Option<PathBuf> {
    let dirs = directories::UserDirs::new()?;
    if let Some(path) = dirs.download_dir().filter(|path| path.is_absolute()) {
        return Some(path.to_path_buf());
    }
    // Linux names it in xdg-user-dirs, which a minimal install or WSL lacks:
    // then ~/Downloads, as desktops call it, created on first use.
    #[cfg(target_os = "linux")]
    {
        let path = dirs.home_dir().join("Downloads");
        if path.is_absolute() && std::fs::create_dir_all(&path).is_ok() {
            return Some(path);
        }
    }
    None
}

/// Upper bound for the history pages read to find a channel's bootstrap.
const DISCOVERY_PAGES: usize = 100;

/// Reads the channel without saving the choice and returns the only vault
/// announced by a bootstrap caption. The bootstrap itself is validated later,
/// when the vault is opened.
async fn discover_vault(live: &mut LiveSession, chat_id: i64) -> Result<ChannelState, UserError> {
    live.select_probe_channel(chat_id, Uuid::new_v4())
        .await
        .map_err(UserError::from)?;
    let mut found = std::collections::BTreeSet::new();
    let mut before = 0;
    let (mut messages, mut creations) = (0, 0);
    for _ in 0..DISCOVERY_PAGES {
        let page = live
            .inspect_bootstrap(before)
            .await
            .map_err(UserError::from)?;
        messages += page.scanned_messages;
        creations += page.channel_creations;
        found.extend(
            page.candidates
                .iter()
                .filter_map(|candidate| candidate.vault_id),
        );
        if page.no_earlier_messages_returned {
            break;
        }
        before = page.next_before_message_id;
    }
    channel_state(&found, messages, creations)
}

/// What a channel holds for GramVault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelState {
    /// Exactly one archive announced by a bootstrap caption.
    Archive(Uuid),
    /// Nothing but Telegram's own creation message: a new archive may go here.
    Empty,
    /// Other messages and no archive.
    Occupied,
}

pub(crate) fn channel_state(
    found: &std::collections::BTreeSet<Uuid>,
    messages: usize,
    creations: usize,
) -> Result<ChannelState, UserError> {
    if found.is_empty() {
        return Ok(if messages == creations && creations <= 1 {
            ChannelState::Empty
        } else {
            ChannelState::Occupied
        });
    }
    vault_choice(found).map(ChannelState::Archive)
}

/// Publishes the bootstrap of a new archive in an empty channel owned by the
/// account, then opens its catalog. A publication left unconfirmed by an
/// earlier attempt is reconciled from the history, never sent twice.
async fn initialize(
    live: &mut LiveSession,
    data_root: &Path,
    vault: &mut Option<LiveVault>,
    chat: i64,
    encryption: Option<(ArchiveKey, SecretString)>,
) -> Result<Value, UserError> {
    if let Some(open) = vault.take() {
        open.close(live).await.map_err(UserError::from)?;
    }
    // A retry for the same channel keeps the prospective vault of the first
    // attempt, whose draft and send attempt are recorded locally.
    let previous = live
        .saved_selection()
        .filter(|selection| selection.chat_id == chat)
        .map(|selection| selection.vault_id);
    let genesis = match discover_vault(live, chat).await? {
        ChannelState::Empty => {
            live.select_channel(chat, previous.unwrap_or_else(Uuid::new_v4))
                .await
                .map_err(UserError::from)?;
            let draft = live
                .prepare_archive_bootstrap(data_root, encryption)
                .await
                .map_err(UserError::from)?;
            draft.genesis_hash.to_string()
        }
        ChannelState::Archive(found) if previous == Some(found) => {
            // Our own bootstrap is already there: finish the publication.
            live.select_channel(chat, found)
                .await
                .map_err(UserError::from)?;
            let report = live
                .check_bootstrap(data_root)
                .await
                .map_err(UserError::from)?;
            report
                .genesis_hash
                .ok_or_else(|| UserError::from(CommandError::ChannelHasArchive))?
                .to_string()
        }
        ChannelState::Archive(_) => return Err(UserError::from(CommandError::ChannelHasArchive)),
        ChannelState::Occupied => return Err(UserError::from(CommandError::ChannelNotEmpty)),
    };
    let mut attempts = 0;
    loop {
        match live.publish_bootstrap(data_root, chat, &genesis).await {
            Ok(_) => break,
            Err(crate::live_session::BootstrapError::PublicationPending) if attempts < 10 => {
                attempts += 1;
                live.wait_for_input(tokio::time::sleep(Duration::from_secs(2)))
                    .await
                    .map_err(UserError::from)?;
            }
            Err(crate::live_session::BootstrapError::PublicationPending) => {
                return Err(UserError::from(CommandError::PublicationPending));
            }
            Err(error) => return Err(UserError::from(error)),
        }
    }
    let opened = LiveVault::open(live, data_root)
        .await
        .map_err(UserError::from)?;
    let status = opened.status(live).await.map_err(UserError::from);
    *vault = Some(opened);
    Ok(json!({ "opened": true, "created": true, "vault": status? }))
}

/// Exactly one vault per channel can be started without asking.
pub(crate) fn vault_choice(found: &std::collections::BTreeSet<Uuid>) -> Result<Uuid, UserError> {
    let mut ids = found.iter();
    match (ids.next(), ids.next()) {
        (Some(id), None) => Ok(*id),
        (None, _) => Err(UserError::from(CommandError::NoVaultInChannel)),
        (Some(_), Some(_)) => Err(UserError::from(CommandError::ManyVaults)),
    }
}

/// How long a start waits without any network before giving up.
const CONNECT_WAIT: Duration = Duration::from_secs(60);
/// How long a start waits while TDLib connects or catches up with updates,
/// which after a long pause or many busy channels can take minutes.
const SYNC_WAIT: Duration = Duration::from_secs(5 * 60);

/// Channel requests need a ready connection; right after launch TDLib is
/// often still connecting or updating, so wait instead of failing.
async fn connected(live: &mut LiveSession) -> Result<(), UserError> {
    let started = Instant::now();
    let mut no_network = None::<Instant>;
    loop {
        let connection = live.session().connection();
        if connection == crate::session::Connection::Ready {
            return Ok(());
        }
        // Only a lasting lack of network is reported as offline.
        if connection == crate::session::Connection::WaitingForNetwork {
            if no_network.get_or_insert_with(Instant::now).elapsed() > CONNECT_WAIT {
                return Err(UserError::from(CommandError::Offline));
            }
        } else {
            no_network = None;
        }
        if started.elapsed() > SYNC_WAIT {
            return Err(UserError::from(CommandError::StillSyncing));
        }
        live.wait_for_input(tokio::time::sleep(Duration::from_millis(250)))
            .await
            .map_err(UserError::from)?;
    }
}

async fn start(
    live: &mut LiveSession,
    data_root: &Path,
    vault: &mut Option<LiveVault>,
    chat_id: Option<i64>,
) -> Result<Value, UserError> {
    connected(live).await?;
    if let Some(open) = vault.take() {
        open.close(live).await.map_err(UserError::from)?;
    }
    let (chat, vault_id) = match chat_id {
        Some(chat) => match discover_vault(live, chat).await? {
            ChannelState::Archive(id) => (chat, id),
            // An empty channel may become an archive, on explicit request.
            ChannelState::Empty => {
                return Ok(json!({ "opened": false, "empty_channel": { "chat_id": chat } }));
            }
            ChannelState::Occupied => return Err(UserError::from(CommandError::NoVaultInChannel)),
        },
        None => live
            .saved_selection()
            .map(|selection| (selection.chat_id, selection.vault_id))
            .ok_or_else(|| UserError::from(CommandError::NoSavedChannel))?,
    };
    live.select_channel(chat, vault_id)
        .await
        .map_err(UserError::from)?;
    if let Some(selection) = live.saved_selection()
        && crate::bootstrap::pending_encrypted_publication(data_root, selection)
    {
        return initialize(live, data_root, vault, chat, None).await;
    }
    match LiveVault::open(live, data_root).await {
        Ok(opened) => {
            let status = opened.status(live).await.map_err(UserError::from);
            *vault = Some(opened);
            Ok(json!({ "opened": true, "vault": status? }))
        }
        // No catalog on this PC: adopting rebuilds it from the channel and
        // stays an explicit step, confirmed with the bootstrap's genesis.
        Err(
            error @ (crate::vault::VaultError::Bootstrap(
                crate::live_session::BootstrapError::NoLocalCatalog,
            )
            | crate::vault::VaultError::Catalog(gramvault_catalog::CatalogError::Locked)),
        ) => {
            let report = live
                .check_bootstrap(data_root)
                .await
                .map_err(UserError::from)?;
            if report.encrypted {
                return Ok(json!({
                    "opened": false,
                    "needs_unlock": {
                        "chat_id": chat,
                        "genesis_hash": report.genesis_hash.map(|hash| hash.to_string()),
                        "rebuild": matches!(error, crate::vault::VaultError::Bootstrap(_)),
                    },
                }));
            }
            Ok(json!({
                "opened": false,
                "needs_adopt": {
                    "chat_id": chat,
                    "genesis_hash": report.genesis_hash.map(|hash| hash.to_string()),
                },
            }))
        }
        Err(error) => Err(UserError::from(error)),
    }
}

/// Observation sink for interactive frontends. The driver takes session and
/// channel state from the ordered update queue; nothing about an update
/// (payload, title, account) is written to disk here.
pub struct QuietSink;

impl gramvault_telegram::updates::ObservationSink for QuietSink {
    fn commit(
        &mut self,
        _observation: &gramvault_telegram::updates::Observation,
    ) -> Result<(), gramvault_telegram::requests::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
