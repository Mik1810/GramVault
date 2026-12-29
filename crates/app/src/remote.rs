//! Document transport shared by the committer and the recovery test harness.
use crate::committer::{EventDocument, EventTransport, SendOutcome};
use gramvault_protocol::scalars::{ChatId, MessageId, RemoteLocator};
use serde::{Deserialize, Serialize};
use std::{future::Future, path::PathBuf, pin::Pin, task::Poll};

pub struct Document {
    pub chat: ChatId,
    pub caption: String,
    pub source: DocumentSource,
    /// File name shown in Telegram for a data document (the user's original
    /// name), so the channel stays readable without GramVault. Control
    /// documents keep their own names.
    pub name: Option<String>,
    /// The user's own file, for its small picture (#121) when the document
    /// is only the first part of it.
    pub whole: Option<PathBuf>,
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

/// Documents of a channel, newest first (#124).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentPositions {
    /// How many the whole channel has.
    pub total: u64,
    pub messages: Vec<MessageId>,
}

/// A document whose bytes on the channel are to be compared (#124).
#[derive(Debug, Clone, Copy)]
pub struct VerifyRequest {
    pub locator: RemoteLocator,
    pub size: u64,
    pub sha256: gramvault_domain::Hash256,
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
    /// The documents the server has now, from `newest` (included) back, or
    /// from the last one. The first is always given; beyond `limit` the
    /// others are spread over the rest. Never answered from this PC.
    fn document_positions(
        &self,
        _chat: ChatId,
        _newest: Option<MessageId>,
        _limit: u16,
    ) -> impl Future<Output = Result<DocumentPositions, RemoteError>> + Send {
        async { Err(RemoteError::Unavailable) }
    }
    /// Downloads a document again and says whether its bytes are the
    /// expected ones; nothing of it stays, and a copy already on this PC does
    /// not count. A large one is `RemoteError::InProgress` until it was all
    /// downloaded and compared: ask again.
    fn verify_document(
        &self,
        request: VerifyRequest,
        work: &std::path::Path,
    ) -> impl Future<Output = Result<bool, RemoteError>> + Send {
        async move {
            let path = work.join("document");
            let _ = std::fs::remove_file(&path);
            self.download_document(request.locator, path.clone(), u64::MAX)
                .await?;
            let matches = crate::transfers::same_content(&path, request.size, request.sha256);
            let _ = std::fs::remove_file(&path);
            matches.map_err(|_| RemoteError::Unavailable)
        }
    }
    /// Gives up the document [`Self::verify_document`] was going on with.
    fn abandon_verify(&self) -> impl Future<Output = ()> + Send {
        async {}
    }
    /// Materializes a new file at an exclusive caller-selected staging path.
    fn download_document(
        &self,
        locator: RemoteLocator,
        staging: PathBuf,
        max_bytes: u64,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send;
    /// The bytes [`Self::download_document`] gave were checked and are where
    /// they belong, or are of no use: a copy the backend kept can go.
    fn release_document(&self, _locator: RemoteLocator) -> impl Future<Output = ()> + Send {
        async {}
    }
    /// Several documents, each into its own staging path, with one result
    /// per item in the order given (#65). By default they download
    /// together; a backend that holds one session overrides it.
    fn download_documents(
        &self,
        items: Vec<(RemoteLocator, PathBuf)>,
        max_bytes: u64,
    ) -> impl Future<Output = Vec<Result<(), RemoteError>>> + Send {
        join_all(
            items
                .into_iter()
                .map(move |(locator, staging)| self.download_document(locator, staging, max_bytes)),
        )
    }
    /// Reads a bounded batch of observations starting at a durable caller offset.
    /// The offset advances by the number of returned entries.
    fn observe_updates(
        &self,
        offset: usize,
        limit: u16,
    ) -> impl Future<Output = Result<Vec<RemoteUpdate>, RemoteError>> + Send;
    /// True when a pending request was removed before publication, false when
    /// nothing is being sent any more: it arrived, failed or is gone. An error
    /// leaves it unknown. The caption tells the document: a temporary id is
    /// given again to others after a restart, and is 0 when never heard of.
    fn cancel(
        &self,
        chat: ChatId,
        temporary_message_id: i64,
        caption: &str,
    ) -> impl Future<Output = Result<bool, RemoteError>> + Send;
    /// Deletes one document of a superseded checkpoint from the channel, for
    /// everyone (#65). The message is read first and deleted only when its
    /// marker is the expected one of this vault: the root of `checkpoint`
    /// when `part` is `None`, else that part. True when deleted, false when
    /// it is gone or not the expected document (left alone). A backend that
    /// cannot delete refuses.
    fn delete_checkpoint_document(
        &self,
        _locator: RemoteLocator,
        _checkpoint: gramvault_protocol::scalars::WireId,
        _part: Option<u64>,
    ) -> impl Future<Output = Result<bool, RemoteError>> + Send {
        async { Err(RemoteError::Denied) }
    }
    /// For the progress bar only: the part of a file in parts (#87) about to
    /// be downloaded, or `None` once the file is done. Ignored by default.
    fn download_frame(
        &self,
        _frame: Option<crate::transfer_progress::Frame>,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }
}

/// A future of `join_all` and its output once it is ready.
type Slot<F> = (Pin<Box<F>>, Option<<F as Future>::Output>);

/// Runs the futures together and returns their outputs in their order.
pub(crate) async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut slots: Vec<Slot<F>> = futures
        .into_iter()
        .map(|future| (Box::pin(future), None))
        .collect();
    std::future::poll_fn(|context| {
        let mut waiting = false;
        for (future, output) in &mut slots {
            if output.is_none() {
                match future.as_mut().poll(context) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    slots.into_iter().filter_map(|(_, output)| output).collect()
}

impl<T: RemoteBackend> EventTransport for T {
    fn send_event(&self, event: EventDocument) -> impl Future<Output = SendOutcome> + Send {
        self.send_document(Document {
            chat: event.chat,
            caption: event.caption,
            source: DocumentSource::Control(event.bytes),
            name: None,
            whole: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::join_all;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn join_all_runs_together_and_keeps_the_order() {
        let started = Instant::now();
        let outputs = join_all([120_u64, 40, 80].map(|ms| async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            ms
        }))
        .await;
        // They finish 40, 80, 120 and come back in the order given; together
        // they take about the longest, far less than the 240 ms of the sum.
        assert_eq!(outputs, vec![120, 40, 80]);
        assert!(started.elapsed() < Duration::from_millis(220));
    }
}
