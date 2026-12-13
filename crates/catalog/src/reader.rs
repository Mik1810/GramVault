use crate::{
    CatalogError, VaultRecord, connection, migrations,
    queries::{
        self, CatalogPage, NavigationState, PageCursor, ancestors::Breadcrumb,
        children::ChildrenQuery, search::SearchQuery,
    },
};
use gramvault_domain::{NodeId, VaultId};
use rusqlite::{Connection, OpenFlags};
use std::{path::Path, time::Duration};

/// Read model for an existing catalog. Opening it never migrates, seeds or
/// acquires the writer lock. Keep it alive while paging so cursor epochs match.
pub struct CatalogReader {
    connection: Connection,
    navigation: NavigationState,
}

impl CatalogReader {
    pub fn open(path: &Path) -> Result<Self, CatalogError> {
        if !path.is_absolute() {
            return Err(CatalogError::InvalidOptions);
        }
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        connection.busy_timeout(Duration::from_millis(750))?;
        connection.pragma_update(None, "trusted_schema", false)?;
        connection.pragma_update(None, "query_only", true)?;
        connection::register_functions(&connection)?;
        // Navigation uses the v5 schema. A viewer can still open that version
        // before a writer migrates it to add the upload-only columns.
        if migrations::validate_history(&connection)? < 5 {
            return Err(CatalogError::MigrationHistory);
        }
        Ok(Self {
            connection,
            navigation: NavigationState::new(),
        })
    }

    pub fn vault(&self, id: VaultId) -> Result<VaultRecord, CatalogError> {
        queries::vault(&self.connection, id)
    }

    pub fn children(
        &mut self,
        query: ChildrenQuery,
        cursor: Option<PageCursor>,
    ) -> Result<CatalogPage, CatalogError> {
        queries::children::list(&mut self.connection, &mut self.navigation, query, cursor)
    }

    pub fn search(
        &mut self,
        query: SearchQuery,
        cursor: Option<PageCursor>,
    ) -> Result<CatalogPage, CatalogError> {
        queries::search::find(&mut self.connection, &mut self.navigation, query, cursor)
    }

    pub fn breadcrumb(&mut self, vault: VaultId, node: NodeId) -> Result<Breadcrumb, CatalogError> {
        queries::ancestors::path(&mut self.connection, &mut self.navigation, vault, node)
    }

    /// Every active folder and file of the vault, in one read (#52).
    pub fn tree(&self, vault: VaultId) -> Result<Vec<queries::tree::TreeEntry>, CatalogError> {
        queries::tree::tree(&self.connection, vault)
    }

    /// What a reader must download for a file: size, SHA-256 and the copies
    /// in the channel, most promising first.
    pub fn node_content(
        &self,
        vault: VaultId,
        node: NodeId,
    ) -> Result<crate::content::ContentRef, CatalogError> {
        crate::content::node_content(&self.connection, vault, node)
    }

    /// The local check of the vault's catalog (FEAT-02).
    pub fn check(&self, vault: VaultId) -> Result<crate::fsck::CheckReport, CatalogError> {
        crate::fsck::check(&self.connection, vault)
    }

    /// The space the vault's files take, with the `top` largest files.
    pub fn space(
        &self,
        vault: VaultId,
        top: u16,
    ) -> Result<crate::fsck::SpaceReport, CatalogError> {
        crate::fsck::space(&self.connection, vault, top)
    }

    /// How many active entries a folder holds, for the status bar while the
    /// list is still paged. ix_nodes_children holds only active entries, so
    /// the count never reads the table (left to itself SQLite picked an index
    /// without deleted_at: 90 ms at 100,000 entries instead of a few).
    pub fn child_count(&self, vault: VaultId, parent: NodeId) -> Result<u64, CatalogError> {
        let count: i64 = self.connection.query_row(
            "SELECT count(*) FROM nodes INDEXED BY ix_nodes_children WHERE vault_id=?1 AND parent_id=?2 AND deleted_at IS NULL",
            rusqlite::params![vault.as_bytes(), parent.as_bytes()],
            |row| row.get(0),
        )?;
        u64::try_from(count).map_err(|_| CatalogError::Corrupt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Catalog, CatalogOptions};
    use gramvault_platform::lock::WriterLock;

    #[test]
    fn read_only_open_does_not_create_or_write_databases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite3");
        assert!(CatalogReader::open(&path).is_err());
        assert!(!path.exists());

        let writer = Catalog::open_with_guard(
            CatalogOptions::new(path.clone(), dir.path().join("backups")),
            WriterLock::acquire(dir.path()).unwrap(),
        )
        .unwrap();
        let reader = CatalogReader::open(&path).unwrap();
        assert!(reader.connection.is_readonly("main").unwrap());
        assert!(
            reader
                .connection
                .execute("UPDATE catalog_generation SET generation = 100", [])
                .is_err()
        );
        drop(reader);
        writer.close().unwrap();
    }
}
