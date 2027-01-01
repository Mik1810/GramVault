//! What a frontend can ask of the driver, and what is refused before it runs.
use super::*;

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
pub(super) const DEFAULT_DESCRIPTION: &str =
    "GramVault archive: the messages in this channel are managed by the app.";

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

    pub(super) fn into_key_and_password(self) -> Result<(ArchiveKey, SecretString), CommandError> {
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
    /// Asks for a QR code instead of sending a phone number (#144). The code
    /// is then in the snapshot, and TDLib renews it.
    SignInQr {
        generation: u64,
    },
    /// Gives up the QR code: the session begins again and asks for a phone
    /// number, which TDLib does not take while it waits for the scan.
    SignInPhone {
        generation: u64,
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
    /// Takes back one of them while its files are still being read (#139):
    /// answered at once, the rest is told by the upload itself.
    CancelImport {
        import: gramvault_domain::JobId,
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
    /// The exports going on, for the page where they are started.
    Exports,
    /// Stops one of them; the files written stay.
    CancelExport {
        export: Uuid,
    },
    /// Whether the user lets GramVault read their Saved Messages. Nothing of
    /// them is read until told so; turning it off cancels the import. Set by
    /// the window from Settings. With `auto` the files that come from then on
    /// are imported by themselves into that archive, while it is open.
    ReadSaved {
        on: bool,
        #[serde(default)]
        auto: Option<crate::vault::AutoSaved>,
    },
    /// Whether the user lets GramVault read the chats they choose: the same as
    /// `ReadSaved`, for `ListChats` and the commands with a `chat`.
    ReadChats {
        on: bool,
    },
    /// Every chat a file can come from, in the order of the user: not the
    /// secret ones, the Saved Messages and the archives this PC knows.
    ListChats,
    /// The files found by themselves, that wait for the window to name them
    /// and to start their import with `auto`.
    NewSaved {
        vault_id: VaultId,
    },
    /// Files of the user's Saved Messages, or of `chat`, newest first, from
    /// before the message `before`. Reads only, and marks nothing as read.
    SavedFiles {
        #[serde(default)]
        chat: Option<i64>,
        #[serde(default)]
        wanted: gramvault_telegram::saved::Wanted,
        #[serde(default)]
        before: Option<i64>,
    },
    /// Looks for the small pictures of the files in some of those messages, as
    /// `OpenPictures` does: the window takes them from
    /// [`DriverSink::saved_pictures`].
    OpenSavedPictures {
        #[serde(default)]
        chat: Option<i64>,
        messages: Vec<i64>,
    },
    /// Has the small photos of these chats fetched: the window takes them
    /// from [`DriverSink::chat_photos`].
    OpenChatPhotos {
        chats: Vec<i64>,
    },
    /// Brings the chosen ones into the archive, below `parent`, beside the
    /// other commands. More can be added. Without it they go into the folder
    /// at the top with one of the names `own`, made with the first of them if
    /// there is none, or at the top itself without names.
    StartSaved {
        vault_id: VaultId,
        /// Where the messages are; None for the Saved Messages.
        #[serde(default)]
        chat: Option<i64>,
        #[serde(default)]
        parent: Option<NodeId>,
        #[serde(default)]
        own: Vec<gramvault_domain::LogicalName>,
        /// They are of those of `NewSaved`: only a failure is worth telling.
        #[serde(default)]
        auto: bool,
        files: Vec<crate::vault::SavedChoice>,
    },
    /// Until the user goes on with it, also across a restart.
    PauseSaved {
        vault_id: VaultId,
        paused: bool,
    },
    /// The files already in the archive stay.
    CancelSaved {
        vault_id: VaultId,
    },
    /// Every file of that import, for the window that shows them.
    SavedStatus,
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
    pub(super) fn leaves_archive(&self) -> bool {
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
    #[error("the user did not let the Saved Messages be read")]
    SavedMessagesOff,
    #[error("the user did not let their chats be read")]
    ChatsOff,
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
            Self::SignInQr { .. } => "sign_in_qr",
            Self::SignInPhone { .. } => "sign_in_phone",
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
            Self::CancelImport { .. } => "cancel_import",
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
            Self::Exports => "exports",
            Self::CancelExport { .. } => "cancel_export",
            Self::ReadSaved { .. } => "read_saved",
            Self::ReadChats { .. } => "read_chats",
            Self::ListChats => "list_chats",
            Self::SavedFiles { .. } => "saved_files",
            Self::OpenSavedPictures { .. } => "open_saved_pictures",
            Self::OpenChatPhotos { .. } => "open_chat_photos",
            Self::StartSaved { .. } => "start_saved",
            Self::PauseSaved { .. } => "pause_saved",
            Self::CancelSaved { .. } => "cancel_saved",
            Self::SavedStatus => "saved_status",
            Self::NewSaved { .. } => "new_saved",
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
            Self::StartSaved { files, .. }
                if files.is_empty() || files.len() > crate::vault::MAX_DROPPED =>
            {
                Err(CommandError::DroppedItems)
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
            Self::OpenSavedPictures { messages, .. }
                if messages.is_empty() || messages.len() > crate::previews::MAX_ASKED =>
            {
                Err(CommandError::NoSelection)
            }
            Self::OpenChatPhotos { chats }
                if chats.is_empty() || chats.len() > MAX_CHANNEL_PAGE =>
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

    /// Commands sent by the window or by a synced folder on their own: nobody
    /// waits for their answer, so they do not cut short the wait for a
    /// confirmation from Telegram.
    pub(super) fn can_wait(&self) -> bool {
        matches!(
            self,
            Self::VaultStatus
                | Self::Transfers
                | Self::LeftOut
                | Self::Exports
                | Self::SavedStatus
                | Self::NewSaved { .. }
                | Self::CheckStatus
                | Self::CheckpointStatus
                | Self::StorageSpace
                | Self::CacheUsage
                | Self::AutoCheckpoint { .. }
                | Self::AutoCheck { .. }
                | Self::OpenPictures { .. }
                | Self::OpenSavedPictures { .. }
                | Self::OpenChatPhotos { .. }
                | Self::SyncStep { .. }
                | Self::UploadVersion { .. }
        )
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
                | Self::Exports
                | Self::CancelExport { .. }
                | Self::CancelImport { .. }
                | Self::ReadSaved { .. }
                | Self::ReadChats { .. }
                | Self::PauseSaved { .. }
                | Self::CancelSaved { .. }
                | Self::SavedStatus
                | Self::NewSaved { .. }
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

    /// The chat whose files a command reads: Some(None) for the Saved Messages.
    pub(super) fn reads_chat(&self) -> Option<Option<i64>> {
        match self {
            Self::SavedFiles { chat, .. }
            | Self::OpenSavedPictures { chat, .. }
            | Self::StartSaved { chat, .. } => Some(*chat),
            Self::NewSaved { .. } => Some(None),
            _ => None,
        }
    }

    /// Why a command may not read what it reads, or go on with it.
    pub(super) fn kept_out(&self, allowed: Allowed) -> Option<CommandError> {
        let on = |source| allowed.of(source) == Some(true);
        let source = match self {
            Self::ListChats => Source::Chats,
            // Of either: what may not be read is not in the import.
            Self::PauseSaved { paused: false, .. } if on(Source::Chats) => return None,
            Self::PauseSaved { paused: false, .. } => Source::SavedMessages,
            _ => Source::of(self.reads_chat()?),
        };
        (!on(source)).then_some(match source {
            Source::SavedMessages => CommandError::SavedMessagesOff,
            Source::Chats => CommandError::ChatsOff,
        })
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
                | Self::CancelSaved { .. }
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
