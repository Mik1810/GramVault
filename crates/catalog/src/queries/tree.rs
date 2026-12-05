//! The whole active tree of a vault in one read, for a copy of the archive
//! outside the app such as the File Explorer folder (#52). Trashed nodes and
//! the root are left out; parents are not ordered before their children.
use super::{NODE_COLUMNS, decode};
use crate::CatalogError;
use gramvault_domain::{Hash256, Node, VaultId, VersionId};
use rusqlite::{Connection, params};

/// One active node, with its current content for a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub node: Node,
    /// Files only: the current version, its size, its SHA-256 and when it
    /// was uploaded.
    pub version_id: Option<VersionId>,
    pub size: Option<u64>,
    pub sha256: Option<Hash256>,
    pub uploaded_at: Option<String>,
}

pub(crate) fn tree(conn: &Connection, vault: VaultId) -> Result<Vec<TreeEntry>, CatalogError> {
    let columns = NODE_COLUMNS
        .split(',')
        .map(|column| format!("n.{column}"))
        .collect::<Vec<_>>()
        .join(",");
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {columns},v.version_id,b.size,v.created_at,b.sha256 FROM nodes n \
         LEFT JOIN versions v ON v.vault_id=n.vault_id AND v.version_id=n.current_version_id \
         LEFT JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id \
         WHERE n.vault_id=?1 AND n.deleted_at IS NULL AND n.parent_id IS NOT NULL"
    ))?;
    let mut rows = stmt.query(params![vault.as_bytes()])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let node = decode(row)?;
        let version_id = row
            .get::<_, Option<Vec<u8>>>(8)?
            .map(|bytes| VersionId::from_bytes(super::bytes16(bytes)?).map_err(CatalogError::from))
            .transpose()?;
        let size = row
            .get::<_, Option<i64>>(9)?
            .map(|size| u64::try_from(size).map_err(|_| CatalogError::Corrupt))
            .transpose()?;
        let sha256 = row
            .get::<_, Option<Vec<u8>>>(11)?
            .map(|bytes| {
                <[u8; 32]>::try_from(bytes)
                    .map(Hash256::from_bytes)
                    .map_err(|_| CatalogError::Corrupt)
            })
            .transpose()?;
        entries.push(TreeEntry {
            node,
            version_id,
            size,
            sha256,
            uploaded_at: row.get(10)?,
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connection, migrations, transactions};
    use gramvault_domain::{LogicalName, NodeId, NodeKind};
    use std::time::Duration;

    #[test]
    fn lists_active_folders_and_files_with_their_content_and_skips_the_trash_and_the_root() {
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
        let folder = NodeId::new_random();
        transactions::directory(
            &mut conn,
            seed.vault_id,
            folder,
            seed.root_id,
            &LogicalName::new("Docs").unwrap(),
        )
        .unwrap();
        let mut file = crate::tests::metadata(&seed, "report.pdf");
        file.parent_id = folder;
        transactions::file(&mut conn, &file).unwrap();
        let mut gone = crate::tests::metadata(&seed, "old.txt");
        // A different content: blobs are deduplicated by their hash.
        gone.sha256 = gramvault_domain::Hash256::from_bytes([3; 32]);
        transactions::file(&mut conn, &gone).unwrap();
        conn.execute(
            "UPDATE nodes SET deleted_at='2026-12-04T00:00:00Z' WHERE node_id=?1",
            params![gone.node_id.as_bytes()],
        )
        .unwrap();

        let mut found = tree(&conn, seed.vault_id).unwrap();
        found.sort_by_key(|entry| entry.node.kind == NodeKind::File);
        assert_eq!(found.len(), 2, "root and trashed file left out: {found:?}");
        assert_eq!(found[0].node.id, folder);
        assert_eq!(found[0].node.parent_id, Some(seed.root_id));
        assert_eq!((found[0].size, found[0].version_id), (None, None));
        assert_eq!(found[1].node.id, file.node_id);
        assert_eq!(found[1].node.parent_id, Some(folder));
        assert_eq!(found[1].node.name.as_ref().unwrap().as_str(), "report.pdf");
        assert_eq!(found[1].size, Some(file.size));
        assert_eq!(found[1].version_id, Some(file.version_id));
        assert_eq!(found[1].sha256, Some(file.sha256));
        assert_eq!(found[0].sha256, None);
        assert_eq!(
            found[1].uploaded_at.as_deref(),
            Some("2026-11-06T00:00:00Z")
        );
    }
}
