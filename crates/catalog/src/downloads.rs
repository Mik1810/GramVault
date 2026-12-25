//! Local download jobs. A row pins the content and destination at enqueue time.
use crate::{CatalogError, queries};
use gramvault_domain::{BlobId, JobId, LogicalName, NodeId, VaultId, VersionId};
use gramvault_protocol::scalars::Timestamp;
use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;
use std::path::{Path, PathBuf};

const COLUMNS: &str = "job_id,node_id,blob_id,name,size,destination,target,state,coalesce(finished_at,created_at),result,parts_done,earlier";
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
    /// An earlier version chosen by the user (#115), under a name of its own.
    #[serde(skip)]
    pub earlier: bool,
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
    /// One version of a file, current or not, saved as `name`.
    EnqueueVersion {
        node: NodeId,
        version: VersionId,
        name: LogicalName,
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
        earlier: raw.get(11)?,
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
        DownloadChange::EnqueueVersion { node, version, name, destination, at } => {
            enqueue_version(&tx, vault, node, version, &name, &destination, &at)?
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
            &format!("UPDATE downloads SET state='cancelled',finished_at=?3 WHERE vault_id=?1 AND job_id=?2 AND {ACTIVE}"),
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

fn absolute(destination: &Path) -> Result<&str, CatalogError> {
    destination
        .to_str()
        .filter(|_| destination.is_absolute())
        .ok_or(CatalogError::InvalidOptions)
}

fn enqueue_version(
    conn: &Connection,
    vault: VaultId,
    node: NodeId,
    version: VersionId,
    name: &LogicalName,
    destination: &Path,
    at: &Timestamp,
) -> Result<usize, CatalogError> {
    Ok(conn.execute(
        "INSERT INTO downloads(job_id,vault_id,node_id,version_id,blob_id,name,size,destination,state,created_at,earlier)
         SELECT ?1,v.vault_id,v.node_id,v.version_id,b.blob_id,?5,b.size,?6,'queued',?7,1
         FROM versions v JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
         WHERE v.vault_id=?2 AND v.node_id=?3 AND v.version_id=?4
         ON CONFLICT(vault_id,node_id,version_id,destination,earlier) WHERE state IN ('queued','running') DO NOTHING",
        params![
            JobId::new_random().as_bytes(),
            vault.as_bytes(),
            node.as_bytes(),
            version.as_bytes(),
            name.as_str(),
            absolute(destination)?,
            at.as_str()
        ],
    )?)
}

fn enqueue(
    conn: &Connection,
    vault: VaultId,
    nodes: &[NodeId],
    destination: &Path,
    at: &Timestamp,
) -> Result<usize, CatalogError> {
    let destination = absolute(destination)?;
    if nodes.is_empty() || nodes.len() > MAX_DOWNLOAD_BATCH {
        return Err(CatalogError::InvalidOptions);
    }
    let mut statement = conn.prepare_cached(
        "INSERT INTO downloads(job_id,vault_id,node_id,version_id,blob_id,name,size,destination,state,created_at)
         SELECT ?1,n.vault_id,n.node_id,v.version_id,b.blob_id,n.name,b.size,?4,'queued',?5
         FROM nodes n JOIN versions v ON v.vault_id=n.vault_id AND v.version_id=n.current_version_id
         JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
         WHERE n.vault_id=?2 AND n.node_id=?3 AND n.kind='file'
         ON CONFLICT(vault_id,node_id,version_id,destination,earlier) WHERE state IN ('queued','running') DO NOTHING",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        connection, migrations,
        tests::{metadata, seed},
        transactions,
    };
    use std::time::Duration;

    /// Downloads waiting when the catalog gets schema 21 are still there, and
    /// still the ones a second request finds.
    #[test]
    fn waiting_downloads_survive_the_migration() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = connection::open(
            &dir.path().join("catalog.sqlite3"),
            Duration::from_millis(30),
        )
        .unwrap();
        let to = |conn: &mut Connection, schema| {
            let backups = dir.path().join("backups");
            migrations::migrate_to(conn, &backups, Duration::from_secs(10), 0, schema, None)
                .unwrap();
        };
        to(&mut conn, 20);
        let seed = seed();
        transactions::create_vault(&mut conn, &seed).unwrap();
        let mut files = ["one.txt", "two.txt"].map(|name| metadata(&seed, name));
        files[1].size += 1;
        let out = dir.path().to_str().unwrap();
        for (n, file) in files.iter().enumerate() {
            transactions::file(&mut conn, file).unwrap();
            conn.execute(
                "INSERT INTO downloads(job_id,vault_id,node_id,version_id,blob_id,name,size,destination,target,parts_done,state,created_at)
                 VALUES(?1,?2,?3,?4,?5,'n',1,?6,'t',?7,?8,'2026-01-01T00:00:00Z')",
                params![
                    JobId::new_random().as_bytes(),
                    seed.vault_id.as_bytes(),
                    file.node_id.as_bytes(),
                    file.version_id.as_bytes(),
                    file.blob_id.as_bytes(),
                    out,
                    n as i64,
                    ["queued", "running"][n]
                ],
            )
            .unwrap();
        }
        to(&mut conn, migrations::SCHEMA_VERSION);
        let jobs = list(&conn, seed.vault_id, true, 9).unwrap();
        let kept: Vec<_> = jobs
            .iter()
            .map(|job| (job.state.as_str(), job.parts_done, job.earlier))
            .collect();
        assert_eq!(kept, [("queued", 0, false), ("running", 1, false)]);
        let at = Timestamp::parse("2026-01-02T00:00:00Z").unwrap();
        let again = DownloadChange::Enqueue {
            nodes: files.iter().map(|file| file.node_id).collect(),
            destination: dir.path().to_owned(),
            at,
        };
        assert_eq!(change(&mut conn, seed.vault_id, again).unwrap(), 0);
    }
}
