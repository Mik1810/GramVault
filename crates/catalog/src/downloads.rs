//! Local download jobs. A row pins the content and destination at enqueue time.
use crate::{CatalogError, queries};
use gramvault_domain::{BlobId, JobId, LogicalName, NodeId, VaultId};
use gramvault_protocol::scalars::Timestamp;
use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;
use std::path::{Path, PathBuf};

const COLUMNS: &str = "job_id,node_id,blob_id,name,size,destination,target,state,coalesce(finished_at,created_at),result,parts_done";
const ACTIVE: &str = "state IN ('queued','running')";
const KEEP_RECENT: u16 = 30;
pub const MAX_DOWNLOAD_BATCH: usize = 1000;

#[derive(Debug, Clone, Serialize)]
pub struct DownloadJob {
    pub id: JobId,
    #[serde(skip)]
    pub node: NodeId,
    #[serde(skip)]
    pub blob: BlobId,
    pub name: LogicalName,
    pub bytes: u64,
    #[serde(skip)]
    pub destination: PathBuf,
    #[serde(skip)]
    pub target: Option<LogicalName>,
    #[serde(skip)]
    pub parts_done: usize,
    pub state: String,
    pub at: String,
    pub result: Option<serde_json::Value>,
}

pub enum DownloadChange {
    Enqueue {
        nodes: Vec<NodeId>,
        destination: PathBuf,
        at: Timestamp,
    },
    Start(JobId),
    Target(JobId, LogicalName),
    PartsDone(JobId, usize),
    Finish {
        job: JobId,
        ok: bool,
        result: serde_json::Value,
        at: Timestamp,
    },
    Cancel(JobId, Timestamp),
}

fn row(raw: &rusqlite::Row<'_>) -> Result<DownloadJob, CatalogError> {
    let result: Option<String> = raw.get(9)?;
    Ok(DownloadJob {
        id: JobId::from_bytes(queries::bytes16(raw.get(0)?)?)?,
        node: NodeId::from_bytes(queries::bytes16(raw.get(1)?)?)?,
        blob: BlobId::from_bytes(queries::bytes16(raw.get(2)?)?)?,
        name: LogicalName::new(raw.get::<_, String>(3)?)?,
        bytes: u64::try_from(raw.get::<_, i64>(4)?).map_err(|_| CatalogError::Corrupt)?,
        destination: PathBuf::from(raw.get::<_, String>(5)?),
        target: raw
            .get::<_, Option<String>>(6)?
            .map(LogicalName::new)
            .transpose()?,
        state: raw.get(7)?,
        at: raw.get(8)?,
        parts_done: usize::try_from(raw.get::<_, i64>(10)?).map_err(|_| CatalogError::Corrupt)?,
        result: result
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .map_err(|_| CatalogError::Corrupt)?,
    })
}

pub(crate) fn list(
    conn: &Connection,
    vault: VaultId,
    active: bool,
    limit: u16,
) -> Result<Vec<DownloadJob>, CatalogError> {
    let order = if active {
        "state IN ('queued','running') ORDER BY sequence"
    } else {
        "finished_at IS NOT NULL ORDER BY finished_at DESC,sequence DESC"
    };
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM downloads WHERE vault_id=?1 AND {order} LIMIT ?2"
    ))?;
    let mut rows = statement.query(params![vault.as_bytes(), limit])?;
    let mut jobs = Vec::new();
    while let Some(record) = rows.next()? {
        jobs.push(row(record)?);
    }
    Ok(jobs)
}

pub(crate) fn count(conn: &Connection, vault: VaultId) -> Result<u64, CatalogError> {
    let count: i64 = conn.query_row(
        &format!("SELECT count(*) FROM downloads WHERE vault_id=?1 AND {ACTIVE}"),
        [vault.as_bytes()],
        |row| row.get(0),
    )?;
    u64::try_from(count).map_err(|_| CatalogError::Corrupt)
}

pub(crate) fn change(
    conn: &mut Connection,
    vault: VaultId,
    change: DownloadChange,
) -> Result<usize, CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed = match change {
        DownloadChange::Enqueue { nodes, destination, at } => {
            enqueue(&tx, vault, &nodes, &destination, &at)?
        }
        DownloadChange::Start(job) => tx.execute(
            "UPDATE downloads SET state='running' WHERE vault_id=?1 AND job_id=?2 AND state='queued'",
            params![vault.as_bytes(), job.as_bytes()],
        )?,
        DownloadChange::Target(job, name) => tx.execute(
            "UPDATE downloads SET target=?3 WHERE vault_id=?1 AND job_id=?2 AND state='running'",
            params![vault.as_bytes(), job.as_bytes(), name.as_str()],
        )?,
        DownloadChange::PartsDone(job, count) => tx.execute(
            "UPDATE downloads SET parts_done=?3 WHERE vault_id=?1 AND job_id=?2 AND state='running'",
            params![vault.as_bytes(), job.as_bytes(), i64::try_from(count).map_err(|_| CatalogError::InvalidOptions)?],
        )?,
        DownloadChange::Finish { job, ok, result, at } => tx.execute(
            "UPDATE downloads SET state=?3,finished_at=?4,result=?5 WHERE vault_id=?1 AND job_id=?2 AND state='running'",
            params![vault.as_bytes(), job.as_bytes(), if ok { "complete" } else { "failed" }, at.as_str(), result.to_string()],
        )?,
        DownloadChange::Cancel(job, at) => tx.execute(
            "UPDATE downloads SET state='cancelled',finished_at=?3 WHERE vault_id=?1 AND job_id=?2 AND state='queued'",
            params![vault.as_bytes(), job.as_bytes(), at.as_str()],
        )?,
    };
    tx.execute(
        "DELETE FROM downloads WHERE sequence IN (
            SELECT sequence FROM downloads WHERE vault_id=?1 AND finished_at IS NOT NULL
            ORDER BY finished_at DESC,sequence DESC LIMIT -1 OFFSET ?2
        )",
        params![vault.as_bytes(), KEEP_RECENT],
    )?;
    tx.commit()?;
    Ok(changed)
}

fn enqueue(
    conn: &Connection,
    vault: VaultId,
    nodes: &[NodeId],
    destination: &Path,
    at: &Timestamp,
) -> Result<usize, CatalogError> {
    let destination = destination
        .to_str()
        .filter(|_| destination.is_absolute())
        .ok_or(CatalogError::InvalidOptions)?;
    if nodes.is_empty() || nodes.len() > MAX_DOWNLOAD_BATCH {
        return Err(CatalogError::InvalidOptions);
    }
    let mut statement = conn.prepare_cached(
        "INSERT INTO downloads(job_id,vault_id,node_id,version_id,blob_id,name,size,destination,state,created_at)
         SELECT ?1,n.vault_id,n.node_id,v.version_id,b.blob_id,n.name,b.size,?4,'queued',?5
         FROM nodes n JOIN versions v ON v.vault_id=n.vault_id AND v.version_id=n.current_version_id
         JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
         WHERE n.vault_id=?2 AND n.node_id=?3 AND n.kind='file'
         ON CONFLICT(vault_id,node_id,version_id,destination) WHERE state IN ('queued','running') DO NOTHING",
    )?;
    let mut changed = 0;
    for node in nodes {
        changed += statement.execute(params![
            JobId::new_random().as_bytes(),
            vault.as_bytes(),
            node.as_bytes(),
            destination,
            at.as_str()
        ])?;
    }
    Ok(changed)
}
