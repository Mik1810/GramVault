use super::*;
use gramvault_domain::commands::{Action, ValidatedCommand};
use gramvault_protocol::wire::{BlobRef, Mutation, Stored};

fn file_ref(event: &ValidatedEvent) -> Option<(&BlobRef, VersionId)> {
    match &event.event.mutation {
        Mutation::FileCreate(v) => Some((&v.blob, v.version_id.into())),
        Mutation::FileVersionAdd(v) => Some((&v.blob, v.version_id.into())),
        _ => None,
    }
}

/// Classify expected semantic conflicts before writing any projection row.
/// Unexpected SQLite errors still abort the transaction as storage failures.
pub(crate) fn check_file_references(
    conn: &Connection,
    record: &VaultRecord,
    event: &ValidatedEvent,
    message: i64,
) -> Result<bool, CatalogError> {
    let vault = record.vault_id.as_bytes();
    let control_is_data: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM remote_objects WHERE vault_id=?1 AND chat_id=?2 AND message_id=?3) OR EXISTS(SELECT 1 FROM blob_parts WHERE vault_id=?1 AND chat_id=?2 AND message_id=?3)",params![vault,record.chat_id,message],|r|r.get(0))?;
    if control_is_data {
        return Ok(false);
    }
    let Some((blob, version)) = file_ref(event) else {
        return Ok(true);
    };
    let used: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM versions WHERE vault_id=?1 AND version_id=?2)",
        params![vault, version.as_bytes()],
        |r| r.get(0),
    )?;
    if used {
        return Ok(false);
    }
    match blob {
        BlobRef::Existing { blob_id } => Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM blobs WHERE vault_id=?1 AND blob_id=?2)",
            params![vault, blob_id.as_uuid().as_bytes()],
            |r| r.get(0),
        )?),
        BlobRef::New(blob) => {
            let chat = blob.remote.chat_id.get();
            let data = blob.remote.message_id.get();
            if chat != record.chat_id || data == message {
                return Ok(false);
            }
            let exists:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM blobs WHERE vault_id=?1 AND blob_id=?2) OR EXISTS(SELECT 1 FROM blobs WHERE vault_id=?1 AND sha256=?3 AND size=?4) OR EXISTS(SELECT 1 FROM remote_objects WHERE vault_id=?1 AND chat_id=?5 AND message_id=?6) OR EXISTS(SELECT 1 FROM blob_parts WHERE vault_id=?1 AND chat_id=?5 AND message_id=?6) OR EXISTS(SELECT 1 FROM applied_events WHERE vault_id=?1 AND message_id=?6) OR EXISTS(SELECT 1 FROM replay_candidates WHERE vault_id=?1 AND message_id=?6)",params![vault,blob.blob_id.as_uuid().as_bytes(),blob.sha256.as_bytes(),blob.size.get() as i64,chat,data],|r|r.get(0))?;
            Ok(!exists)
        }
        // A file in parts (#87): every part in this channel, none being the
        // event itself nor a document the vault already knows.
        BlobRef::NewParts(blob) => {
            let known: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM blobs WHERE vault_id=?1 AND blob_id=?2) OR EXISTS(SELECT 1 FROM blobs WHERE vault_id=?1 AND sha256=?3 AND size=?4)",
                params![vault, blob.blob_id.as_uuid().as_bytes(), blob.sha256.as_bytes(), blob.size.get() as i64],
                |r| r.get(0),
            )?;
            if known {
                return Ok(false);
            }
            for part in &blob.parts {
                let (chat, data) = (part.remote.chat_id.get(), part.remote.message_id.get());
                if chat != record.chat_id || data == message {
                    return Ok(false);
                }
                let taken: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM remote_objects WHERE vault_id=?1 AND chat_id=?2 AND message_id=?3) OR EXISTS(SELECT 1 FROM blob_parts WHERE vault_id=?1 AND chat_id=?2 AND message_id=?3) OR EXISTS(SELECT 1 FROM applied_events WHERE vault_id=?1 AND message_id=?3) OR EXISTS(SELECT 1 FROM replay_candidates WHERE vault_id=?1 AND message_id=?3)",params![vault,chat,data],|r|r.get(0))?;
                if taken {
                    return Ok(false);
                }
            }
            Ok(true)
        }
    }
}

pub(super) fn write(
    conn: &Connection,
    event: &ValidatedEvent,
    validated: &ValidatedCommand,
) -> Result<(), CatalogError> {
    let command = validated.command();
    let vault = command.vault_id.as_bytes();
    let revision = validated.resulting_revision().get() as i64;
    // `stored`, the sealed file on the channel, comes only in protocol 2
    // events (#90): the whole document, or each part.
    let stored = |stored: Option<Stored>| {
        (
            stored.map(|s| s.size.get() as i64),
            stored.map(|s| s.sha256.as_bytes().to_vec()),
        )
    };
    if let Some((BlobRef::New(blob), _)) = file_ref(event) {
        let id = blob.blob_id.as_uuid().as_bytes();
        let (stored_size, stored_sha256) = stored(blob.stored);
        conn.execute(
            "INSERT INTO blobs(vault_id,blob_id,sha256,size,stored_size,stored_sha256) VALUES(?1,?2,?3,?4,?5,?6)",
            params![vault, id, blob.sha256.as_bytes(), blob.size.get() as i64, stored_size, stored_sha256],
        )?;
        conn.execute("INSERT INTO remote_objects(vault_id,blob_id,chat_id,message_id,availability) VALUES(?1,?2,?3,?4,'unknown')",params![vault,id,blob.remote.chat_id.get(),blob.remote.message_id.get()])?;
    }
    if let Some((BlobRef::NewParts(blob), _)) = file_ref(event) {
        let id = blob.blob_id.as_uuid().as_bytes();
        conn.execute(
            "INSERT INTO blobs(vault_id,blob_id,sha256,size) VALUES(?1,?2,?3,?4)",
            params![vault, id, blob.sha256.as_bytes(), blob.size.get() as i64],
        )?;
        for (index, part) in blob.parts.iter().enumerate() {
            let (stored_size, stored_sha256) = stored(part.stored);
            conn.execute("INSERT INTO blob_parts(vault_id,blob_id,part_index,size,sha256,chat_id,message_id,availability,stored_size,stored_sha256) VALUES(?1,?2,?3,?4,?5,?6,?7,'unknown',?8,?9)",params![vault,id,index as i64+1,part.size.get() as i64,part.sha256.as_bytes(),part.remote.chat_id.get(),part.remote.message_id.get(),stored_size,stored_sha256])?;
        }
    }
    let changed=match &command.action {
        Action::CreateDirectory{node_id,parent_id,name}=>conn.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision) VALUES(?1,?2,?3,'dir',?4,?5,?6)",params![vault,node_id.as_bytes(),parent_id.as_bytes(),name.as_str(),name.key().as_str(),revision])?,
        Action::CreateFile{node_id,parent_id,name,version_id,blob_id}=>{
            let changed=conn.execute("INSERT INTO nodes(vault_id,node_id,parent_id,kind,name,name_key,revision,current_version_id) VALUES(?1,?2,?3,'file',?4,?5,?6,?7)",params![vault,node_id.as_bytes(),parent_id.as_bytes(),name.as_str(),name.key().as_str(),revision,version_id.as_bytes()])?;
            insert_version(conn,event,vault,*node_id,*version_id,*blob_id)?;
            changed
        },
        Action::AddFileVersion{node_id,version_id,blob_id,..}=>{
            insert_version(conn,event,vault,*node_id,*version_id,*blob_id)?;
            conn.execute("UPDATE nodes SET current_version_id=?3,revision=?4 WHERE vault_id=?1 AND node_id=?2",params![vault,node_id.as_bytes(),version_id.as_bytes(),revision])?
        },
        Action::Rename{node_id,name,..}=>conn.execute("UPDATE nodes SET name=?3,name_key=?4,revision=?5 WHERE vault_id=?1 AND node_id=?2",params![vault,node_id.as_bytes(),name.as_str(),name.key().as_str(),revision])?,
        Action::Move{node_id,parent_id,..}=>conn.execute("UPDATE nodes SET parent_id=?3,revision=?4 WHERE vault_id=?1 AND node_id=?2",params![vault,node_id.as_bytes(),parent_id.as_bytes(),revision])?,
        Action::Trash{node_id,..}=>{
            let Mutation::NodeTrash(trash)=&event.event.mutation else {return Err(CatalogError::Corrupt);};
            conn.execute("UPDATE nodes SET deleted_at=?3,revision=?4 WHERE vault_id=?1 AND node_id=?2",params![vault,node_id.as_bytes(),trash.deleted_at.as_str(),revision])?
        },
        Action::Restore{node_id,parent_id,name,..}=>conn.execute("UPDATE nodes SET deleted_at=NULL,parent_id=?3,name=?4,name_key=?5,revision=?6 WHERE vault_id=?1 AND node_id=?2",params![vault,node_id.as_bytes(),parent_id.as_bytes(),name.as_str(),name.key().as_str(),revision])?,
        Action::Purge{node_id,delete_remote,..}=>purge(conn,vault,*node_id,*delete_remote)?,
    };
    if changed != 1 {
        return Err(CatalogError::Corrupt);
    }
    Ok(())
}

/// Removes a purged node and its versions. Content no other version uses,
/// and no open upload plans to reuse, leaves the catalog and is queued: its
/// local copy is removed and, with `delete_remote`, its data documents are
/// deleted from the channel (otherwise they stay there, unreferenced).
/// Returns the number of node rows removed (1).
fn purge(
    conn: &Connection,
    vault: &[u8; 16],
    node: NodeId,
    delete_remote: bool,
) -> Result<usize, CatalogError> {
    let node = node.as_bytes();
    let blobs: Vec<Vec<u8>> = conn
        .prepare("SELECT DISTINCT blob_id FROM versions WHERE vault_id=?1 AND node_id=?2")?
        .query_map(params![vault, node], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    conn.execute(
        "DELETE FROM versions WHERE vault_id=?1 AND node_id=?2",
        params![vault, node],
    )?;
    let removed = conn.execute(
        "DELETE FROM nodes WHERE vault_id=?1 AND node_id=?2 AND parent_id IS NOT NULL",
        params![vault, node],
    )?;
    for blob in blobs {
        let kept: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM versions WHERE vault_id=?1 AND blob_id=?2)
             OR EXISTS(SELECT 1 FROM transfers t JOIN operations o ON o.operation_id=t.operation_id
                WHERE o.vault_id=?1 AND t.reused_blob_id=?2 AND o.state NOT IN ('complete','failed','cancelled'))",
            params![vault, blob],
            |r| r.get(0),
        )?;
        if kept {
            continue;
        }
        conn.execute(
            "INSERT OR IGNORE INTO remote_deletions(vault_id,chat_id,message_id,blob_id,sha256,size,state,delete_remote)
             SELECT r.vault_id,r.chat_id,r.message_id,r.blob_id,coalesce(b.stored_sha256,b.sha256),coalesce(b.stored_size,b.size),'pending',?3
             FROM remote_objects r JOIN blobs b ON b.vault_id=r.vault_id AND b.blob_id=r.blob_id
             WHERE r.vault_id=?1 AND r.blob_id=?2",
            params![vault, blob, delete_remote],
        )?;
        conn.execute(
            "DELETE FROM remote_objects WHERE vault_id=?1 AND blob_id=?2",
            params![vault, blob],
        )?;
        // The parts of a file in parts (#87), each checked by its own size
        // and SHA-256 before deletion.
        conn.execute(
            "INSERT OR IGNORE INTO remote_deletions(vault_id,chat_id,message_id,blob_id,sha256,size,state,delete_remote)
             SELECT vault_id,chat_id,message_id,blob_id,coalesce(stored_sha256,sha256),coalesce(stored_size,size),'pending',?3
             FROM blob_parts WHERE vault_id=?1 AND blob_id=?2",
            params![vault, blob, delete_remote],
        )?;
        conn.execute(
            "DELETE FROM blob_parts WHERE vault_id=?1 AND blob_id=?2",
            params![vault, blob],
        )?;
        conn.execute(
            "DELETE FROM cache_entries WHERE vault_id=?1 AND blob_id=?2",
            params![vault, blob],
        )?;
        conn.execute(
            "DELETE FROM blobs WHERE vault_id=?1 AND blob_id=?2",
            params![vault, blob],
        )?;
    }
    Ok(removed)
}

fn insert_version(
    conn: &Connection,
    event: &ValidatedEvent,
    vault: &[u8; 16],
    node: NodeId,
    version: VersionId,
    blob: BlobId,
) -> Result<(), CatalogError> {
    conn.execute("INSERT INTO versions(vault_id,version_id,node_id,blob_id,created_at) VALUES(?1,?2,?3,?4,?5)",params![vault,version.as_bytes(),node.as_bytes(),blob.as_bytes(),event.event.created_at.as_str()])?;
    Ok(())
}
