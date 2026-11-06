use crate::CatalogError;
use gramvault_domain::{
    commands::{Command, ValidatedCommand, ValidationContext},
    errors::{ConflictReason, ReadOnlyReason},
    nodes::Children,
    *,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{collections::VecDeque, path::Path};

pub(crate) const NODE_COLUMNS: &str =
    "node_id,parent_id,kind,name,name_key,revision,deleted_at IS NOT NULL,vault_id";
pub const CHILDREN_FIRST: &str = "SELECT node_id,name,kind,revision FROM nodes WHERE vault_id=?1 AND parent_id=?2 AND deleted_at IS NULL ORDER BY name_key COLLATE BINARY,node_id LIMIT ?3";
pub const CHILDREN_NEXT: &str = "SELECT node_id,name,kind,revision FROM nodes WHERE vault_id=?1 AND parent_id=?2 AND deleted_at IS NULL AND (name_key,node_id)>(?3,?4) ORDER BY name_key COLLATE BINARY,node_id LIMIT ?5";
pub const SEARCH_RANGE: &str = "SELECT node_id,name FROM nodes WHERE vault_id=?1 AND deleted_at IS NULL AND name_key>=?2 COLLATE BINARY AND name_key<?3 COLLATE BINARY ORDER BY name_key COLLATE BINARY,node_id LIMIT ?4";

#[derive(Debug, Clone)]
pub struct VaultRecord {
    pub vault_id: VaultId,
    pub account_id: i64,
    pub chat_id: i64,
    pub root_id: NodeId,
    pub writer_id: WriterId,
    pub policy: VaultPolicy,
    pub head_seq: u64,
    pub head_hash: Hash256,
    pub read_only: Option<ReadOnlyReason>,
}
impl VaultRecord {
    pub fn context(&self) -> ValidationContext {
        ValidationContext {
            vault_id: self.vault_id,
            root_id: self.root_id,
            policy: self.policy,
            read_only: self.read_only,
        }
    }
}

pub(crate) fn bytes16(data: Vec<u8>) -> Result<[u8; 16], CatalogError> {
    data.try_into().map_err(|_| CatalogError::Corrupt)
}
fn readonly(text: Option<String>) -> Result<Option<ReadOnlyReason>, CatalogError> {
    Ok(match text.as_deref() {
        None => None,
        Some("unknown_protocol") => Some(ReadOnlyReason::UnknownProtocol),
        Some("event_fork") => Some(ReadOnlyReason::EventFork),
        Some("event_gap") => Some(ReadOnlyReason::EventGap),
        Some("writer_mismatch") => Some(ReadOnlyReason::WriterMismatch),
        Some("insufficient_permissions") => Some(ReadOnlyReason::InsufficientPermissions),
        _ => return Err(CatalogError::Corrupt),
    })
}
pub(crate) fn vault(conn: &Connection, id: VaultId) -> Result<VaultRecord, CatalogError> {
    let mut stmt=conn.prepare_cached("SELECT account_id,chat_id,root_id,writer_id,max_depth,max_name_utf8_bytes,head_seq,head_hash,read_only_reason FROM vaults WHERE vault_id=?1")?;
    let mut rows = stmt.query([id.as_bytes()])?;
    let row = rows.next()?.ok_or(CatalogError::NotFound)?;
    Ok(VaultRecord {
        vault_id: id,
        account_id: row.get(0)?,
        chat_id: row.get(1)?,
        root_id: NodeId::from_bytes(bytes16(row.get(2)?)?)?,
        writer_id: WriterId::from_bytes(bytes16(row.get(3)?)?)?,
        policy: VaultPolicy::new(row.get(4)?, row.get(5)?)?,
        head_seq: u64::try_from(row.get::<_, i64>(6)?).map_err(|_| CatalogError::Corrupt)?,
        head_hash: Hash256::from_bytes(
            row.get::<_, Vec<u8>>(7)?
                .try_into()
                .map_err(|_| CatalogError::Corrupt)?,
        ),
        read_only: readonly(row.get(8)?)?,
    })
}
fn decode(row: &rusqlite::Row<'_>) -> Result<Node, CatalogError> {
    let name = row
        .get::<_, Option<String>>(3)?
        .map(LogicalName::new)
        .transpose()?;
    let key: Option<String> = row.get(4)?;
    if name.as_ref().map(|n| n.key().as_str()) != key.as_deref() {
        return Err(CatalogError::Corrupt);
    }
    Ok(Node {
        id: NodeId::from_bytes(bytes16(row.get(0)?)?)?,
        parent_id: row
            .get::<_, Option<Vec<u8>>>(1)?
            .map(|b| NodeId::from_bytes(bytes16(b)?).map_err(CatalogError::from))
            .transpose()?,
        kind: match row.get::<_, String>(2)?.as_str() {
            "dir" => NodeKind::Directory,
            "file" => NodeKind::File,
            _ => return Err(CatalogError::Corrupt),
        },
        name,
        revision: Revision::new(
            u64::try_from(row.get::<_, i64>(5)?).map_err(|_| CatalogError::Corrupt)?,
        )?,
        trashed: row.get(6)?,
        vault_id: VaultId::from_bytes(bytes16(row.get(7)?)?)?,
    })
}
pub(crate) fn get_node(
    conn: &Connection,
    vault: VaultId,
    id: NodeId,
) -> Result<Option<Node>, CatalogError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {NODE_COLUMNS} FROM nodes WHERE vault_id=?1 AND node_id=?2"
    ))?;
    let mut rows = stmt.query(params![vault.as_bytes(), id.as_bytes()])?;
    rows.next()?.map(decode).transpose()
}
fn domain_error(error: CatalogError, node: NodeId) -> DomainError {
    match error {
        CatalogError::Domain(e) => e,
        CatalogError::Corrupt => DomainError::Conflict {
            node: Some(node),
            reason: ConflictReason::InvalidSnapshot,
        },
        _ => DomainError::CatalogUnavailable,
    }
}

pub struct SqlTreeView<'a> {
    conn: &'a Connection,
    vault: VaultId,
    cancel: Option<&'a AtomicBool>,
}
impl<'a> SqlTreeView<'a> {
    pub(crate) fn new(conn: &'a Connection, vault: VaultId) -> Self {
        Self {
            conn,
            vault,
            cancel: None,
        }
    }
    fn cancelled(&self) -> Result<(), DomainError> {
        if self.cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            Err(DomainError::CatalogUnavailable)
        } else {
            Ok(())
        }
    }
}
struct ChildPages<'a> {
    conn: &'a Connection,
    vault: VaultId,
    parent: NodeId,
    cursor: Option<NodeId>,
    pending: VecDeque<Node>,
    done: bool,
    cancel: Option<&'a AtomicBool>,
}
impl ChildPages<'_> {
    fn refill(&mut self) -> Result<(), CatalogError> {
        let sql = if self.cursor.is_some() {
            format!(
                "SELECT {NODE_COLUMNS} FROM nodes WHERE vault_id=?1 AND parent_id=?2 AND node_id>?3 ORDER BY node_id LIMIT 128"
            )
        } else {
            format!(
                "SELECT {NODE_COLUMNS} FROM nodes WHERE vault_id=?1 AND parent_id=?2 ORDER BY node_id LIMIT 128"
            )
        };
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = if let Some(cursor) = self.cursor {
            stmt.query(params![
                self.vault.as_bytes(),
                self.parent.as_bytes(),
                cursor.as_bytes()
            ])?
        } else {
            stmt.query(params![self.vault.as_bytes(), self.parent.as_bytes()])?
        };
        while let Some(row) = rows.next()? {
            self.pending.push_back(decode(row)?);
        }
        self.done = self.pending.len() < 128;
        if let Some(last) = self.pending.back() {
            self.cursor = Some(last.id);
        }
        Ok(())
    }
}
impl Iterator for ChildPages<'_> {
    type Item = Result<Node, DomainError>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done && self.pending.is_empty() {
            return None;
        }
        if self.cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            self.pending.clear();
            self.done = true;
            return Some(Err(DomainError::CatalogUnavailable));
        }
        if self.pending.is_empty()
            && !self.done
            && let Err(e) = self.refill()
        {
            self.done = true;
            self.pending.clear();
            return Some(Err(domain_error(e, self.parent)));
        }
        self.pending.pop_front().map(Ok)
    }
}
impl TreeView for SqlTreeView<'_> {
    fn node(&self, id: NodeId) -> Result<Option<Node>, DomainError> {
        self.cancelled()?;
        get_node(self.conn, self.vault, id).map_err(|e| domain_error(e, id))
    }
    fn children(&self, parent: NodeId) -> Result<Children<'_>, DomainError> {
        self.cancelled()?;
        Ok(Box::new(ChildPages {
            conn: self.conn,
            vault: self.vault,
            parent,
            cursor: None,
            pending: VecDeque::new(),
            done: false,
            cancel: self.cancel,
        }))
    }
    fn active_name_owner(
        &self,
        vault: VaultId,
        parent: NodeId,
        key: &NameKey,
        exclude: Option<NodeId>,
    ) -> Result<Option<NodeId>, DomainError> {
        self.cancelled()?;
        if vault != self.vault {
            return Err(DomainError::CatalogUnavailable);
        }
        let sql = "SELECT node_id FROM nodes WHERE vault_id=?1 AND parent_id=?2 AND deleted_at IS NULL AND name_key=?3 COLLATE BINARY AND (?4 IS NULL OR node_id<>?4) LIMIT 1";
        let bytes: Option<Vec<u8>> = self
            .conn
            .query_row(
                sql,
                params![
                    vault.as_bytes(),
                    parent.as_bytes(),
                    key.as_str(),
                    exclude.map(NodeId::into_bytes)
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| domain_error(e.into(), parent))?;
        bytes
            .map(|b| NodeId::from_bytes(bytes16(b).map_err(|e| domain_error(e, parent))?))
            .transpose()
    }
}

pub(crate) fn validate(
    conn: &mut Connection,
    command: &Command,
    cancel: &AtomicBool,
) -> Result<ValidatedCommand, CatalogError> {
    let tx = conn.transaction()?;
    let record = vault(&tx, command.vault_id)?;
    let mut view = SqlTreeView::new(&tx, command.vault_id);
    view.cancel = Some(cancel);
    let result = gramvault_domain::commands::validate(command, &view, &record.context())?;
    tx.commit()?;
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointInfo {
    pub busy: i64,
    pub wal_frames: i64,
    pub checkpointed_frames: i64,
}
pub(crate) fn checkpoint(
    conn: &Connection,
    truncate: bool,
) -> Result<CheckpointInfo, CatalogError> {
    Ok(conn.query_row(
        if truncate {
            "PRAGMA wal_checkpoint(TRUNCATE)"
        } else {
            "PRAGMA wal_checkpoint(PASSIVE)"
        },
        [],
        |r| {
            Ok(CheckpointInfo {
                busy: r.get(0)?,
                wal_frames: r.get(1)?,
                checkpointed_frames: r.get(2)?,
            })
        },
    )?)
}
#[derive(Debug, Clone)]
pub struct CatalogInfo {
    pub sqlite_version: String,
    pub schema_version: u32,
    pub foreign_keys: bool,
    pub journal_mode: String,
    pub synchronous: i64,
    pub busy_timeout_ms: u64,
    pub wal_autocheckpoint: u32,
    pub wal_bytes: u64,
}
pub(crate) fn info(conn: &Connection, path: &Path) -> Result<CatalogInfo, CatalogError> {
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    Ok(CatalogInfo {
        sqlite_version: rusqlite::version().to_owned(),
        schema_version: conn.query_row("PRAGMA user_version", [], |r| r.get(0))?,
        foreign_keys: conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?,
        journal_mode: conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?,
        synchronous: conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?,
        busy_timeout_ms: u64::try_from(
            conn.query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))?,
        )
        .map_err(|_| CatalogError::Corrupt)?,
        wal_autocheckpoint: conn.query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))?,
        wal_bytes: std::fs::metadata(Path::new(&wal)).map_or(0, |m| m.len()),
    })
}
pub(crate) fn integrity(conn: &Connection) -> Result<(), CatalogError> {
    let quick: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    let foreign: i64 =
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })?;
    let roots:i64=conn.query_row("SELECT count(*) FROM vaults v LEFT JOIN nodes n ON n.vault_id=v.vault_id AND n.node_id=v.root_id WHERE n.node_id IS NULL OR n.parent_id IS NOT NULL OR n.kind<>'dir' OR n.deleted_at IS NOT NULL",[],|r|r.get(0))?;
    if quick != "ok" || foreign != 0 || roots != 0 {
        return Err(CatalogError::Corrupt);
    }
    Ok(())
}
