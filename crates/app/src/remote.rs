//! Document transport shared by the committer and the recovery test harness.
use crate::committer::{EventDocument, EventTransport, SendOutcome};
use gramvault_protocol::scalars::{ChatId, MessageId, RemoteLocator};
use serde::{Deserialize, Serialize};
use std::{future::Future, path::PathBuf};

pub struct Document {
    pub chat: ChatId,
    pub caption: String,
    pub source: DocumentSource,
    /// File name shown in Telegram for a data document (the user's original
    /// name), so the channel stays readable without GramVault. Control
    /// documents keep their own names.
    pub name: Option<String>,
}

pub enum DocumentSource {
    Control(Vec<u8>),
    StagedFile(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMessage {
    pub locator: RemoteLocator,
    pub caption: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteUpdate {
    Confirmed {
        temporary_message_id: i64,
        message: RemoteMessage,
    },
    Deleted(RemoteLocator),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("remote document is missing")]
    Missing,
    #[error("remote access denied")]
    Denied,
    #[error("remote request exceeds its budget")]
    Budget,
    #[error("remote request failed")]
    Unavailable,
    /// A download TDLib keeps running; ask again later (non-waiting mode).
    #[error("transfer still in progress")]
    InProgress,
}

pub trait RemoteBackend: Send + Sync {
    /// A temporary ID or uncertain result provides no final locator.
    fn send_document(&self, document: Document) -> impl Future<Output = SendOutcome> + Send;
    fn fetch_message(
        &self,
        locator: RemoteLocator,
    ) -> impl Future<Output = Result<RemoteMessage, RemoteError>> + Send;
    /// Returns at most `limit` messages, newest first, strictly before the cursor.
    fn history_page(
        &self,
        chat: ChatId,
        before: Option<MessageId>,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<RemoteMessage>, RemoteError>> + Send;
    /// Materializes a new file at an exclusive caller-selected staging path.
    fn download_document(
        &self,
        locator: RemoteLocator,
        staging: PathBuf,
        max_bytes: u64,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send;
    /// Reads a bounded batch of observations starting at a durable caller offset.
    /// The offset advances by the number of returned entries.
    fn observe_updates(
        &self,
        offset: usize,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<RemoteUpdate>, RemoteError>> + Send;
    /// True only when a pending request was removed before publication.
    fn cancel(
        &self,
        chat: ChatId,
        temporary_message_id: i64,
    ) -> impl Future<Output = Result<bool, RemoteError>> + Send;
    /// For the progress bar only: the part of a file in parts (#87) about to
    /// be downloaded, or `None` once the file is done. Ignored by default.
    fn download_frame(
        &self,
        _frame: Option<crate::transfer_progress::Frame>,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }
}

impl<T: RemoteBackend> EventTransport for T {
    fn send_event(&self, event: EventDocument) -> impl Future<Output = SendOutcome> + Send {
        self.send_document(Document {
            chat: event.chat,
            caption: event.caption,
            source: DocumentSource::Control(event.bytes),
            name: None,
        })
    }
}
