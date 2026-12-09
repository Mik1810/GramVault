use super::*;
use gramvault_protocol::wire::{BlobRef, Mutation, ValidatedEvent};

pub(super) fn canonical(mut intention: Intention) -> Result<Intention, CatalogError> {
    if intention.format_version != 1
        || intention.dependencies.len() > 128
        || intention.revisions.len() > 128
    {
        return Err(CatalogError::InvalidIntention);
    }
    intention.dependencies.sort();
    intention.revisions.sort_by_key(|r| r.node_id);
    if intention.dependencies.windows(2).any(|p| p[0] == p[1])
        || intention
            .dependencies
            .contains(&intention.command.operation_id)
        || intention
            .revisions
            .windows(2)
            .any(|p| p[0].node_id == p[1].node_id)
    {
        return Err(CatalogError::InvalidIntention);
    }
    if let DataPlan::Upload { source } = &intention.data
        && (!source.is_absolute()
            || source.as_os_str().len() > 32768
            || source.to_str().is_none_or(|p| p.contains('\0'))
            || !matches!(
                intention.command.action,
                Action::CreateFile { .. } | Action::AddFileVersion { .. }
            ))
    {
        return Err(CatalogError::InvalidIntention);
    }
    Ok(intention)
}
pub(super) fn kind(action: &Action) -> &'static str {
    match action {
        Action::CreateDirectory { .. } => "dir_create",
        Action::CreateFile { .. } => "file_create",
        Action::Rename { .. } => "node_rename",
        Action::Move { .. } => "node_move",
        Action::AddFileVersion { .. } => "file_version_add",
        Action::Trash { .. } => "node_trash",
        Action::Restore { .. } => "node_restore",
        Action::Purge { .. } => "node_purge",
    }
}
pub(super) fn blob_id(action: &Action) -> Option<BlobId> {
    match action {
        Action::CreateFile { blob_id, .. } | Action::AddFileVersion { blob_id, .. } => {
            Some(*blob_id)
        }
        _ => None,
    }
}

pub(super) fn effective_action(op: &OperationSnapshot) -> Action {
    let mut action = op.intention.command.action.clone();
    if let Some(reused) = op.transfer.as_ref().and_then(|t| t.reused_blob_id) {
        match &mut action {
            Action::CreateFile { blob_id, .. } | Action::AddFileVersion { blob_id, .. } => {
                *blob_id = reused
            }
            _ => {}
        }
    }
    action
}
pub(super) fn number(value: i64) -> Result<u64, CatalogError> {
    u64::try_from(value).map_err(|_| CatalogError::Corrupt)
}
fn hash(value: Vec<u8>) -> Result<Hash256, CatalogError> {
    Ok(Hash256::from_bytes(
        value.try_into().map_err(|_| CatalogError::Corrupt)?,
    ))
}
/// The sealed size and SHA-256 columns of an upload (#90): both or neither.
fn stored(
    (size, sha256): (Option<i64>, Option<Vec<u8>>),
) -> Result<Option<(u64, Hash256)>, CatalogError> {
    match (size, sha256) {
        (None, None) => Ok(None),
        (Some(size), Some(sha256)) => Ok(Some((number(size)?, hash(sha256)?))),
        _ => Err(CatalogError::Corrupt),
    }
}

/// An encrypted archive (#90), whose frozen events are sealed.
fn encrypted(conn: &Connection, vault: VaultId) -> Result<bool, CatalogError> {
    Ok(queries::recipient(conn, vault)?.is_some())
}

pub(super) fn load(
    conn: &Connection,
    vault: VaultId,
    id: OperationId,
) -> Result<OperationSnapshot, CatalogError> {
    let mut stmt=conn.prepare_cached("SELECT payload_json,state,transition_revision,attempts,resume_state,retry_due_ms,last_error,cancel_requested,kind,created_at FROM operations WHERE vault_id=?1 AND operation_id=?2")?;
    let mut rows = stmt.query(params![vault.as_bytes(), id.as_bytes()])?;
    let row = rows.next()?.ok_or(CatalogError::NotFound)?;
    let payload: String = row.get(0)?;
    if payload.len() > 1_048_576 {
        return Err(CatalogError::Corrupt);
    }
    let intention: Intention = serde_json::from_str(&payload).map_err(|_| CatalogError::Corrupt)?;
    if canonical(intention.clone())? != intention
        || intention.command.vault_id != vault
        || intention.command.operation_id != id
        || kind(&intention.command.action) != row.get::<_, String>(8)?
    {
        return Err(CatalogError::Corrupt);
    }
    let created_at = Timestamp::parse(&row.get::<_, String>(9)?).ok_or(CatalogError::Corrupt)?;
    let state = OperationState::parse(&row.get::<_, String>(1)?)?;
    let resume_state = row
        .get::<_, Option<String>>(4)?
        .map(|s| OperationState::parse(&s))
        .transpose()?;
    let retry_due_ms: Option<i64> = row.get(5)?;
    let failure = row
        .get::<_, Option<String>>(6)?
        .map(|s| FailureCode::parse(&s))
        .transpose()?;
    let transfer=conn.query_row("SELECT phase,staging_path,bytes_total,sha256,bytes_done,temp_message_id,final_message_id,reused_blob_id,stored_size,stored_sha256 FROM transfers WHERE operation_id=?1 AND direction='upload'",[id.as_bytes()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<i64>>(2)?,r.get::<_,Option<Vec<u8>>>(3)?,r.get::<_,i64>(4)?,r.get::<_,Option<i64>>(5)?,r.get::<_,Option<i64>>(6)?,r.get::<_,Option<Vec<u8>>>(7)?,(r.get::<_,Option<i64>>(8)?,r.get::<_,Option<Vec<u8>>>(9)?)))).optional()?
        .map(|(phase,path,size,sha,done,temp,final_id,reused,sealed)|Ok::<_,CatalogError>(TransferSnapshot {phase:TransferState::parse(&phase)?,staging_path:path.map(Into::into),size:size.map(number).transpose()?,sha256:sha.map(hash).transpose()?,bytes_done:number(done)?,temporary_message_id:temp,final_message_id:final_id,reused_blob_id:reused.map(|bytes| BlobId::from_bytes(queries::bytes16(bytes)?).map_err(CatalogError::from)).transpose()?,stored:stored(sealed)?})).transpose()?;
    let mut part_stmt = conn.prepare_cached(
        "SELECT part_index,size,sha256,phase,temp_message_id,final_message_id,stored_size,stored_sha256 FROM transfer_parts WHERE operation_id=?1 ORDER BY part_index",
    )?;
    let parts = part_stmt
        .query_map([id.as_bytes()], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<i64>>(5)?,
                (r.get::<_, Option<i64>>(6)?, r.get::<_, Option<Vec<u8>>>(7)?),
            ))
        })?
        .map(|row| {
            let (index, size, sha, phase, temp, final_id, sealed) = row?;
            Ok(PartSnapshot {
                index: u16::try_from(index).map_err(|_| CatalogError::Corrupt)?,
                size: number(size)?,
                sha256: hash(sha)?,
                phase: PartState::parse(&phase)?,
                temporary_message_id: temp,
                final_message_id: final_id,
                stored: stored(sealed)?,
            })
        })
        .collect::<Result<Vec<_>, CatalogError>>()?;
    // Parts are numbered 1, 2, 3… without gaps, and belong to an upload.
    if parts
        .iter()
        .enumerate()
        .any(|(i, p)| usize::from(p.index) != i + 1)
        || (!parts.is_empty() && transfer.is_none())
    {
        return Err(CatalogError::Corrupt);
    }
    let event=conn.query_row("SELECT seq,event_id,event_hash,prev_hash,event_bytes,state,final_message_id,temp_message_id FROM outbox WHERE vault_id=?1 AND operation_id=?2",params![vault.as_bytes(),id.as_bytes()],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,Vec<u8>>(1)?,r.get::<_,Vec<u8>>(2)?,r.get::<_,Vec<u8>>(3)?,r.get::<_,Vec<u8>>(4)?,r.get::<_,String>(5)?,r.get::<_,Option<i64>>(6)?,r.get::<_,Option<i64>>(7)?))).optional()?
        .map(|(seq,event_id,event_hash,previous,bytes,state,final_id,temp_id)|Ok::<_,CatalogError>(FrozenEvent {temporary_message_id:temp_id,seq:number(seq)?,event_id:EventId::from_bytes(crate::queries::bytes16(event_id)?)?,hash:hash(event_hash)?,previous_hash:hash(previous)?,bytes,state:OutboxState::parse(&state)?,final_message_id:final_id})).transpose()?;
    if let Some(e) = &event
        && encrypted(conn, vault)?
    {
        // Sealed (#90): the plaintext was checked against these columns
        // when frozen, with the key; here the bytes must still be those.
        if Hash256::from(gramvault_protocol::sha256(&e.bytes)) != e.hash {
            return Err(CatalogError::Corrupt);
        }
    } else if let Some(e) = &event {
        let wire = ValidatedEvent::parse(&e.bytes).map_err(|_| CatalogError::Corrupt)?;
        if Hash256::from(wire.event_hash) != e.hash
            || Hash256::from(wire.event.prev_event_hash) != e.previous_hash
            || wire.event.seq.get() != e.seq
            || EventId::from(wire.event.event_id) != e.event_id
            || OperationId::from(wire.event.operation_id) != id
            || VaultId::from(wire.event.vault_id) != vault
        {
            return Err(CatalogError::Corrupt);
        }
    }
    let retry_valid = if state == OperationState::RetryWait {
        matches!(
            resume_state,
            Some(
                OperationState::Preparing
                    | OperationState::DataSending
                    | OperationState::ReadyToCommit
                    | OperationState::EventSending
            )
        ) && retry_due_ms.is_some_and(|ms| ms >= 0)
    } else {
        resume_state.is_none() && retry_due_ms.is_none()
    };
    if !retry_valid
        || (matches!(
            state,
            OperationState::EventSending | OperationState::EventUnknown | OperationState::Complete
        ) && event.is_none())
    {
        return Err(CatalogError::Corrupt);
    }
    let blocked:i64=conn.query_row("SELECT count(*) FROM operation_dependencies d JOIN operations o ON o.vault_id=d.vault_id AND o.operation_id=d.depends_on WHERE d.vault_id=?1 AND d.operation_id=?2 AND o.state<>'complete'",params![vault.as_bytes(),id.as_bytes()],|r|r.get(0))?;
    let priority: i64 = conn
        .query_row(
            "SELECT priority FROM transfers WHERE operation_id=?1 AND direction='upload'",
            [id.as_bytes()],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(1);
    Ok(OperationSnapshot {
        intention,
        created_at,
        priority: u8::try_from(priority)
            .ok()
            .filter(|p| (1..=32).contains(p))
            .ok_or(CatalogError::Corrupt)?,
        state,
        revision: number(row.get(2)?)?,
        attempts: number(row.get(3)?)?,
        resume_state,
        retry_due_ms,
        failure,
        cancel_requested: row.get(7)?,
        transfer,
        parts,
        event,
        dependencies_complete: blocked == 0,
    })
}

/// An event's `stored` as the upload records it (#90).
fn sealed(stored: Option<gramvault_protocol::wire::Stored>) -> Option<(u64, Hash256)> {
    stored.map(|stored| (stored.size.get(), stored.sha256.into()))
}

pub(super) fn check_event_data(
    op: &OperationSnapshot,
    event: &ValidatedEvent,
    chat: i64,
) -> Result<(), CatalogError> {
    let blob = match &event.event.mutation {
        Mutation::FileCreate(v) => Some(&v.blob),
        Mutation::FileVersionAdd(v) => Some(&v.blob),
        _ => None,
    };
    match (blob, op.intention.data.requires_upload()) {
        (Some(BlobRef::New(b)), true) => {
            let transfer = op
                .transfer
                .as_ref()
                .ok_or(CatalogError::InvalidTransition)?;
            if transfer.phase != TransferState::Complete
                || transfer.final_message_id != Some(b.remote.message_id.get())
                || b.remote.chat_id.get() != chat
                || transfer.size != Some(b.size.get())
                || transfer.sha256 != Some(b.sha256.into())
                || transfer.stored != sealed(b.stored)
            {
                return Err(CatalogError::InvalidIntention);
            }
        }
        // A file in parts (#87): every part confirmed, in order, as listed.
        (Some(BlobRef::NewParts(b)), true) => {
            let transfer = op
                .transfer
                .as_ref()
                .ok_or(CatalogError::InvalidTransition)?;
            if transfer.phase != TransferState::Complete
                || transfer.final_message_id.is_some()
                || transfer.reused_blob_id.is_some()
                || transfer.size != Some(b.size.get())
                || transfer.sha256 != Some(b.sha256.into())
                || op.parts.len() != b.parts.len()
                || op.parts.iter().zip(&b.parts).any(|(local, wire)| {
                    local.phase != PartState::Complete
                        || local.size != wire.size.get()
                        || local.sha256 != Hash256::from(wire.sha256)
                        || local.stored != sealed(wire.stored)
                        || local.final_message_id != Some(wire.remote.message_id.get())
                        || wire.remote.chat_id.get() != chat
                })
            {
                return Err(CatalogError::InvalidIntention);
            }
        }
        (Some(BlobRef::Existing { .. }), false) | (None, false) => {}
        (Some(BlobRef::Existing { blob_id }), true)
            if op.transfer.as_ref().is_some_and(|transfer| {
                transfer.phase == TransferState::Complete
                    && transfer.reused_blob_id == Some((*blob_id).into())
                    && transfer.final_message_id.is_none()
            }) => {}
        _ => return Err(CatalogError::InvalidIntention),
    }
    Ok(())
}
