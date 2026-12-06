use super::*;
use gramvault_catalog::{Catalog, CatalogOptions, VaultSeed, queries::PageSize};
use gramvault_domain::{Hash256, LogicalName, NodeId, VaultId, VaultPolicy, WriterId};
use gramvault_platform::lock::WriterLock;

#[tokio::test]
async fn new_input_and_cancel_supersede_old_pages_and_foreign_tickets_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open_with_guard(
        CatalogOptions::new(
            dir.path().join("catalog.sqlite3"),
            dir.path().join("backups"),
        ),
        WriterLock::acquire(dir.path()).unwrap(),
    )
    .unwrap();
    let handle = catalog.handle();
    let vault = VaultId::new_random();
    let root = NodeId::new_random();
    handle
        .create_local_vault(VaultSeed {
            vault_id: vault,
            account_id: 1,
            chat_id: -100123,
            root_id: root,
            writer_id: WriterId::new_random(),
            genesis_hash: Hash256::from_bytes([0; 32]),
            policy: VaultPolicy::default(),
            recipient_sha256: None,
        })
        .await
        .unwrap();
    for name in ["A1", "A2"] {
        handle
            .materialize_directory(
                vault,
                NodeId::new_random(),
                root,
                LogicalName::new(name).unwrap(),
            )
            .await
            .unwrap();
    }
    let controller = SearchController::new(handle.clone());
    let mut query = SearchQuery::new(vault, "a").unwrap();
    query.limit = PageSize::new(1).unwrap();
    let old = controller.schedule(query.clone()).unwrap();
    let ticket = controller.schedule(query.clone()).unwrap();
    assert!(matches!(
        controller.execute(old, None).await,
        Err(CatalogError::Superseded)
    ));
    let page = controller.execute(ticket.clone(), None).await.unwrap();
    assert_eq!(page.page.items.len(), 1);
    assert!(controller.is_current(page.generation));
    let last = controller
        .execute(ticket.clone(), page.page.next)
        .await
        .unwrap();
    assert_eq!(last.page.items.len(), 1);
    assert!(last.page.next.is_none());
    let foreign = SearchController::new(handle);
    assert!(matches!(
        foreign.execute(ticket.clone(), None).await,
        Err(CatalogError::InvalidOptions)
    ));
    controller.cancel().unwrap();
    assert!(!controller.is_current(page.generation));
    assert!(matches!(
        controller.execute(ticket, None).await,
        Err(CatalogError::Superseded)
    ));
    catalog.close().unwrap();
}

#[tokio::test]
async fn debounce_defers_sql_and_ignores_input_replaced_while_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open_with_guard(
        CatalogOptions::new(
            dir.path().join("catalog.sqlite3"),
            dir.path().join("backups"),
        ),
        WriterLock::acquire(dir.path()).unwrap(),
    )
    .unwrap();
    let controller = SearchController::new(catalog.handle());
    let ticket = controller
        .schedule(SearchQuery::new(VaultId::new_random(), "").unwrap())
        .unwrap();
    let future = controller.execute(ticket, None);
    tokio::pin!(future);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut future)
            .await
            .is_err()
    );
    controller.cancel().unwrap();
    assert!(matches!(future.await, Err(CatalogError::Superseded)));
    // Closing the actor makes any accidental SQL submission observable as Closed.
    catalog.close().unwrap();
    let ticket = controller
        .schedule(SearchQuery::new(VaultId::new_random(), "").unwrap())
        .unwrap();
    let future = controller.execute(ticket, None);
    tokio::pin!(future);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut future)
            .await
            .is_err()
    );
    assert!(matches!(future.await, Err(CatalogError::Closed)));
}
