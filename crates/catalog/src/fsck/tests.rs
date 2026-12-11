use super::*;
use crate::{connection, transactions};
use gramvault_domain::{LogicalName, VersionId};
use std::time::Duration;

struct Fixture {
    conn: Connection,
    seed: transactions::VaultSeed,
    _dir: tempfile::TempDir,
}

fn fresh() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = connection::open(
        &dir.path().join("catalog.sqlite3"),
        Duration::from_millis(100),
    )
    .unwrap();
    migrations::migrate(
        &mut conn,
        &dir.path().join("backups"),
        Duration::from_secs(10),
        0,
    )
    .unwrap();
    let seed = crate::tests::seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    Fixture {
        conn,
        seed,
        _dir: dir,
    }
}

impl Fixture {
    fn vault(&self) -> Vec<u8> {
        self.seed.vault_id.as_bytes().to_vec()
    }
    fn folder(&mut self, parent: NodeId, name: &str) -> NodeId {
        let id = NodeId::new_random();
        transactions::directory(
            &mut self.conn,
            self.seed.vault_id,
            id,
            parent,
            &LogicalName::new(name).unwrap(),
        )
        .unwrap();
        id
    }
    /// A file whose content is `byte` repeated `size` times, as far as the
    /// catalog knows: the same byte and size share one content.
    fn file(&mut self, parent: NodeId, name: &str, byte: u8, size: u64) -> (NodeId, BlobId) {
        let mut file = crate::tests::metadata(&self.seed, name);
        file.parent_id = parent;
        file.sha256 = Hash256::from_bytes([byte; 32]);
        file.size = size;
        let existing: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT blob_id FROM blobs WHERE vault_id=?1 AND sha256=?2 AND size=?3",
                params![self.vault(), file.sha256.as_bytes(), size as i64],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        if let Some(blob) = existing {
            file.blob_id = BlobId::from_bytes(blob.try_into().unwrap()).unwrap();
        }
        transactions::file(&mut self.conn, &file).unwrap();
        (file.node_id, file.blob_id)
    }
    fn copy(&self, blob: BlobId, message: i64, availability: &str) {
        self.conn
            .execute(
                "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,?5)",
                params![self.vault(), blob.as_bytes(), self.seed.chat_id, message, availability],
            )
            .unwrap();
    }
    fn sql(&self, sql: &str, values: impl rusqlite::Params) {
        self.conn.execute(sql, values).unwrap();
    }
    fn codes(&self) -> Vec<(&'static str, u64)> {
        check(&self.conn, self.seed.vault_id)
            .unwrap()
            .findings
            .into_iter()
            .map(|finding| (finding.code, finding.count))
            .collect()
    }
}

#[test]
fn a_consistent_catalog_has_no_findings_and_each_fault_is_reported() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let docs = f.folder(root, "Documenti");
    let (report, report_blob) = f.file(docs, "Relazione.pdf", 1, 10);
    let (_, photo_blob) = f.file(root, "Foto.jpg", 2, 20);
    f.file(root, "Vuoto.txt", 3, 0);
    f.copy(report_blob, 10, "available");
    f.copy(photo_blob, 11, "unknown");

    let clean = check(&f.conn, f.seed.vault_id).unwrap();
    assert_eq!(clean.findings, [], "an empty file needs no copy");
    assert_eq!(
        (clean.folders, clean.files, clean.versions, clean.contents),
        (1, 3, 3, 3)
    );
    assert!(clean.cached.is_empty());

    // The only copy of a file is missing on the channel.
    f.sql(
        "UPDATE remote_objects SET availability='missing' WHERE message_id=11",
        [],
    );
    let finding = check(&f.conn, f.seed.vault_id).unwrap().findings.remove(0);
    assert_eq!(
        (finding.code, finding.severity, finding.count),
        ("file_without_copy", Severity::Error, 1)
    );
    assert_eq!(finding.examples, ["Foto.jpg"]);
    f.sql(
        "UPDATE remote_objects SET availability='available' WHERE message_id=11",
        [],
    );

    // Parts numbered with a gap whose sizes do not add up to the content.
    for (index, message) in [(1, 20), (3, 21)] {
        f.sql(
            "INSERT INTO blob_parts(vault_id,blob_id,part_index,size,sha256,chat_id,message_id,availability)
             VALUES(?1,?2,?3,4,?4,?5,?6,'available')",
            params![f.vault(), photo_blob.as_bytes(), index, [9_u8; 32].as_slice(), f.seed.chat_id, message],
        );
    }
    assert_eq!(f.codes(), [("parts_numbering", 1), ("parts_size", 1)]);
    f.sql("DELETE FROM blob_parts", []);

    // Two folders that point at each other leave the tree.
    let a = f.folder(root, "A");
    let b = f.folder(root, "B");
    f.sql(
        "UPDATE nodes SET parent_id=?1 WHERE node_id=?2",
        params![b.as_bytes(), a.as_bytes()],
    );
    f.sql(
        "UPDATE nodes SET parent_id=?1 WHERE node_id=?2",
        params![a.as_bytes(), b.as_bytes()],
    );
    assert_eq!(f.codes(), [("unreachable", 2)]);
    f.sql(
        "UPDATE nodes SET parent_id=?1 WHERE node_id IN (?2,?3)",
        params![root.as_bytes(), a.as_bytes(), b.as_bytes()],
    );
    // A folder inside a file. A trigger refuses it, so the damage needs the
    // trigger gone, as in a catalog written by a broken tool.
    f.sql("DROP TRIGGER nodes_parent_update", []);
    f.sql(
        "UPDATE nodes SET parent_id=?1 WHERE node_id=?2",
        params![report.as_bytes(), a.as_bytes()],
    );
    assert_eq!(f.codes(), [("parent_not_folder", 1)]);
    f.sql(
        "UPDATE nodes SET parent_id=?1 WHERE node_id=?2",
        params![root.as_bytes(), a.as_bytes()],
    );

    // A cache record with the wrong size, and a correct one listed for the
    // check on disk.
    for (blob, size) in [(report_blob, 10), (photo_blob, 7)] {
        f.sql(
            "INSERT INTO cache_entries(vault_id,blob_id,path,size,verified_at,last_access,pinned,state)
             VALUES(?1,?2,?3,?4,'2026-12-11T00:00:00Z','2026-12-11T00:00:00Z',0,'verified')",
            params![f.vault(), blob.as_bytes(), format!("blobs/{blob}"), size],
        );
    }
    let report = check(&f.conn, f.seed.vault_id).unwrap();
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].code, "cache_record");
    assert_eq!(report.cached.len(), 2);
    assert!(report.cached.iter().any(|c| c.blob_id == report_blob
        && c.size == 10
        && c.sha256 == Hash256::from_bytes([1; 32])));
    f.sql("DELETE FROM cache_entries", []);

    f.sql("UPDATE vaults SET read_only_reason='event_fork'", []);
    let finding = check(&f.conn, f.seed.vault_id).unwrap().findings.remove(0);
    assert_eq!(
        (finding.code, finding.severity, finding.examples),
        (
            "read_only",
            Severity::Warning,
            vec!["event_fork".to_owned()]
        )
    );
}

#[test]
fn the_history_must_chain_up_to_the_head() {
    let f = fresh();
    let genesis = f.seed.genesis_hash.as_bytes().to_vec();
    let event = |f: &Fixture, seq: i64, hash: u8, prev: &[u8]| {
        f.sql(
            "INSERT INTO applied_events(vault_id,seq,event_id,operation_id,event_hash,prev_hash,message_id)
             VALUES(?1,?2,?3,?4,?5,?6,?2)",
            params![
                f.vault(),
                seq,
                NodeId::new_random().as_bytes(),
                NodeId::new_random().as_bytes(),
                [hash; 32].as_slice(),
                prev
            ],
        );
    };
    event(&f, 1, 11, &genesis);
    event(&f, 2, 12, &[11; 32]);
    event(&f, 3, 13, &[12; 32]);
    f.sql(
        "UPDATE vaults SET head_seq=3,head_hash=?1",
        params![[13_u8; 32].as_slice()],
    );
    let report = check(&f.conn, f.seed.vault_id).unwrap();
    assert_eq!((report.events, report.head_seq), (3, 3));
    assert_eq!(report.findings, []);

    // A broken link, a gap and a head that is not the last event.
    f.sql(
        "UPDATE applied_events SET prev_hash=?1 WHERE seq=2",
        params![[99_u8; 32].as_slice()],
    );
    event(&f, 5, 15, &[14; 32]);
    let codes = f.codes();
    assert_eq!(codes, [("event_chain", 2), ("head_mismatch", 1)]);

    // A history that starts after a checkpoint is fine when the checkpoint
    // matches; otherwise its start is only a warning.
    let g = fresh();
    event(&g, 7, 17, &[16; 32]);
    g.sql(
        "UPDATE vaults SET head_seq=7,head_hash=?1",
        params![[17_u8; 32].as_slice()],
    );
    assert_eq!(g.codes(), [("history_start", 1)]);
    g.sql(
        "INSERT INTO checkpoints(vault_id,checkpoint_id,seq,head_hash,state,created_at)
         VALUES(?1,?2,6,?3,'complete','2026-12-11T00:00:00Z')",
        params![
            g.vault(),
            NodeId::new_random().as_bytes(),
            [16_u8; 32].as_slice()
        ],
    );
    assert_eq!(g.codes(), []);
}

#[test]
fn space_counts_deduplication_trash_old_versions_and_unused_contents() {
    let mut f = fresh();
    let root = f.seed.root_id;
    let (_, shared) = f.file(root, "a.txt", 1, 10);
    f.file(root, "b.txt", 1, 10);
    let (c, big) = f.file(root, "c.txt", 2, 100);
    let old = f.folder(root, "Old");
    let (_, trashed) = f.file(old, "d.txt", 3, 1000);
    f.sql(
        "UPDATE nodes SET deleted_at='2026-12-11T00:00:00Z',revision=revision+1 WHERE node_id=?1",
        params![old.as_bytes()],
    );
    // An earlier version of c.txt and a content no version uses.
    let earlier = BlobId::new_random();
    let unused = BlobId::new_random();
    for (blob, byte, size) in [(earlier, 4_u8, 7_i64), (unused, 5, 3)] {
        f.sql(
            "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,?4)",
            params![f.vault(), blob.as_bytes(), [byte; 32].as_slice(), size],
        );
    }
    f.sql(
        "INSERT INTO versions(vault_id,version_id,node_id,blob_id,created_at) VALUES(?1,?2,?3,?4,'2026-11-01T00:00:00Z')",
        params![f.vault(), VersionId::new_random().as_bytes(), c.as_bytes(), earlier.as_bytes()],
    );
    f.copy(shared, 1, "available");
    f.copy(big, 2, "unknown");
    f.copy(trashed, 3, "missing");
    f.sql(
        "INSERT INTO cache_entries(vault_id,blob_id,path,size,verified_at,last_access,pinned,state)
         VALUES(?1,?2,'blobs/x',100,'2026-12-11T00:00:00Z','2026-12-11T00:00:00Z',1,'verified')",
        params![f.vault(), big.as_bytes()],
    );

    let space = space(&f.conn, f.seed.vault_id, 2).unwrap();
    let amount = |count, bytes| Amount { count, bytes };
    assert_eq!(space.files, amount(3, 120));
    assert_eq!(
        space.contents,
        amount(2, 110),
        "a.txt and b.txt share one content"
    );
    assert_eq!(space.trash, amount(1, 1000));
    assert_eq!(space.old_versions, amount(1, 7));
    assert_eq!(space.unused, amount(1, 3));
    assert_eq!(space.channel_bytes, 110, "the missing copy takes no space");
    assert_eq!((space.cache, space.cache_pinned), (amount(1, 100), 1));
    assert_eq!(
        space
            .largest
            .iter()
            .map(|file| (file.name.as_str(), file.size))
            .collect::<Vec<_>>(),
        [("c.txt", 100), ("a.txt", 10)]
    );
}

#[test]
fn both_reports_need_the_current_schema() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = connection::open(
        &dir.path().join("catalog.sqlite3"),
        Duration::from_millis(100),
    )
    .unwrap();
    migrations::migrate_to(
        &mut conn,
        &dir.path().join("backups"),
        Duration::from_secs(10),
        0,
        16,
        None,
    )
    .unwrap();
    let seed = crate::tests::seed();
    transactions::create_vault(&mut conn, &seed).unwrap();
    assert!(matches!(
        check(&conn, seed.vault_id),
        Err(CatalogError::MigrationHistory)
    ));
    assert!(matches!(
        space(&conn, seed.vault_id, 1),
        Err(CatalogError::MigrationHistory)
    ));
}
