use super::*;
use gramvault_platform::lock::{LockError, WriterLock};
use std::sync::mpsc as std_mpsc;

#[tokio::test]
async fn actor_owns_real_lock_and_cloned_handles_cannot_keep_writer_after_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.sqlite3");
    let guard = WriterLock::acquire(dir.path()).unwrap();
    let catalog = Catalog::open_with_guard(
        CatalogOptions::new(path.clone(), dir.path().join("backups")),
        guard,
    )
    .unwrap();
    let handle = catalog.handle();
    assert!(matches!(
        WriterLock::acquire(dir.path()),
        Err(LockError::AlreadyRunning)
    ));
    assert_eq!(
        handle.info().await.unwrap().schema_version,
        crate::migrations::SCHEMA_VERSION
    );
    let seed = crate::tests::seed();
    handle.create_local_vault(seed.clone()).await.unwrap();
    let id = NodeId::new_random();
    handle
        .materialize_directory(
            seed.vault_id,
            id,
            seed.root_id,
            LogicalName::new("example").unwrap(),
        )
        .await
        .unwrap();
    assert!(handle.node(seed.vault_id, id).await.unwrap().is_some());
    let page = handle
        .children(
            queries::children::ChildrenQuery::new(seed.vault_id, seed.root_id),
            None,
        )
        .await
        .unwrap();
    assert_eq!(page.items[0].node.id, id);
    let matches = handle
        .search(
            queries::search::SearchQuery::new(seed.vault_id, "EXA").unwrap(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(matches.items[0].node.id, id);
    assert_eq!(
        handle
            .breadcrumb(seed.vault_id, id)
            .await
            .unwrap()
            .nodes
            .len(),
        2
    );
    handle.check_integrity().await.unwrap();
    let _ = handle.checkpoint().await.unwrap();
    catalog.close().unwrap();
    assert!(matches!(handle.info().await, Err(CatalogError::Closed)));
    let guard = WriterLock::acquire(dir.path()).unwrap();
    let reopened =
        Catalog::open_with_guard(CatalogOptions::new(path, dir.path().join("backups")), guard)
            .unwrap();
    assert!(
        reopened
            .handle()
            .node(seed.vault_id, id)
            .await
            .unwrap()
            .is_some()
    );
    reopened.close().unwrap();
}

#[tokio::test]
async fn full_queue_reports_busy_and_shutdown_drops_pending_replies() {
    let dir = tempfile::tempdir().unwrap();
    let mut options =
        CatalogOptions::new(dir.path().join("db.sqlite3"), dir.path().join("backups"));
    options.queue_capacity = 1;
    let catalog =
        Catalog::open_with_guard(options, WriterLock::acquire(dir.path()).unwrap()).unwrap();
    let handle = catalog.handle();
    let (entered, ready) = std_mpsc::sync_channel(1);
    let (resume, release) = std_mpsc::channel();
    handle
        .sender
        .try_send(Request::Barrier(entered, release))
        .unwrap();
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    let (reply, pending) = oneshot::channel();
    handle.sender.try_send(Request::Info(reply)).unwrap();
    assert!(matches!(handle.info().await, Err(CatalogError::Busy)));
    let stop = catalog.handle.stop.clone();
    let closer = std::thread::spawn(move || catalog.close());
    while !stop.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    resume.send(()).unwrap();
    closer.join().unwrap().unwrap();
    assert!(pending.await.is_err());
    assert!(matches!(handle.info().await, Err(CatalogError::Closed)));
    assert!(WriterLock::acquire(dir.path()).is_ok());
}
