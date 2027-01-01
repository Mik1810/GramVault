//! What the driver shows of the session and of the open archive.
use super::*;

/// The link of a sign-in by QR code. Whoever confirms it on a phone gives
/// this session their account, so it is never printed.
#[derive(Clone, PartialEq, Serialize)]
pub struct QrLink(String);

impl std::fmt::Debug for QrLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QrLink([REDACTED])")
    }
}

/// What the frontend shows. It holds no channel title, no path and no secret
/// but the code to scan, which is there to be seen.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    /// Authentication state, e.g. `Phone`, `Code`, `Ready`, `Closed`.
    pub state: String,
    pub generation: u64,
    pub code_delivery: Option<String>,
    /// What to show as a QR code, while one waits to be scanned (#144).
    pub qr: Option<QrLink>,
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
    /// Files of the Saved Messages being brought in, until all are.
    pub saved: Option<crate::vault::SavedProgress>,
    /// Uploads whose files are still being read, or taken back (#139).
    pub reading: Vec<crate::vault::ReadingImport>,
    /// The newest of the files that came by themselves and wait for a name.
    pub saved_new: Option<i64>,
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
    pub(super) fn of(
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
            qr: session.auth().qr_link().map(|link| QrLink(link.into())),
            account_verified: session.account_id().is_some(),
            selection: session.selected_channel().map(channel),
            saved_selection: live.saved_selection().map(channel),
            write_authorized: session.destination().is_ok(),
            vault_open: vault.is_some(),
            vault_encrypted: vault.is_some_and(LiveVault::encrypted),
            busy,
            checkpointing: false,
            check: None,
            saved: None,
            reading: Vec::new(),
            saved_new: None,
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
            qr: None,
            account_verified: false,
            selection: None,
            saved_selection: None,
            write_authorized: false,
            vault_open: false,
            vault_encrypted: false,
            busy: None,
            checkpointing: false,
            check: None,
            saved: None,
            reading: Vec::new(),
            saved_new: None,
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

/// Work left in the open vault: queued operations and interrupted jobs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub(super) operations: Option<u64>,
    pub(super) jobs: Option<u64>,
    pub(super) downloads: Option<u64>,
    /// The open copy lost a fork (STORAGE-03): its queued operations.
    pub(super) fork: Option<crate::vault::ForkQueue>,
}

impl Work {
    pub(super) async fn of(vault: Option<&LiveVault>) -> Self {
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
