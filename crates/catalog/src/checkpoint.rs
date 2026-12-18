//! Checkpoint snapshot and restore of confirmed state (#21). Only applied
//! state is exported: no outbox, staging, cache, sessions or intentions.
use crate::{CatalogError, VaultSeed, queries};
use gramvault_domain::{
    BlobId, CheckpointId, EventId, Hash256, NodeId, OperationId, VaultId, VersionId,
};
use gramvault_protocol::{
    checkpoint::{
        AppliedEventRecord, BlobPartRecord, BlobRecord, Counts, NodeKind, NodeRecord, Record,
        RemoteObjectRecord, VersionRecord,
    },
    scalars::{ChatId, MessageId, RemoteLocator, Timestamp, WireId, WireInt, WireName},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Write},
    path::Path,
};

/// Identity and counts of a snapshot written by [`snapshot_records`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointSnapshot {
    pub vault_id: VaultId,
    pub chat_id: i64,
    pub root_id: NodeId,
    pub writer_id: gramvault_domain::WriterId,
    pub seq: u64,
    pub head_hash: Hash256,
    pub genesis_hash: Hash256,
    pub counts: Counts,
}

/// Any stored 16-byte identity as a wire ID (nil and max are rejected).
fn wire(bytes: Vec<u8>) -> Result<WireId, CatalogError> {
    Ok(NodeId::from_bytes(queries::bytes16(bytes)?)?.into())
}

fn int(value: i64) -> Result<WireInt, CatalogError> {
    u64::try_from(value)
        .ok()
        .and_then(WireInt::new)
        .ok_or(CatalogError::Corrupt)
}

fn hash(bytes: Vec<u8>) -> Result<Hash256, CatalogError> {
    Ok(Hash256::from_bytes(
        bytes.try_into().map_err(|_| CatalogError::Corrupt)?,
    ))
}

fn count(value: u64) -> Result<WireInt, CatalogError> {
    WireInt::new(value).ok_or(CatalogError::Corrupt)
}

type Stored = (Option<WireInt>, Option<gramvault_protocol::Hash256>);

/// The sealed size and SHA-256 in columns `at` and `at + 1`: only in an
/// encrypted archive, both or neither.
fn stored(row: &rusqlite::Row<'_>, at: usize, encrypted: bool) -> Result<Stored, CatalogError> {
    match (
        row.get::<_, Option<i64>>(at)?,
        row.get::<_, Option<Vec<u8>>>(at + 1)?,
    ) {
        (None, None) => Ok((None, None)),
        (Some(size), Some(sha256)) if encrypted => {
            Ok((Some(int(size)?), Some(hash(sha256)?.into())))
        }
        _ => Err(CatalogError::Corrupt),
    }
}

/// Columns for a record's sealed size and SHA-256, refused outside an
/// encrypted archive.
fn stored_columns(
    size: Option<WireInt>,
    sha256: Option<gramvault_protocol::Hash256>,
    encrypted: bool,
) -> Result<(Option<i64>, Option<[u8; 32]>), CatalogError> {
    match (size, sha256) {
        (None, None) => Ok((None, None)),
        (Some(size), Some(sha256)) if encrypted => Ok((
            Some(i64::try_from(size.get()).map_err(|_| CatalogError::InvalidEvent)?),
            Some(*Hash256::from(sha256).as_bytes()),
        )),
        _ => Err(CatalogError::InvalidEvent),
    }
}

/// Writes every record of the confirmed state, in the mandatory section and
/// key order, to a new file. One read transaction; no network inside.
pub(crate) fn snapshot_records(
    conn: &mut Connection,
    vault: VaultId,
    out: &Path,
) -> Result<CheckpointSnapshot, CatalogError> {
    if !out.is_absolute() {
        return Err(CatalogError::InvalidOptions);
    }
    let tx = conn.transaction()?;
    let record = queries::vault(&tx, vault)?;
    let chat = ChatId::new(record.chat_id).ok_or(CatalogError::Corrupt)?;
    let mut writer = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(out)?);
    let mut emit = |record: Record| -> Result<(), CatalogError> {
        writer.write_all(&record.encode_line())?;
        Ok(())
    };
    // nodes, blobs, versions, remote objects, applied events, blob parts.
    let mut counts = [0_u64; 6];
    {
        let mut stmt = tx.prepare(
            "SELECT node_id,parent_id,kind,name,revision,current_version_id,deleted_at FROM nodes WHERE vault_id=?1 ORDER BY node_id",
        )?;
        let mut rows = stmt.query([vault.as_bytes()])?;
        while let Some(row) = rows.next()? {
            emit(Record::Node(NodeRecord {
                node_id: wire(row.get(0)?)?,
                parent_id: row.get::<_, Option<Vec<u8>>>(1)?.map(wire).transpose()?,
                kind: if row.get::<_, String>(2)? == "dir" {
                    NodeKind::Dir
                } else {
                    NodeKind::File
                },
                name: row
                    .get::<_, Option<String>>(3)?
                    .map(|n| WireName::parse(&n).map_err(|_| CatalogError::Corrupt))
                    .transpose()?,
                revision: int(row.get(4)?)?,
                current_version_id: row.get::<_, Option<Vec<u8>>>(5)?.map(wire).transpose()?,
                deleted_at: row
                    .get::<_, Option<String>>(6)?
                    .map(|t| Timestamp::parse(&t).ok_or(CatalogError::Corrupt))
                    .transpose()?,
            }))?;
            counts[0] += 1;
        }
    }
    {
        // In an encrypted archive (#90) a whole blob names its sealed
        // document; a blob in parts has none, its parts carry theirs.
        let mut stmt = tx.prepare(
            "SELECT blob_id,size,sha256,stored_size,stored_sha256 FROM blobs WHERE vault_id=?1 ORDER BY blob_id",
        )?;
        let mut rows = stmt.query([vault.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let (stored_size, stored_sha256) = stored(row, 3, record.is_encrypted())?;
            emit(Record::Blob(BlobRecord {
                blob_id: wire(row.get(0)?)?,
                size: int(row.get(1)?)?,
                sha256: hash(row.get(2)?)?.into(),
                stored_size,
                stored_sha256,
            }))?;
            counts[1] += 1;
        }
    }
    {
        let mut stmt = tx.prepare(
            "SELECT version_id,node_id,blob_id,created_at FROM versions WHERE vault_id=?1 ORDER BY version_id",
        )?;
        let mut rows = stmt.query([vault.as_bytes()])?;
        while let Some(row) = rows.next()? {
            emit(Record::Version(VersionRecord {
                version_id: wire(row.get(0)?)?,
                node_id: wire(row.get(1)?)?,
                blob_id: wire(row.get(2)?)?,
                created_at: Timestamp::parse(&row.get::<_, String>(3)?)
                    .ok_or(CatalogError::Corrupt)?,
            }))?;
            counts[2] += 1;
        }
    }
    {
        let mut stmt = tx.prepare(
            "SELECT blob_id,message_id FROM remote_objects WHERE vault_id=?1 AND chat_id=?2 ORDER BY blob_id,message_id",
        )?;
        let mut rows = stmt.query(params![vault.as_bytes(), record.chat_id])?;
        while let Some(row) = rows.next()? {
            emit(Record::RemoteObject(RemoteObjectRecord {
                blob_id: wire(row.get(0)?)?,
                remote: RemoteLocator {
                    chat_id: chat,
                    message_id: MessageId::new(row.get(1)?).ok_or(CatalogError::Corrupt)?,
                },
            }))?;
            counts[3] += 1;
        }
    }
    {
        // Parts of large files (#87), after the whole copies.
        let mut stmt = tx.prepare(
            "SELECT blob_id,part_index,size,sha256,message_id,stored_size,stored_sha256 FROM blob_parts WHERE vault_id=?1 AND chat_id=?2 ORDER BY blob_id,part_index",
        )?;
        let mut rows = stmt.query(params![vault.as_bytes(), record.chat_id])?;
        while let Some(row) = rows.next()? {
            let (stored_size, stored_sha256) = stored(row, 5, record.is_encrypted())?;
            if record.is_encrypted() && stored_size.is_none() {
                return Err(CatalogError::Corrupt);
            }
            emit(Record::BlobPart(BlobPartRecord {
                blob_id: wire(row.get(0)?)?,
                index: int(row.get(1)?)?,
                size: int(row.get(2)?)?,
                sha256: hash(row.get(3)?)?.into(),
                stored_size,
                stored_sha256,
                remote: RemoteLocator {
                    chat_id: chat,
                    message_id: MessageId::new(row.get(4)?).ok_or(CatalogError::Corrupt)?,
                },
            }))?;
            counts[5] += 1;
        }
    }
    let mut genesis = record.head_hash;
    {
        let mut stmt = tx.prepare(
            "SELECT seq,event_id,operation_id,event_hash,prev_hash,message_id FROM applied_events WHERE vault_id=?1 ORDER BY seq",
        )?;
        let mut rows = stmt.query([vault.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let previous = hash(row.get(4)?)?;
            if seq == 1 {
                genesis = previous;
            }
            emit(Record::AppliedEvent(AppliedEventRecord {
                seq: int(seq)?,
                event_id: wire(row.get(1)?)?,
                operation_id: wire(row.get(2)?)?,
                event_hash: hash(row.get(3)?)?.into(),
                prev_event_hash: previous.into(),
                remote: RemoteLocator {
                    chat_id: chat,
                    message_id: MessageId::new(row.get(5)?).ok_or(CatalogError::Corrupt)?,
                },
            }))?;
            counts[4] += 1;
        }
    }
    drop(emit);
    if counts[4] != record.head_seq {
        return Err(CatalogError::Corrupt);
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    tx.commit()?;
    Ok(CheckpointSnapshot {
        vault_id: vault,
        chat_id: record.chat_id,
        root_id: record.root_id,
        writer_id: record.writer_id,
        seq: record.head_seq,
        head_hash: record.head_hash,
        genesis_hash: genesis,
        counts: Counts {
            nodes: count(counts[0])?,
            blobs: count(counts[1])?,
            versions: count(counts[2])?,
            remote_objects: count(counts[3])?,
            blob_parts: count(counts[5])?,
            applied_events: count(counts[4])?,
        },
    })
}

fn bytes(id: WireId) -> [u8; 16] {
    *id.as_uuid().as_bytes()
}

/// Populates an empty catalog from records already validated by the
/// checkpoint assembler. Everything happens in one transaction: nodes are
/// staged and inserted parents first so every trigger and constraint still
/// applies; unreachable nodes (cycles, orphans) abort the restore.
pub(crate) fn restore_records(
    conn: &mut Connection,
    seed: &VaultSeed,
    seq: u64,
    head_hash: Hash256,
    records: &Path,
) -> Result<(), CatalogError> {
    // UUID keys arrive in random order: a larger page cache keeps the index
    // B-trees in memory while the restore runs. The previous size comes back
    // afterwards, whether the restore succeeded or not.
    let previous: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0))?;
    conn.pragma_update(None, "cache_size", RESTORE_CACHE_KIB)?;
    let result = restore_inner(conn, seed, seq, head_hash, records);
    conn.pragma_update(None, "cache_size", previous)?;
    result
}

/// Page cache used during a restore, in KiB (negative value for SQLite).
const RESTORE_CACHE_KIB: i64 = -32_768;

fn restore_inner(
    conn: &mut Connection,
    seed: &VaultSeed,
    seq: u64,
    head_hash: Hash256,
    records: &Path,
) -> Result<(), CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<i64> = tx
        .query_row("SELECT count(*) FROM vaults", [], |r| r.get(0))
        .optional()?;
    if existing != Some(0) {
        return Err(CatalogError::InvalidOptions);
    }
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    let vault = seed.vault_id;
    tx.execute(
        "INSERT INTO vaults(vault_id,account_id,chat_id,root_id,writer_id,protocol_version,normalization_version,max_depth,max_name_utf8_bytes,head_seq,head_hash,recipient_sha256) VALUES(?1,?2,?3,?4,?5,?6,1,?7,?8,?9,?10,?11)",
        params![
            vault.as_bytes(),
            seed.account_id,
            seed.chat_id,
            seed.root_id.as_bytes(),
            seed.writer_id.as_bytes(),
            seed.protocol_version(),
            seed.policy.max_depth(),
            seed.policy.max_name_utf8_bytes() as i64,
            i64::try_from(seq).map_err(|_| CatalogError::InvalidOptions)?,
            head_hash.as_bytes(),
            seed.recipient_sha256.as_ref().map(Hash256::as_bytes)
        ],
    )?;
    let encrypted = seed.recipient_sha256.is_some();
    tx.execute_batch(
        // The parent index serves the recursive walk in insert_nodes.
        "CREATE TEMP TABLE staged_nodes(node_id BLOB PRIMARY KEY,parent_id BLOB,kind TEXT NOT NULL,name TEXT,revision INTEGER NOT NULL,current_version_id BLOB,deleted_at TEXT);
         CREATE INDEX temp.staged_nodes_parent ON staged_nodes(parent_id);
         CREATE TEMP TABLE staged_versions(version_id BLOB PRIMARY KEY,node_id BLOB NOT NULL,blob_id BLOB NOT NULL,created_at TEXT NOT NULL);",
    )?;
    let mut staged = 0_i64;
    let mut root_seen = false;
    let reader = BufReader::new(File::open(records)?);
    for line in reader.lines() {
        let record: Record =
            serde_json::from_str(&line?).map_err(|_| CatalogError::InvalidEvent)?;
        match record {
            Record::Node(node) => {
                if node.parent_id.is_none() {
                    if NodeId::from_bytes(bytes(node.node_id))? != seed.root_id {
                        return Err(CatalogError::InvalidEvent);
                    }
                    root_seen = true;
                }
                // Cached statements: one SQL compile per kind, not per record.
                tx.prepare_cached("INSERT INTO staged_nodes VALUES(?1,?2,?3,?4,?5,?6,?7)")?
                    .execute(params![
                        bytes(node.node_id),
                        node.parent_id.map(bytes),
                        if node.kind == NodeKind::Dir {
                            "dir"
                        } else {
                            "file"
                        },
                        node.name.as_ref().map(WireName::as_str),
                        i64::try_from(node.revision.get())
                            .map_err(|_| CatalogError::InvalidEvent)?,
                        node.current_version_id.map(bytes),
                        node.deleted_at.as_ref().map(Timestamp::as_str)
                    ])?;
                staged += 1;
            }
            Record::Blob(blob) => {
                let (stored_size, stored_sha256) =
                    stored_columns(blob.stored_size, blob.stored_sha256, encrypted)?;
                tx.prepare_cached(
                    "INSERT INTO blobs(vault_id,blob_id,sha256,size,stored_size,stored_sha256) VALUES(?1,?2,?3,?4,?5,?6)",
                )?
                .execute(params![
                    vault.as_bytes(),
                    BlobId::from_bytes(bytes(blob.blob_id))?.as_bytes(),
                    Hash256::from(blob.sha256).as_bytes(),
                    i64::try_from(blob.size.get()).map_err(|_| CatalogError::InvalidEvent)?,
                    stored_size,
                    stored_sha256
                ])?;
            }
            Record::Version(version) => {
                // Staged, then inserted right after their nodes: the nodes
                // get size and date of their current version on insert, so
                // the sort triggers (schema 11) have nothing left to write.
                tx.prepare_cached("INSERT INTO staged_versions VALUES(?1,?2,?3,?4)")?
                    .execute(params![
                        VersionId::from_bytes(bytes(version.version_id))?.as_bytes(),
                        NodeId::from_bytes(bytes(version.node_id))?.as_bytes(),
                        BlobId::from_bytes(bytes(version.blob_id))?.as_bytes(),
                        version.created_at.as_str()
                    ])?;
            }
            Record::RemoteObject(object) => {
                if object.remote.chat_id.get() != seed.chat_id {
                    return Err(CatalogError::InvalidEvent);
                }
                // Availability is an observation: re-checked after restore.
                tx.prepare_cached(
                    "INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,'unknown')",
                )?.execute(
                    params![
                        vault.as_bytes(),
                        BlobId::from_bytes(bytes(object.blob_id))?.as_bytes(),
                        seed.chat_id,
                        object.remote.message_id.get()
                    ],
                )?;
            }
            Record::BlobPart(part) => {
                if part.remote.chat_id.get() != seed.chat_id
                    || encrypted != part.stored_size.is_some()
                {
                    return Err(CatalogError::InvalidEvent);
                }
                let (stored_size, stored_sha256) =
                    stored_columns(part.stored_size, part.stored_sha256, encrypted)?;
                tx.prepare_cached(
                    "INSERT INTO blob_parts(vault_id,blob_id,part_index,size,sha256,chat_id,message_id,availability,stored_size,stored_sha256) VALUES(?1,?2,?3,?4,?5,?6,?7,'unknown',?8,?9)",
                )?.execute(
                    params![
                        vault.as_bytes(),
                        BlobId::from_bytes(bytes(part.blob_id))?.as_bytes(),
                        i64::try_from(part.index.get()).map_err(|_| CatalogError::InvalidEvent)?,
                        i64::try_from(part.size.get()).map_err(|_| CatalogError::InvalidEvent)?,
                        Hash256::from(part.sha256).as_bytes(),
                        seed.chat_id,
                        part.remote.message_id.get(),
                        stored_size,
                        stored_sha256
                    ],
                )?;
            }
            Record::AppliedEvent(event) => {
                flush(&tx, seed, &mut staged, root_seen)?;
                if event.remote.chat_id.get() != seed.chat_id {
                    return Err(CatalogError::InvalidEvent);
                }
                tx.prepare_cached(
                    "INSERT INTO applied_events(vault_id,seq,event_id,operation_id,event_hash,prev_hash,message_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                )?.execute(
                    params![
                        vault.as_bytes(),
                        i64::try_from(event.seq.get()).map_err(|_| CatalogError::InvalidEvent)?,
                        EventId::from_bytes(bytes(event.event_id))?.as_bytes(),
                        OperationId::from_bytes(bytes(event.operation_id))?.as_bytes(),
                        Hash256::from(event.event_hash).as_bytes(),
                        Hash256::from(event.prev_event_hash).as_bytes(),
                        event.remote.message_id.get()
                    ],
                )?;
            }
        }
    }
    flush(&tx, seed, &mut staged, root_seen)?;
    let violations: i64 =
        tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })?;
    let applied: i64 = tx.query_row(
        "SELECT count(*) FROM applied_events WHERE vault_id=?1",
        [vault.as_bytes()],
        |r| r.get(0),
    )?;
    // Encrypted archive (#90): a blob names its sealed document exactly when
    // it has no parts; its parts name theirs.
    let unsealed: bool = encrypted
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM blobs b WHERE b.vault_id=?1
               AND (b.stored_size IS NULL) = NOT EXISTS(SELECT 1 FROM blob_parts p WHERE p.vault_id=b.vault_id AND p.blob_id=b.blob_id))",
            [vault.as_bytes()],
            |r| r.get(0),
        )?;
    if violations != 0 || u64::try_from(applied).ok() != Some(seq) || unsealed {
        return Err(CatalogError::InvalidEvent);
    }
    tx.execute_batch("DROP TABLE temp.staged_nodes; DROP TABLE temp.staged_versions;")?;
    tx.commit()?;
    queries::integrity(conn)?;
    Ok(())
}

/// Writes the staged nodes, then the staged versions (a version needs its
/// node). Called before the applied events and at the end.
fn flush(
    tx: &Connection,
    seed: &VaultSeed,
    staged: &mut i64,
    root_seen: bool,
) -> Result<(), CatalogError> {
    if *staged > 0 {
        insert_nodes(tx, seed, *staged, root_seen)?;
        *staged = 0;
    }
    tx.execute(
        "INSERT INTO versions(vault_id,version_id,node_id,blob_id,created_at)
         SELECT ?1,version_id,node_id,blob_id,created_at FROM staged_versions",
        params![seed.vault_id.as_bytes()],
    )?;
    tx.execute("DELETE FROM staged_versions", [])?;
    Ok(())
}

/// Inserts staged nodes parents first, within the depth policy, and checks
/// that every staged node was reachable from the root. Files get the size
/// and date of their current version from the staged versions (schema 11).
fn insert_nodes(
    tx: &Connection,
    seed: &VaultSeed,
    staged: i64,
    root_seen: bool,
) -> Result<(), CatalogError> {
    if !root_seen {
        return Err(CatalogError::InvalidEvent);
    }
    let max_depth = i64::from(seed.policy.max_depth());
    let inserted = tx.execute(
        "WITH RECURSIVE t(node_id,depth) AS (
            SELECT node_id,0 FROM staged_nodes WHERE parent_id IS NULL
            UNION ALL
            SELECT s.node_id,t.depth+1 FROM staged_nodes s JOIN t ON s.parent_id=t.node_id WHERE t.depth<?2)
         INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision,current_version_id,deleted_at,sort_size,sort_uploaded)
         SELECT ?1,s.node_id,s.parent_id,s.kind,s.name,CASE WHEN s.name IS NULL THEN NULL ELSE gv_name_key(s.name) END,s.revision,s.current_version_id,s.deleted_at,b.size,v.created_at
         FROM t JOIN staged_nodes s ON s.node_id=t.node_id
         LEFT JOIN staged_versions v ON v.version_id=s.current_version_id
         LEFT JOIN blobs b ON b.vault_id=?1 AND b.blob_id=v.blob_id
         ORDER BY t.depth",
        params![seed.vault_id.as_bytes(), max_depth],
    )?;
    if i64::try_from(inserted).ok() != Some(staged) {
        return Err(CatalogError::InvalidEvent);
    }
    tx.execute("DELETE FROM staged_nodes", [])?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointRecord {
    pub checkpoint_id: CheckpointId,
    pub seq: u64,
    pub head_hash: Hash256,
    pub root: Option<MessageId>,
    pub state: String,
    pub created_at: Timestamp,
}

pub(crate) fn record_checkpoint(
    conn: &Connection,
    vault: VaultId,
    record: &CheckpointRecord,
) -> Result<(), CatalogError> {
    if !matches!(
        record.state.as_str(),
        "preparing" | "sending" | "complete" | "invalid" | "failed"
    ) {
        return Err(CatalogError::InvalidOptions);
    }
    conn.execute(
        "INSERT INTO checkpoints(vault_id,checkpoint_id,seq,head_hash,root_message_id,state,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(vault_id,checkpoint_id) DO UPDATE SET root_message_id=excluded.root_message_id,state=excluded.state",
        params![
            vault.as_bytes(),
            record.checkpoint_id.as_bytes(),
            i64::try_from(record.seq).map_err(|_| CatalogError::InvalidOptions)?,
            record.head_hash.as_bytes(),
            record.root.map(MessageId::get),
            record.state,
            record.created_at.as_str()
        ],
    )?;
    Ok(())
}

/// Keeps, in a rebuilt catalog, the complete checkpoints of the catalog it
/// replaces that are still part of its history: the one the rebuild started
/// from and those before it (`trusted_up_to`, verified with it), and those
/// whose head is the event this catalog applied at their number. Others (a
/// branch set aside, a history not read) are left out. Returns how many
/// were kept.
pub(crate) fn keep_checkpoints(
    conn: &mut Connection,
    vault: VaultId,
    records: &[CheckpointRecord],
    trusted_up_to: u64,
) -> Result<u64, CatalogError> {
    let tx = conn.transaction()?;
    let head = queries::vault(&tx, vault)?.head_seq;
    let mut kept = 0;
    for record in records {
        if record.state != "complete" || record.root.is_none() || record.seq > head {
            continue;
        }
        let applied: Option<Vec<u8>> = tx
            .query_row(
                "SELECT event_hash FROM applied_events WHERE vault_id=?1 AND seq=?2",
                params![
                    vault.as_bytes(),
                    i64::try_from(record.seq).map_err(|_| CatalogError::InvalidOptions)?
                ],
                |r| r.get(0),
            )
            .optional()?;
        let on_history = match applied {
            Some(hash) => hash.as_slice() == record.head_hash.as_bytes(),
            None => record.seq <= trusted_up_to,
        };
        if on_history {
            record_checkpoint(&tx, vault, record)?;
            kept += 1;
        }
    }
    tx.commit()?;
    Ok(kept)
}
#[cfg(test)]
mod tests;

/// Average size in bytes of one JSONL line of each record type, from the
/// format fixtures (v1, v1 parts and v2): node, blob, version, remote
/// object, blob part, applied event (#65).
const RECORD_BYTES: [u64; 6] = [210, 170, 200, 130, 280, 360];

/// Bytes the records of a checkpoint of this vault would take now,
/// estimated from the row counts without writing a snapshot. Every applied
/// event since the genesis has its line, so the size grows with the whole
/// history, not only with the nodes (#65).
pub(crate) fn estimated_size(conn: &Connection, vault: VaultId) -> Result<u64, CatalogError> {
    let counts: [i64; 6] = conn.query_row(
        "SELECT (SELECT count(*) FROM nodes WHERE vault_id=?1),
                (SELECT count(*) FROM blobs WHERE vault_id=?1),
                (SELECT count(*) FROM versions WHERE vault_id=?1),
                (SELECT count(*) FROM remote_objects WHERE vault_id=?1),
                (SELECT count(*) FROM blob_parts WHERE vault_id=?1),
                (SELECT count(*) FROM applied_events WHERE vault_id=?1)",
        [vault.as_bytes()],
        |r| {
            Ok([
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ])
        },
    )?;
    Ok(counts
        .iter()
        .zip(RECORD_BYTES)
        .map(|(&n, bytes)| u64::try_from(n).unwrap_or(0).saturating_mul(bytes))
        .fold(0, u64::saturating_add))
}

/// Forgets a complete checkpoint whose documents were deleted from the
/// channel (#65). True when a row was removed.
pub(crate) fn forget_checkpoint(
    conn: &Connection,
    vault: VaultId,
    checkpoint: CheckpointId,
) -> Result<bool, CatalogError> {
    let removed = conn.execute(
        "DELETE FROM checkpoints WHERE vault_id=?1 AND checkpoint_id=?2 AND state='complete'",
        params![vault.as_bytes(), checkpoint.as_bytes()],
    )?;
    Ok(removed > 0)
}

pub(crate) fn checkpoints(
    conn: &Connection,
    vault: VaultId,
) -> Result<Vec<CheckpointRecord>, CatalogError> {
    let mut stmt = conn.prepare_cached(
        "SELECT checkpoint_id,seq,head_hash,root_message_id,state,created_at FROM checkpoints WHERE vault_id=?1 ORDER BY seq DESC,created_at DESC",
    )?;
    let mut rows = stmt.query([vault.as_bytes()])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(CheckpointRecord {
            checkpoint_id: CheckpointId::from_bytes(queries::bytes16(row.get(0)?)?)?,
            seq: u64::try_from(row.get::<_, i64>(1)?).map_err(|_| CatalogError::Corrupt)?,
            head_hash: hash(row.get(2)?)?,
            root: row
                .get::<_, Option<i64>>(3)?
                .map(|m| MessageId::new(m).ok_or(CatalogError::Corrupt))
                .transpose()?,
            state: row.get(4)?,
            created_at: Timestamp::parse(&row.get::<_, String>(5)?).ok_or(CatalogError::Corrupt)?,
        });
    }
    Ok(items)
}
