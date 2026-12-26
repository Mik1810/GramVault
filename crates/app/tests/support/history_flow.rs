use super::*;
use gramvault_app::{
    recovery::{HistoryScanner, Lookup, ScanProgress},
    remote::RemoteMessage,
};
use gramvault_catalog::history::{MarkerType, Validation};
use gramvault_protocol::scalars::MessageId;

#[derive(Clone, Copy)]
enum Shape {
    /// Ignores the cursor and always returns the newest page.
    Repeat,
    /// Leaves one message out of every history page.
    Hide(MessageId),
    /// Refuses direct reads.
    DenyFetch,
}

struct Shaped<'a> {
    fake: &'a Fake,
    shape: Shape,
}

impl RemoteBackend for Shaped<'_> {
    async fn send_document(&self, document: Document) -> SendOutcome {
        self.fake.send_document(document).await
    }
    async fn fetch_message(&self, locator: RemoteLocator) -> Result<RemoteMessage, RemoteError> {
        if matches!(self.shape, Shape::DenyFetch) {
            return Err(RemoteError::Denied);
        }
        self.fake.fetch_message(locator).await
    }
    async fn history_page(
        &self,
        chat: ChatId,
        before: Option<MessageId>,
        limit: u16,
    ) -> Result<Vec<RemoteMessage>, RemoteError> {
        match self.shape {
            Shape::Repeat => self.fake.history_page(chat, None, limit).await,
            Shape::Hide(hidden) => Ok(self
                .fake
                .history_page(chat, before, limit.saturating_add(1))
                .await?
                .into_iter()
                .filter(|m| m.locator.message_id != hidden)
                .take(usize::from(limit))
                .collect()),
            Shape::DenyFetch => self.fake.history_page(chat, before, limit).await,
        }
    }
    async fn download_document(
        &self,
        locator: RemoteLocator,
        staging: PathBuf,
        max_bytes: u64,
    ) -> Result<(), RemoteError> {
        self.fake
            .download_document(locator, staging, max_bytes)
            .await
    }
    async fn observe_updates(
        &self,
        offset: usize,
        limit: u16,
    ) -> Result<Vec<RemoteUpdate>, RemoteError> {
        self.fake.observe_updates(offset, limit).await
    }
    async fn cancel(
        &self,
        chat: ChatId,
        temporary_message_id: i64,
        caption: &str,
    ) -> Result<bool, RemoteError> {
        self.fake.cancel(chat, temporary_message_id, caption).await
    }
}

/// Publishes a chain of `count` directory events and returns their remotes.
async fn chain(
    rig: &Rig,
    count: u64,
    start: u64,
    mut previous: Hash256,
) -> (Vec<RemoteLocator>, Hash256) {
    let mut remotes = Vec::new();
    for seq in start..start + count {
        let event = directory_event(rig, seq, previous, &format!("folder {seq}"));
        previous = event.encode().unwrap().event_hash.into();
        remotes.push(publish_event(rig, &event).await);
    }
    (remotes, previous)
}

fn scanner(rig: &Rig) -> HistoryScanner {
    HistoryScanner::new(rig.catalog.handle(), rig.seed.vault_id, rig.chat()).with_page_limit(2)
}

async fn head(rig: &Rig) -> u64 {
    rig.catalog
        .handle()
        .vault(rig.seed.vault_id)
        .await
        .unwrap()
        .head_seq
}

async fn observed(rig: &Rig, marker: MarkerType) -> Vec<i64> {
    rig.catalog
        .handle()
        .observations(rig.seed.vault_id, marker, None, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .map(|o| o.locator.message_id.get())
        .collect()
}

#[tokio::test]
async fn newest_first_short_pages_replay_in_seq_order_and_foreign_documents_change_nothing() {
    let rig = Rig::new().await;
    let (first, previous) = chain(&rig, 2, 1, rig.seed.genesis_hash).await;
    rig.control("holiday photo.jpg".into(), b"not ours".to_vec())
        .await;
    let fake_marker = Marker::Event {
        vault_id: rig.seed.vault_id.into(),
        operation_id: OperationId::new_random().into(),
        seq: WireInt::new(3).unwrap(),
    }
    .to_string();
    rig.control(fake_marker, b"{not an event}".to_vec()).await;
    rig.control("GV1 EVENT broken".into(), b"x".to_vec()).await;
    let (rest, _) = chain(&rig, 3, 3, previous).await;

    let progress = scanner(&rig).scan(&rig.fake, 100).await.unwrap();
    assert!(
        matches!(progress, ScanProgress::Complete { observed: 8, .. }),
        "{progress:?}"
    );
    assert_eq!(observed(&rig, MarkerType::Event).await.len(), 6);
    assert_eq!(
        observed(&rig, MarkerType::External).await.len(),
        1,
        "to organize"
    );
    assert_eq!(observed(&rig, MarkerType::Invalid).await.len(), 1);
    assert_eq!(head(&rig).await, 0, "observations alone mutate nothing");

    let report = scanner(&rig)
        .replay(&rig.fake, &rig.path("recovery-work"))
        .await
        .unwrap();
    assert_eq!(report.applied, 5);
    assert_eq!(report.invalid, 1);
    assert_eq!(head(&rig).await, 5);
    let children = rig
        .catalog
        .handle()
        .children(
            gramvault_catalog::queries::children::ChildrenQuery::new(
                rig.seed.vault_id,
                rig.seed.root_id,
            ),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        children.items.len(),
        5,
        "external and fake documents add no node"
    );
    let invalid = rig
        .catalog
        .handle()
        .observations(
            rig.seed.vault_id,
            MarkerType::Event,
            Some(Validation::Invalid),
            0,
            10,
        )
        .await
        .unwrap();
    assert_eq!(invalid.len(), 1);
    assert!(!first.contains(&invalid[0].locator) && !rest.contains(&invalid[0].locator));
}

#[tokio::test]
async fn a_crash_between_pages_skips_nothing_and_new_messages_wait_for_catch_up() {
    let rig = Rig::new().await;
    let (remotes, previous) = chain(&rig, 6, 1, rig.seed.genesis_hash).await;
    assert!(matches!(
        scanner(&rig).scan(&rig.fake, 1).await.unwrap(),
        ScanProgress::Partial {
            pages: 1,
            observed: 2
        }
    ));
    let rig = rig.reopen();
    // The history grows while the scan is interrupted.
    let (late, _) = chain(&rig, 1, 7, previous).await;
    assert!(matches!(
        scanner(&rig).scan(&rig.fake, 100).await.unwrap(),
        ScanProgress::Complete { .. }
    ));
    let mut expected: Vec<_> = remotes.iter().map(|r| r.message_id.get()).collect();
    expected.sort();
    assert_eq!(
        observed(&rig, MarkerType::Event).await,
        expected,
        "no page skipped"
    );
    let work = rig.path("recovery-work");
    scanner(&rig).replay(&rig.fake, &work).await.unwrap();
    assert_eq!(head(&rig).await, 6);
    // Catch-up: a new generation observes the late message.
    scanner(&rig).scan(&rig.fake, 100).await.unwrap();
    assert!(
        observed(&rig, MarkerType::Event)
            .await
            .contains(&late[0].message_id.get())
    );
    scanner(&rig).replay(&rig.fake, &work).await.unwrap();
    assert_eq!(head(&rig).await, 7);
}

#[tokio::test]
async fn overlap_only_pages_are_no_progress_and_lookup_distinguishes_outcomes() {
    let rig = Rig::new().await;
    let (remotes, _) = chain(&rig, 5, 1, rig.seed.genesis_hash).await;
    let repeat = Shaped {
        fake: &rig.fake,
        shape: Shape::Repeat,
    };
    let progress = scanner(&rig).scan(&repeat, 10).await.unwrap();
    assert!(
        matches!(progress, ScanProgress::NoProgress { .. }),
        "{progress:?}"
    );
    assert_eq!(observed(&rig, MarkerType::Event).await.len(), 2);

    // A message missing from pagination is still reachable by its reference.
    let hidden = Shaped {
        fake: &rig.fake,
        shape: Shape::Hide(remotes[0].message_id),
    };
    let found = scanner(&rig).lookup(&hidden, remotes[0]).await;
    assert!(matches!(found, Lookup::Found(m) if m.locator == remotes[0]));
    rig.fake.delete(remotes[1]);
    assert_eq!(
        scanner(&rig).lookup(&rig.fake, remotes[1]).await,
        Lookup::Missing
    );
    let denied = Shaped {
        fake: &rig.fake,
        shape: Shape::DenyFetch,
    };
    assert_eq!(
        scanner(&rig).lookup(&denied, remotes[2]).await,
        Lookup::Denied
    );
    let elsewhere = RemoteLocator {
        chat_id: ChatId::new(-999).unwrap(),
        message_id: remotes[2].message_id,
    };
    assert_eq!(
        scanner(&rig).lookup(&rig.fake, elsewhere).await,
        Lookup::Denied
    );
}
