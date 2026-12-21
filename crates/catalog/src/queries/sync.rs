//! What a folder of this PC is compared with before it is synced (#96): the
//! active tree, what the queue already holds and the names in the trash.
use super::tree::{TreeEntry, tree};
use crate::{CatalogError, outbox};
use gramvault_domain::{LogicalName, NodeId, VaultId};
use rusqlite::{Connection, params};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncView {
    pub root: NodeId,
    pub tree: Vec<TreeEntry>,
    /// Operations not yet confirmed.
    pub pending: Vec<outbox::PendingClaim>,
    /// Folder and name of every entry in the trash.
    pub trashed: Vec<(NodeId, LogicalName)>,
}

pub(crate) fn view(conn: &Connection, vault: VaultId) -> Result<SyncView, CatalogError> {
    let mut statement = conn.prepare_cached(
        "SELECT parent_id,name FROM nodes WHERE vault_id=?1 AND deleted_at IS NOT NULL \
         AND parent_id IS NOT NULL",
    )?;
    let mut rows = statement.query(params![vault.as_bytes()])?;
    let mut trashed = Vec::new();
    while let Some(row) = rows.next()? {
        let parent = NodeId::from_bytes(super::bytes16(row.get(0)?)?)?;
        trashed.push((parent, LogicalName::new(row.get::<_, String>(1)?)?));
    }
    Ok(SyncView {
        root: super::vault(conn, vault)?.root_id,
        tree: tree(conn, vault)?,
        pending: outbox::pending_claims(conn, vault)?,
        trashed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connection, migrations, transactions};
    use std::time::Duration;

    #[test]
    fn holds_the_tree_the_queue_and_the_names_in_the_trash() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn =
            connection::open(&dir.path().join("c.sqlite3"), Duration::from_millis(100)).unwrap();
        migrations::migrate(
            &mut conn,
            &dir.path().join("backups"),
            Duration::from_secs(10),
            0,
        )
        .unwrap();
        let seed = crate::tests::seed();
        transactions::create_vault(&mut conn, &seed).unwrap();
        let kept = crate::tests::metadata(&seed, "kept.txt");
        transactions::file(&mut conn, &kept).unwrap();
        let mut gone = crate::tests::metadata(&seed, "Gone.txt");
        gone.sha256 = gramvault_domain::Hash256::from_bytes([3; 32]);
        transactions::file(&mut conn, &gone).unwrap();
        conn.execute(
            "UPDATE nodes SET deleted_at='2026-12-04T00:00:00Z' WHERE node_id=?1",
            params![gone.node_id.as_bytes()],
        )
        .unwrap();

        let view = view(&conn, seed.vault_id).unwrap();
        assert_eq!(view.root, seed.root_id);
        assert_eq!(view.tree.len(), 1);
        assert!(view.pending.is_empty());
        assert_eq!(
            view.trashed,
            vec![(seed.root_id, LogicalName::new("Gone.txt").unwrap())]
        );
    }
}
