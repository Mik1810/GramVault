//! The archive checks (#124) against the fake channel.
use super::{usecases_flow::settle, *};
use gramvault_app::{
    recovery::{ArchiveCheck, CheckScope, CheckStep, RecoveryError},
    transfers::{Stager, UploadService},
};
use gramvault_catalog::checks::CheckStatus;
use gramvault_protocol::scalars::RemoteLocator;

/// A file on the channel, holding its own name.
async fn add(rig: &Rig, name: &str) -> RemoteLocator {
    let root = rig.path("staging-files");
    fs::create_dir_all(&root).unwrap();
    let source = rig.path(name);
    fs::write(&source, name).unwrap();
    let node = NodeId::new_random();
    UploadService::new(
        rig.catalog.handle(),
        rig.seed.vault_id,
        Stager::new(root, 1 << 22, 0, 1 << 20).unwrap(),
    )
    .submit(Intention::new(
        Command {
            operation_id: OperationId::new_random(),
            vault_id: rig.seed.vault_id,
            action: Action::CreateFile {
                node_id: node,
                parent_id: rig.seed.root_id,
                name: LogicalName::new(name).unwrap(),
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
        },
        DataPlan::Upload { source },
    ))
    .await
    .unwrap();
    settle(rig).await;
    let handle = rig.catalog.handle();
    let content = handle.node_content(rig.seed.vault_id, node).await.unwrap();
    content.copies[0].locator
}

async fn archive(names: &[String]) -> (Rig, Vec<RemoteLocator>) {
    let rig = Rig::new().await;
    let mut places = Vec::new();
    for name in names {
        places.push(add(&rig, name).await);
    }
    (rig, places)
}

async fn three() -> (Rig, Vec<RemoteLocator>) {
    archive(&["a.txt", "b.txt", "c.txt"].map(String::from)).await
}

fn check(rig: &Rig, scope: CheckScope) -> ArchiveCheck {
    ArchiveCheck::new(rig.catalog.handle(), rig.seed.vault_id, rig.chat(), scope)
}

async fn finish(rig: &Rig, mut job: ArchiveCheck) -> Result<CheckStatus, RecoveryError> {
    let work = rig.path("check-work");
    fs::create_dir_all(&work).unwrap();
    while job.step(&rig.fake, &work).await? != CheckStep::Done {}
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0, "nothing is kept");
    Ok(status(rig).await)
}

async fn status(rig: &Rig) -> CheckStatus {
    rig.catalog
        .handle()
        .check_status(rig.seed.vault_id)
        .await
        .unwrap()
}

/// The defect: a file seen once, then deleted while GramVault was closed, so
/// that no update told of it.
#[tokio::test]
async fn a_file_deleted_while_closed_is_found_missing_and_others_are_not() {
    let (rig, places) = three().await;
    let first = finish(&rig, check(&rig, CheckScope::Quick)).await.unwrap();
    assert_eq!((first.presence.unwrap().files, first.missing.count), (3, 0));
    let catalog = first.catalog.unwrap();
    assert!(catalog.finished_at.is_some() && catalog.detail.contains("\"ok\":true"));
    assert!(first.content.is_none(), "a quick check reads no content");

    rig.fake.delete(places[1]);
    let second = finish(&rig, check(&rig, CheckScope::Quick)).await.unwrap();
    assert_eq!(second.missing.names, ["b.txt"]);
    assert_eq!(second.presence_unchecked, 0);
    assert_eq!(second.presence.unwrap().files, 2);
}

/// More documents than one answer names: those left out are asked about one
/// by one, and none of them is called missing.
#[tokio::test]
async fn a_channel_longer_than_one_answer_is_checked_whole() {
    let names: Vec<String> = (0..40).map(|i| format!("{i:02}.txt")).collect();
    let (rig, places) = archive(&names).await;
    rig.fake.delete(places[7]);
    rig.fake.delete(places[39]);
    let found = finish(&rig, check(&rig, CheckScope::Presence).with_positions(6))
        .await
        .unwrap();
    assert_eq!(found.missing.names, ["07.txt", "39.txt"]);
    assert_eq!(found.presence_unchecked, 0);
    assert_eq!(found.presence.unwrap().files, 38);
    // Each answer names some of those still to come.
    let asked = rig.fake.position_requests();
    assert!((5..40).contains(&asked), "{asked}");
}

#[tokio::test]
async fn a_network_lost_halfway_leaves_files_unchecked_never_missing() {
    let names: Vec<String> = (0..30).map(|i| format!("{i:02}.txt")).collect();
    let (rig, places) = archive(&names).await;
    rig.fake.delete(places[29]);
    rig.fake.lose_network_after(2, 1000);
    let found = finish(&rig, check(&rig, CheckScope::Quick).with_positions(5))
        .await
        .unwrap();
    assert_eq!(found.missing.count, 0);
    assert!(found.presence_unchecked > 10, "{found:?}");
    let seen = found.presence.unwrap().files;
    assert_eq!(seen + found.presence_unchecked, 30);

    // Without any answer the earlier result stays as it was.
    let before = status(&rig).await;
    assert!(matches!(
        finish(&rig, check(&rig, CheckScope::Presence)).await,
        Err(RecoveryError::Unavailable)
    ));
    assert_eq!(status(&rig).await, before);

    rig.fake.lose_network_after(0, 0);
    let again = finish(&rig, check(&rig, CheckScope::Presence))
        .await
        .unwrap();
    assert_eq!(again.missing.names, ["29.txt"]);
    assert_eq!(again.presence_unchecked, 0);
}

#[tokio::test]
async fn lost_access_ends_the_check_and_says_nothing_of_the_files() {
    let (rig, _) = three().await;
    rig.fake.deny(true);
    assert!(matches!(
        finish(&rig, check(&rig, CheckScope::Full)).await,
        Err(RecoveryError::Denied)
    ));
    let found = status(&rig).await;
    assert!(found.presence.is_none());
    assert_eq!((found.missing.count, found.damaged.count), (0, 0));
}

#[tokio::test]
async fn a_full_check_finds_altered_bytes_and_a_stopped_one_goes_on() {
    let (rig, places) = three().await;
    rig.fake.alter(places[2]);
    let found = finish(&rig, check(&rig, CheckScope::Full)).await.unwrap();
    assert_eq!(found.damaged.names, ["c.txt"]);
    assert_eq!((found.verified, found.content_unchecked), (2, 0));
    assert_eq!(found.bytes, 15);
    assert!(found.content.unwrap().finished_at.is_some());

    // One more file: only that is left to read.
    add(&rig, "later.txt").await;
    let left = status(&rig).await;
    assert_eq!(
        (left.content_unchecked, left.content_unchecked_bytes),
        (1, 9)
    );
    let read = rig.fake.downloads();
    let rest = finish(&rig, check(&rig, CheckScope::Unverified))
        .await
        .unwrap();
    assert_eq!((rest.verified, rest.damaged.count), (3, 1));
    assert_eq!(rig.fake.downloads() - read, 1);
}

#[tokio::test]
async fn a_presence_check_stopped_halfway_leaves_the_earlier_result() {
    let names: Vec<String> = (0..20).map(|i| format!("{i:02}.txt")).collect();
    let (rig, places) = archive(&names).await;
    let before = finish(&rig, check(&rig, CheckScope::Quick)).await.unwrap();
    rig.fake.delete(places[0]);
    let mut job = check(&rig, CheckScope::Quick).with_positions(3);
    job.step(&rig.fake, &rig.path("check-work")).await.unwrap();
    job.step(&rig.fake, &rig.path("check-work")).await.unwrap();
    drop(job);
    let after = status(&rig).await;
    assert_eq!(after.presence.as_ref(), before.presence.as_ref());
    assert!(after.presence.unwrap().finished_unix.is_some());
}

#[tokio::test]
async fn access_lost_halfway_goes_on_when_it_is_back() {
    let (rig, places) = three().await;
    rig.fake.delete(places[0]);
    let work = rig.path("check-work");
    fs::create_dir_all(&work).unwrap();
    let mut job = check(&rig, CheckScope::Full);
    assert_eq!(
        job.step(&rig.fake, &work).await.unwrap(),
        CheckStep::Working
    );
    rig.fake.deny(true);
    for _ in 0..2 {
        assert!(matches!(
            job.step(&rig.fake, &work).await,
            Err(RecoveryError::Denied)
        ));
    }
    assert_eq!(status(&rig).await.missing.count, 0);
    rig.fake.deny(false);
    let found = finish(&rig, job).await.unwrap();
    assert_eq!(found.missing.names, ["a.txt"]);
    assert_eq!((found.verified, found.content_unchecked), (2, 0));
}

/// Marked missing already: only the channel, asked by name, says otherwise.
#[tokio::test]
async fn a_deletion_noted_during_the_check_stays() {
    let (rig, places) = three().await;
    let work = rig.path("check-work");
    fs::create_dir_all(&work).unwrap();
    let mut job = check(&rig, CheckScope::Presence);
    rig.fake.delete(places[0]);
    rig.catalog
        .handle()
        .mark_remote(
            rig.seed.vault_id,
            places[0],
            gramvault_catalog::queries::RemoteAvailability::Missing,
            time(),
        )
        .await
        .unwrap();
    while job.step(&rig.fake, &work).await.unwrap() != CheckStep::Done {}
    assert_eq!(status(&rig).await.missing.names, ["a.txt"]);
}
