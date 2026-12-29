use crate::{
    CatalogError, VaultRecord, connection, migrations,
    queries::{
        self, CatalogPage, NavigationState, PageCursor, ancestors::Breadcrumb,
        children::ChildrenQuery, search::SearchQuery,
    },
};
use gramvault_domain::{LogicalName, Node, NodeId, VaultId};
use rusqlite::{Connection, OpenFlags};
use std::{collections::HashSet, path::Path, time::Duration};

/// A new file still on its way to the channel (#3 of the Linux trial): the
/// window shows it in its folder before the upload is confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUpload {
    pub node_id: NodeId,
    pub name: String,
    /// The staged size, or the source file's while it is not staged yet.
    pub size: Option<u64>,
}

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

    /// The schema of the catalog as it is on the disk: a writer of a later
    /// version would migrate it, and earlier versions could not open it any more.
    pub fn schema_version(&self) -> Result<u32, CatalogError> {
        migrations::validate_history(&self.connection)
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

    /// What a synced folder is compared with (#96), read in one transaction:
    /// an operation that completes meanwhile is in the tree or in the queue,
    /// never in neither.
    pub fn sync_view(&self, vault: VaultId) -> Result<queries::sync::SyncView, CatalogError> {
        let transaction = self.connection.unchecked_transaction()?;
        let view = queries::sync::view(&transaction, vault)?;
        transaction.commit()?;
        Ok(view)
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

    /// The same for one version of the file, current or not (#119).
    pub fn version_content(
        &self,
        vault: VaultId,
        node: NodeId,
        version: gramvault_domain::VersionId,
    ) -> Result<crate::content::ContentRef, CatalogError> {
        crate::content::version_content(&self.connection, vault, node, version)
    }

    /// The versions of a file (#115), in one transaction.
    pub fn file_versions(
        &self,
        vault: VaultId,
        node: NodeId,
    ) -> Result<crate::content::FileVersions, CatalogError> {
        let transaction = self.connection.unchecked_transaction()?;
        let versions = crate::content::file_versions(&transaction, vault, node)?;
        transaction.commit()?;
        Ok(versions)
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

    /// New files queued for upload into `parent` and not yet confirmed,
    /// oldest first, at most `limit`. Failed and cancelled uploads are left
    /// to the Transfers page.
    pub fn pending_uploads(
        &self,
        vault: VaultId,
        parent: NodeId,
        limit: usize,
    ) -> Result<Vec<PendingUpload>, CatalogError> {
        use crate::outbox::Intention;
        use gramvault_domain::commands::Action;
        // ix_operations_pending holds only the unfinished operations.
        let mut statement = self.connection.prepare(
            "SELECT o.payload_json, t.bytes_total FROM operations o INDEXED BY ix_operations_pending \
             LEFT JOIN transfers t ON t.operation_id=o.operation_id AND t.direction='upload' \
             WHERE o.vault_id=?1 AND o.kind='file_create' AND o.state NOT IN ('complete','failed','cancelled') \
             ORDER BY o.created_at, o.operation_id",
        )?;
        let mut rows = statement.query([vault.as_bytes()])?;
        let mut uploads = Vec::new();
        while uploads.len() < limit
            && let Some(row) = rows.next()?
        {
            let payload: String = row.get(0)?;
            let intention: Intention =
                serde_json::from_str(&payload).map_err(|_| CatalogError::Corrupt)?;
            let Action::CreateFile {
                node_id,
                parent_id,
                name,
                ..
            } = intention.command.action
            else {
                continue;
            };
            if parent_id != parent {
                continue;
            }
            let staged = row
                .get::<_, Option<i64>>(1)?
                .map(|size| u64::try_from(size).map_err(|_| CatalogError::Corrupt))
                .transpose()?;
            // Before the transfer row exists, the file it comes from: the
            // window orders by size from the start.
            let size = staged.or_else(|| match &intention.data {
                crate::outbox::DataPlan::Upload { source } => std::fs::metadata(source)
                    .ok()
                    .filter(|meta| meta.is_file())
                    .map(|meta| meta.len()),
                crate::outbox::DataPlan::None => None,
            });
            uploads.push(PendingUpload {
                node_id,
                name: name.as_str().to_owned(),
                size,
            });
        }
        Ok(uploads)
    }

    /// The size of each folder with everything below it, in the same order,
    /// for as many as `time` allows; one that is no longer an active folder
    /// is left out.
    pub fn folder_sizes(
        &self,
        vault: VaultId,
        folders: &[NodeId],
        time: Duration,
    ) -> Result<queries::folder_size::FolderSizes, CatalogError> {
        let transaction = self.connection.unchecked_transaction()?;
        let sizes = queries::folder_size::sizes(&transaction, vault, folders, time)?;
        transaction.commit()?;
        Ok(sizes)
    }

    /// The active folders right inside `parent` with one of `names`.
    pub fn folders_named(
        &self,
        vault: VaultId,
        parent: NodeId,
        names: &[LogicalName],
    ) -> Result<Vec<Node>, CatalogError> {
        queries::folders::named(&self.connection, vault, parent, names)
    }

    /// Those of `folders` with nothing inside, not even a folder.
    pub fn empty_folders(
        &self,
        vault: VaultId,
        folders: impl IntoIterator<Item = NodeId>,
    ) -> Result<HashSet<NodeId>, CatalogError> {
        queries::folders::empty(&self.connection, vault, folders)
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
