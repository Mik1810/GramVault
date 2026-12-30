//! Persistent multi-item jobs (#18): directory trash in post-order and
//! restore in pre-order. A job records its plan once; progress is per item.
//! An active job is also the lease on its subtree.
use crate::{CatalogError, queries};
use gramvault_domain::{JobId, NodeId, OperationId, VaultId};
use gramvault_protocol::scalars::Timestamp;
use rusqlite::{Connection, TransactionBehavior, params};

macro_rules! text_enum {
    ($name:ident {$($variant:ident => $value:literal),+ $(,)?}) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {$($variant),+}
        impl $name {
            pub fn as_str(self) -> &'static str {match self {$(Self::$variant => $value),+}}
            fn parse(value: &str) -> Result<Self, CatalogError> {
                match value {$($value => Ok(Self::$variant)),+, _ => Err(CatalogError::Corrupt)}
            }
        }
    };
}

text_enum!(JobKind {Trash => "trash", Restore => "restore", Import => "import"});
text_enum!(JobState {Queued => "queued", Running => "running", Paused => "paused", Complete => "complete", Failed => "failed", Cancelled => "cancelled"});
text_enum!(ItemState {Queued => "queued", Running => "running", Complete => "complete", Failed => "failed", Cancelled => "cancelled", Skipped => "skipped"});

impl JobState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Paused)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub job_id: JobId,
    pub kind: JobKind,
    pub state: JobState,
    pub root: NodeId,
    pub source_job: Option<JobId>,
    pub created_at: Timestamp,
    /// Stable short reason for a paused or failed job; never server text.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobItem {
    pub node_id: NodeId,
    /// Imports only: its path inside the folder, or the folder itself.
    pub source: Option<String>,
    pub position: u32,
    pub operation_id: Option<OperationId>,
    pub state: ItemState,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct JobItemUpdate {
    pub vault_id: VaultId,
    pub job_id: JobId,
    pub node_id: NodeId,
    /// Set once; a later value must be identical (enforced by trigger).
    pub operation_id: Option<OperationId>,
    pub state: ItemState,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewJob {
    pub job_id: JobId,
    pub kind: JobKind,
    pub root: NodeId,
    pub source_job: Option<JobId>,
    pub created_at: Timestamp,
    /// Nodes in execution order.
    pub items: Vec<NodeId>,
}

fn id16(bytes: Vec<u8>) -> Result<[u8; 16], CatalogError> {
    queries::bytes16(bytes)
}

fn reason_ok(text: &str) -> bool {
    !text.is_empty() && text.len() <= 128 && text.bytes().all(|b| b.is_ascii_graphic())
}

fn job_row(row: &rusqlite::Row<'_>) -> Result<Job, CatalogError> {
    let summary: Option<String> = row.get(6)?;
    let reason = summary
        .map(|s| serde_json::from_str::<serde_json::Value>(&s))
        .transpose()
        .map_err(|_| CatalogError::Corrupt)?
        .and_then(|v| v["reason"].as_str().map(str::to_owned));
    Ok(Job {
        job_id: JobId::from_bytes(id16(row.get(0)?)?)?,
        kind: JobKind::parse(&row.get::<_, String>(1)?)?,
        state: JobState::parse(&row.get::<_, String>(2)?)?,
        root: NodeId::from_bytes(id16(
            row.get::<_, Option<Vec<u8>>>(3)?
                .ok_or(CatalogError::Corrupt)?,
        )?)?,
        source_job: row
            .get::<_, Option<Vec<u8>>>(4)?
            .map(|b| Ok::<_, CatalogError>(JobId::from_bytes(id16(b)?)?))
            .transpose()?,
        created_at: Timestamp::parse(
            &row.get::<_, Option<String>>(5)?
                .ok_or(CatalogError::Corrupt)?,
        )
        .ok_or(CatalogError::Corrupt)?,
        reason,
    })
}

const JOB: &str =
    "SELECT job_id,kind,state,root_node_id,source_job_id,created_at,summary_json FROM jobs";

pub(crate) fn create(
    conn: &mut Connection,
    vault: VaultId,
    job: &NewJob,
) -> Result<Job, CatalogError> {
    // An import discovers its items while scanning; other jobs plan upfront.
    if (job.items.is_empty() && job.kind != JobKind::Import) || job.items.len() > 10_000_000 {
        return Err(CatalogError::InvalidOptions);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let record = queries::vault(&tx, vault)?;
    if let Some(reason) = record.read_only {
        return Err(gramvault_domain::DomainError::ReadOnly { reason }.into());
    }
    let busy: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE vault_id=?1 AND root_node_id=?2 AND state IN ('queued','running','paused'))",
        params![vault.as_bytes(), job.root.as_bytes()],
        |r| r.get(0),
    )?;
    if busy {
        return Err(CatalogError::TransferOccupied);
    }
    tx.execute(
        "INSERT INTO jobs(job_id,vault_id,kind,state,root_node_id,source_job_id,created_at) VALUES(?1,?2,?3,'queued',?4,?5,?6)",
        params![
            job.job_id.as_bytes(),
            vault.as_bytes(),
            job.kind.as_str(),
            job.root.as_bytes(),
            job.source_job.map(JobId::into_bytes),
            job.created_at.as_str()
        ],
    )?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO job_items(job_id,item_id,state,position) VALUES(?1,?2,'queued',?3)",
        )?;
        for (position, node) in job.items.iter().enumerate() {
            insert.execute(params![
                job.job_id.as_bytes(),
                node.as_bytes(),
                i64::try_from(position).map_err(|_| CatalogError::InvalidOptions)?
            ])?;
        }
    }
    let created = get_in(&tx, vault, job.job_id)?;
    tx.commit()?;
    Ok(created)
}

fn get_in(conn: &Connection, vault: VaultId, job: JobId) -> Result<Job, CatalogError> {
    let mut stmt = conn.prepare_cached(&format!("{JOB} WHERE vault_id=?1 AND job_id=?2"))?;
    let mut rows = stmt.query(params![vault.as_bytes(), job.as_bytes()])?;
    let row = rows.next()?.ok_or(CatalogError::NotFound)?;
    job_row(row)
}

pub(crate) fn get(conn: &Connection, vault: VaultId, job: JobId) -> Result<Job, CatalogError> {
    get_in(conn, vault, job)
}

pub(crate) fn active(conn: &Connection, vault: VaultId) -> Result<Vec<Job>, CatalogError> {
    let mut stmt = conn.prepare_cached(&format!(
        "{JOB} WHERE vault_id=?1 AND state IN ('queued','running','paused') ORDER BY created_at,job_id"
    ))?;
    let mut rows = stmt.query([vault.as_bytes()])?;
    let mut jobs = Vec::new();
    while let Some(row) = rows.next()? {
        jobs.push(job_row(row)?);
    }
    Ok(jobs)
}

/// Most recent completed trash job for this root: the source of a restore.
pub(crate) fn last_trash(
    conn: &Connection,
    vault: VaultId,
    root: NodeId,
) -> Result<Option<Job>, CatalogError> {
    let mut stmt = conn.prepare_cached(&format!(
        "{JOB} WHERE vault_id=?1 AND root_node_id=?2 AND kind='trash' AND state='complete' ORDER BY created_at DESC,rowid DESC LIMIT 1"
    ))?;
    let mut rows = stmt.query(params![vault.as_bytes(), root.as_bytes()])?;
    rows.next()?.map(job_row).transpose()
}

pub(crate) fn items(
    conn: &Connection,
    vault: VaultId,
    job: JobId,
) -> Result<Vec<JobItem>, CatalogError> {
    get_in(conn, vault, job)?;
    let mut stmt = conn.prepare_cached(
        "SELECT item_id,position,operation_id,state,error,source FROM job_items WHERE job_id=?1 ORDER BY position",
    )?;
    let mut rows = stmt.query([job.as_bytes()])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(JobItem {
            node_id: NodeId::from_bytes(id16(row.get(0)?)?)?,
            position: u32::try_from(row.get::<_, Option<i64>>(1)?.ok_or(CatalogError::Corrupt)?)
                .map_err(|_| CatalogError::Corrupt)?,
            operation_id: row
                .get::<_, Option<Vec<u8>>>(2)?
                .map(|b| Ok::<_, CatalogError>(OperationId::from_bytes(id16(b)?)?))
                .transpose()?,
            state: ItemState::parse(&row.get::<_, String>(3)?)?,
            error: row.get(4)?,
            source: row.get(5)?,
        });
    }
    Ok(items)
}

pub(crate) fn update_item(
    conn: &Connection,
    vault: VaultId,
    job: JobId,
    node: NodeId,
    operation: Option<OperationId>,
    state: ItemState,
    error: Option<&str>,
) -> Result<(), CatalogError> {
    if error.is_some_and(|e| !reason_ok(e)) {
        return Err(CatalogError::InvalidOptions);
    }
    get_in(conn, vault, job)?;
    let changed = conn.execute(
        "UPDATE job_items SET operation_id=COALESCE(?3,operation_id),state=?4,error=?5 WHERE job_id=?1 AND item_id=?2",
        params![
            job.as_bytes(),
            node.as_bytes(),
            operation.map(OperationId::into_bytes),
            state.as_str(),
            error
        ],
    )?;
    if changed == 0 {
        return Err(CatalogError::NotFound);
    }
    Ok(())
}

pub(crate) fn set_state(
    conn: &Connection,
    vault: VaultId,
    job: JobId,
    state: JobState,
    reason: Option<&str>,
) -> Result<Job, CatalogError> {
    if reason.is_some_and(|r| !reason_ok(r)) {
        return Err(CatalogError::InvalidOptions);
    }
    let current = get_in(conn, vault, job)?;
    if !current.state.is_active() && current.state != state {
        return Err(CatalogError::InvalidTransition);
    }
    let summary = reason.map(|r| serde_json::json!({ "reason": r }).to_string());
    conn.execute(
        "UPDATE jobs SET state=?3,summary_json=?4 WHERE vault_id=?1 AND job_id=?2",
        params![vault.as_bytes(), job.as_bytes(), state.as_str(), summary],
    )?;
    get_in(conn, vault, job)
}

/// One discovered import entry. `node_id` is derived from the job and the
/// relative source path, so a rescan after a crash finds the same item.
#[derive(Debug, Clone)]
pub struct DiscoveredItem {
    pub node_id: NodeId,
    pub parent: Option<NodeId>,
    pub source: String,
    pub operation_id: Option<OperationId>,
    pub state: ItemState,
    pub error: Option<String>,
}

/// Appends a bounded batch in one transaction. Items already recorded are
/// left as they are; new ones continue the position sequence.
pub(crate) fn append_items(
    conn: &mut Connection,
    vault: VaultId,
    job: JobId,
    batch: &[DiscoveredItem],
) -> Result<usize, CatalogError> {
    if batch.len() > 4096
        || batch.iter().any(|item| {
            item.source.is_empty()
                || item.source.len() > 32_768
                || item.error.as_deref().is_some_and(|e| !reason_ok(e))
        })
    {
        return Err(CatalogError::InvalidOptions);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !get_in(&tx, vault, job)?.state.is_active() {
        return Err(CatalogError::InvalidTransition);
    }
    let mut added = 0;
    {
        let mut insert = tx.prepare_cached(
            "INSERT OR IGNORE INTO job_items(job_id,item_id,parent_item_id,source,operation_id,state,error,position)
             SELECT ?1,?2,?3,?4,?5,?6,?7,COALESCE(MAX(position),-1)+1 FROM job_items WHERE job_id=?1",
        )?;
        for item in batch {
            added += insert.execute(params![
                job.as_bytes(),
                item.node_id.as_bytes(),
                item.parent.map(NodeId::into_bytes),
                item.source,
                item.operation_id.map(OperationId::into_bytes),
                item.state.as_str(),
                item.error
            ])?;
        }
    }
    tx.commit()?;
    Ok(added)
}

/// Active subtree, every child before its parent (deepest level first). The
/// reverse order puts every parent before its children. Trashed subtrees
/// are not entered: their descendants were trashed with them or earlier.
pub(crate) fn active_subtree(
    conn: &Connection,
    vault: VaultId,
    root: NodeId,
) -> Result<Vec<NodeId>, CatalogError> {
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE sub(node_id,depth) AS (
            SELECT node_id,0 FROM nodes WHERE vault_id=?1 AND node_id=?2 AND deleted_at IS NULL
            UNION ALL
            SELECT n.node_id,s.depth+1 FROM nodes n JOIN sub s ON n.vault_id=?1 AND n.parent_id=s.node_id
            WHERE n.deleted_at IS NULL AND s.depth<4096)
         SELECT node_id FROM sub ORDER BY depth DESC,node_id",
    )?;
    let mut rows = stmt.query(params![vault.as_bytes(), root.as_bytes()])?;
    let mut nodes = Vec::new();
    while let Some(row) = rows.next()? {
        nodes.push(NodeId::from_bytes(id16(row.get(0)?)?)?);
    }
    if nodes.is_empty() {
        return Err(CatalogError::NotFound);
    }
    Ok(nodes)
}

/// Nodes to purge with their revisions, every child before its parent.
/// `roots` must be in the trash; `None` takes every top-level trashed node
/// (the whole trash). Descendants of a trashed folder are all trashed.
pub(crate) fn purge_plan(
    conn: &Connection,
    vault: VaultId,
    roots: Option<&[NodeId]>,
) -> Result<Vec<(NodeId, gramvault_domain::Revision)>, CatalogError> {
    let tops: Vec<NodeId> = match roots {
        Some(roots) => {
            for root in roots {
                let trashed: Option<bool> = conn
                    .query_row(
                        "SELECT deleted_at IS NOT NULL FROM nodes WHERE vault_id=?1 AND node_id=?2 AND parent_id IS NOT NULL",
                        params![vault.as_bytes(), root.as_bytes()],
                        |r| r.get(0),
                    )
                    .map(Some)
                    .or_else(|error| match error {
                        rusqlite::Error::QueryReturnedNoRows => Ok(None),
                        other => Err(other),
                    })?;
                match trashed {
                    Some(true) => {}
                    Some(false) => {
                        return Err(gramvault_domain::DomainError::Conflict {
                            node: Some(*root),
                            reason: gramvault_domain::errors::ConflictReason::NotTrashed,
                        }
                        .into());
                    }
                    None => return Err(CatalogError::NotFound),
                }
            }
            roots.to_vec()
        }
        None => {
            let mut stmt = conn.prepare_cached(
                "SELECT n.node_id FROM nodes n JOIN nodes p ON p.vault_id=n.vault_id AND p.node_id=n.parent_id
                 WHERE n.vault_id=?1 AND n.deleted_at IS NOT NULL AND p.deleted_at IS NULL ORDER BY n.node_id",
            )?;
            let mut rows = stmt.query(params![vault.as_bytes()])?;
            let mut tops = Vec::new();
            while let Some(row) = rows.next()? {
                tops.push(NodeId::from_bytes(id16(row.get(0)?)?)?);
            }
            tops
        }
    };
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE sub(node_id,depth) AS (
            SELECT node_id,0 FROM nodes WHERE vault_id=?1 AND node_id=?2
            UNION ALL
            SELECT n.node_id,s.depth+1 FROM nodes n JOIN sub s ON n.vault_id=?1 AND n.parent_id=s.node_id
            WHERE s.depth<4096)
         SELECT s.node_id,n.revision FROM sub s JOIN nodes n ON n.vault_id=?1 AND n.node_id=s.node_id
         ORDER BY s.depth DESC,s.node_id",
    )?;
    let mut plan = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for top in tops {
        let mut rows = stmt.query(params![vault.as_bytes(), top.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let node = NodeId::from_bytes(id16(row.get(0)?)?)?;
            let revision = gramvault_domain::Revision::new(
                u64::try_from(row.get::<_, i64>(1)?).map_err(|_| CatalogError::Corrupt)?,
            )
            .map_err(|_| CatalogError::Corrupt)?;
            if seen.insert(node) {
                plan.push((node, revision));
            }
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests;
