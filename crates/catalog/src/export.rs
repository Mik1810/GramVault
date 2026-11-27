//! Consistent export snapshot (#19). One read transaction writes the active
//! subtree, parents first, to a JSONL file and ends before any download or
//! write in the destination, so the live catalog never holds a long reader.
use crate::{CatalogError, queries};
use gramvault_domain::{BlobId, Hash256, NodeId, VaultId, VersionId};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::OpenOptions,
    io::{BufWriter, Write},
    path::Path,
};

/// One snapshot line. `parent_id` is None for the export root itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotEntry {
    pub node_id: NodeId,
    pub parent_id: Option<NodeId>,
    pub depth: u32,
    pub directory: bool,
    pub name: Option<String>,
    pub version_id: Option<VersionId>,
    pub blob_id: Option<BlobId>,
    pub size: Option<u64>,
    pub sha256: Option<Hash256>,
    /// Conserved (non-current) versions of a file, oldest first.
    #[serde(default)]
    pub older: Vec<OlderVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OlderVersion {
    pub version_id: VersionId,
    pub blob_id: BlobId,
    pub size: u64,
    pub sha256: Hash256,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub head_seq: u64,
    pub head_hash: Hash256,
    pub entries: u64,
}

/// Writes the snapshot of `root` (default: the vault root) to a new file.
pub(crate) fn snapshot(
    conn: &mut Connection,
    vault: VaultId,
    root: Option<NodeId>,
    out: &Path,
) -> Result<SnapshotInfo, CatalogError> {
    if !out.is_absolute() {
        return Err(CatalogError::InvalidOptions);
    }
    let tx = conn.transaction()?;
    let record = queries::vault(&tx, vault)?;
    let root = root.unwrap_or(record.root_id);
    let file = OpenOptions::new().write(true).create_new(true).open(out)?;
    let mut writer = BufWriter::new(file);
    let mut entries = 0_u64;
    {
        let mut stmt = tx.prepare(
            "WITH RECURSIVE sub(node_id,parent_id,depth) AS (
                SELECT node_id,NULL,0 FROM nodes WHERE vault_id=?1 AND node_id=?2 AND deleted_at IS NULL
                UNION ALL
                SELECT n.node_id,n.parent_id,s.depth+1 FROM nodes n JOIN sub s ON n.vault_id=?1 AND n.parent_id=s.node_id
                WHERE n.deleted_at IS NULL AND s.depth<4096)
             SELECT s.node_id,s.parent_id,s.depth,n.kind,n.name,v.version_id,b.blob_id,b.size,b.sha256
             FROM sub s JOIN nodes n ON n.vault_id=?1 AND n.node_id=s.node_id
             LEFT JOIN versions v ON v.vault_id=n.vault_id AND v.version_id=n.current_version_id
             LEFT JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
             ORDER BY s.depth,s.parent_id,n.name_key,s.node_id",
        )?;
        let mut rows = stmt.query(params![vault.as_bytes(), root.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let id = |bytes: Option<Vec<u8>>| bytes.map(queries::bytes16).transpose();
            let directory = row.get::<_, String>(3)? == "dir";
            let entry = SnapshotEntry {
                node_id: NodeId::from_bytes(queries::bytes16(row.get(0)?)?)?,
                parent_id: id(row.get(1)?)?.map(NodeId::from_bytes).transpose()?,
                depth: row.get(2)?,
                directory,
                name: row.get(4)?,
                version_id: id(row.get(5)?)?.map(VersionId::from_bytes).transpose()?,
                blob_id: id(row.get(6)?)?.map(BlobId::from_bytes).transpose()?,
                size: row
                    .get::<_, Option<i64>>(7)?
                    .map(|s| u64::try_from(s).map_err(|_| CatalogError::Corrupt))
                    .transpose()?,
                sha256: row
                    .get::<_, Option<Vec<u8>>>(8)?
                    .map(|h| {
                        h.try_into()
                            .map(Hash256::from_bytes)
                            .map_err(|_| CatalogError::Corrupt)
                    })
                    .transpose()?,
                older: Vec::new(),
            };
            if !directory && (entry.blob_id.is_none() || entry.sha256.is_none()) {
                return Err(CatalogError::Corrupt);
            }
            let mut entry = entry;
            if !directory {
                let mut older = tx.prepare_cached(
                    "SELECT v.version_id,v.blob_id,b.size,b.sha256,v.created_at FROM versions v JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
                     WHERE v.vault_id=?1 AND v.node_id=?2 AND v.version_id<>?3 ORDER BY v.created_at,v.version_id",
                )?;
                let mut versions = older.query(params![
                    vault.as_bytes(),
                    entry.node_id.as_bytes(),
                    entry.version_id.map(VersionId::into_bytes)
                ])?;
                while let Some(v) = versions.next()? {
                    entry.older.push(OlderVersion {
                        version_id: VersionId::from_bytes(queries::bytes16(v.get(0)?)?)?,
                        blob_id: BlobId::from_bytes(queries::bytes16(v.get(1)?)?)?,
                        size: u64::try_from(v.get::<_, i64>(2)?)
                            .map_err(|_| CatalogError::Corrupt)?,
                        sha256: Hash256::from_bytes(
                            v.get::<_, Vec<u8>>(3)?
                                .try_into()
                                .map_err(|_| CatalogError::Corrupt)?,
                        ),
                        created_at: v.get(4)?,
                    });
                }
            }
            serde_json::to_writer(&mut writer, &entry).map_err(|_| CatalogError::Io)?;
            writer.write_all(b"\n")?;
            entries += 1;
        }
    }
    if entries == 0 {
        drop(writer);
        let _ = std::fs::remove_file(out);
        return Err(CatalogError::NotFound);
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    tx.commit()?;
    Ok(SnapshotInfo {
        head_seq: record.head_seq,
        head_hash: record.head_hash,
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        connection, migrations,
        tests::{metadata, seed},
        transactions,
    };
    use gramvault_domain::LogicalName;
    use std::{io::BufRead, time::Duration};

    #[test]
    fn snapshot_lists_parents_first_with_versions_and_skips_the_trash() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = connection::open(
            &dir.path().join("catalog.sqlite3"),
            Duration::from_millis(30),
        )
        .unwrap();
        migrations::migrate_to(
            &mut conn,
            &dir.path().join("backups"),
            Duration::from_secs(10),
            0,
            migrations::SCHEMA_VERSION,
            None,
        )
        .unwrap();
        let seed = seed();
        transactions::create_vault(&mut conn, &seed).unwrap();
        let folder = NodeId::new_random();
        transactions::directory(
            &mut conn,
            seed.vault_id,
            folder,
            seed.root_id,
            &LogicalName::new("folder").unwrap(),
        )
        .unwrap();
        let mut file = metadata(&seed, "inside");
        file.parent_id = folder;
        transactions::file(&mut conn, &file).unwrap();
        let old = NodeId::new_random();
        transactions::directory(
            &mut conn,
            seed.vault_id,
            old,
            seed.root_id,
            &LogicalName::new("old").unwrap(),
        )
        .unwrap();
        conn.execute(
            "UPDATE nodes SET deleted_at='2026-11-01T00:00:00Z' WHERE node_id=?1",
            [old.as_bytes()],
        )
        .unwrap();
        let out = dir.path().join("snapshot.jsonl");
        let info = snapshot(&mut conn, seed.vault_id, None, &out).unwrap();
        assert_eq!((info.head_seq, info.entries), (0, 3));
        let entries: Vec<SnapshotEntry> =
            std::io::BufReader::new(std::fs::File::open(&out).unwrap())
                .lines()
                .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
                .collect();
        assert_eq!(entries[0].node_id, seed.root_id);
        assert_eq!(entries[1].node_id, folder);
        assert_eq!(entries[2].node_id, file.node_id);
        assert_eq!(entries[2].parent_id, Some(folder));
        assert_eq!(entries[2].sha256, Some(file.sha256));
        assert!(entries.iter().all(|e| e.node_id != old));
        assert!(
            snapshot(&mut conn, seed.vault_id, None, &out).is_err(),
            "never overwrites"
        );
    }
}
