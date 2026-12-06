use super::*;
use crate::seal::Codec;
use gramvault_protocol::{
    reducer,
    scalars::{ChatId, MessageId, RemoteLocator, WireInt},
    wire::{BlobPart, BlobRef, Event, NewBlob, NewPartsBlob, Stored},
};

/// Load the outstanding event or reserve the oldest eligible operation in
/// one writer transaction. No network is involved in this decision.
pub(crate) fn reserve(
    conn: &mut Connection,
    keys: &Keys,
    vault: VaultId,
    now: Timestamp,
) -> Result<Option<OperationSnapshot>, CatalogError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<Vec<u8>> = tx
        .query_row(
            "SELECT operation_id FROM outbox WHERE vault_id=?1 AND state<>'applied'",
            [vault.as_bytes()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        let op = codec::load(&tx, vault, OperationId::from_bytes(queries::bytes16(id)?)?)?;
        tx.commit()?;
        return Ok(Some(op));
    }
    let record = queries::vault(&tx, vault)?;
    if let Some(reason) = record.read_only {
        return Err(DomainError::ReadOnly { reason }.into());
    }
    let ready:Option<Vec<u8>>=tx.query_row("SELECT o.operation_id FROM operations o WHERE o.vault_id=?1 AND o.state='ready_to_commit' AND o.cancel_requested=0 AND NOT EXISTS(SELECT 1 FROM operation_dependencies d JOIN operations p ON p.operation_id=d.depends_on AND p.vault_id=d.vault_id WHERE d.operation_id=o.operation_id AND d.vault_id=o.vault_id AND p.state<>'complete') ORDER BY o.created_at,o.operation_id LIMIT 1",[vault.as_bytes()],|r|r.get(0)).optional()?;
    let Some(id) = ready else {
        return Ok(None);
    };
    let id = OperationId::from_bytes(queries::bytes16(id)?)?;
    let op = codec::load(&tx, vault, id)?;
    let update = |change| OperationUpdate {
        vault_id: vault,
        operation_id: id,
        expected_revision: op.revision,
        change,
    };
    // An encrypted archive without its key freezes nothing (#90).
    let codec = keys.codec(&record)?;
    let frozen = build_event(&record, &op, now, codec).and_then(|event| {
        change_in(
            &tx,
            keys,
            update(OperationChange::FreezeEvent { bytes: event.bytes }),
        )
    });
    let next = match frozen {
        Err(CatalogError::Domain(DomainError::CatalogUnavailable)) => {
            return Err(DomainError::CatalogUnavailable.into());
        }
        Err(CatalogError::Domain(_) | CatalogError::InvalidIntention) => change_in(
            &tx,
            keys,
            update(OperationChange::FailKnown {
                code: FailureCode::Precondition,
            }),
        )?,
        result => result?,
    };
    tx.commit()?;
    Ok(Some(next))
}

fn build_event(
    record: &queries::VaultRecord,
    op: &OperationSnapshot,
    now: Timestamp,
    codec: Codec<'_>,
) -> Result<ValidatedEvent, CatalogError> {
    let encrypted = record.is_encrypted();
    let command = &op.intention.command;
    let action = codec::effective_action(op);
    let blob = codec::blob_id(&action)
        .map(|id| -> Result<BlobRef, CatalogError> {
            if !op.intention.data.requires_upload()
                || op
                    .transfer
                    .as_ref()
                    .is_some_and(|t| t.reused_blob_id.is_some())
            {
                return Ok(BlobRef::Existing { blob_id: id.into() });
            }
            let transfer = op
                .transfer
                .as_ref()
                .filter(|t| t.phase == TransferState::Complete)
                .ok_or(CatalogError::Corrupt)?;
            let chat_id = ChatId::new(record.chat_id).ok_or(CatalogError::Corrupt)?;
            if !op.parts.is_empty() {
                return parts_blob(id, transfer, &op.parts, chat_id, encrypted);
            }
            let message_id = transfer
                .final_message_id
                .and_then(MessageId::new)
                .ok_or(CatalogError::Corrupt)?;
            let size = transfer
                .size
                .and_then(WireInt::new)
                .ok_or(CatalogError::Corrupt)?;
            let sha256 = transfer.sha256.ok_or(CatalogError::Corrupt)?.into();
            Ok(BlobRef::New(NewBlob {
                blob_id: id.into(),
                size,
                sha256,
                stored: stored(transfer.stored, encrypted)?,
                remote: RemoteLocator {
                    chat_id,
                    message_id,
                },
            }))
        })
        .transpose()?;
    let mutation = reducer::mutation_from_action(&action, blob, &now)
        .map_err(|_| CatalogError::InvalidIntention)?;
    let event = Event {
        vault_id: record.vault_id.into(),
        writer_id: record.writer_id.into(),
        seq: WireInt::new(record.head_seq + 1).ok_or(CatalogError::InvalidTransition)?,
        event_id: EventId::new_random().into(),
        operation_id: command.operation_id.into(),
        prev_event_hash: record.head_hash.into(),
        created_at: now,
        mutation,
    };
    codec
        .encode(&event)
        .map_err(|_| CatalogError::InvalidIntention)
}

/// `stored`, the sealed file recorded before its upload, in an encrypted
/// archive only (#90).
fn stored(sealed: Option<(u64, Hash256)>, encrypted: bool) -> Result<Option<Stored>, CatalogError> {
    match (sealed, encrypted) {
        (None, false) => Ok(None),
        (Some((size, sha256)), true) => Ok(Some(Stored {
            size: WireInt::new(size).ok_or(CatalogError::Corrupt)?,
            sha256: sha256.into(),
        })),
        _ => Err(CatalogError::Corrupt),
    }
}

/// The blob of a file in parts (#87), from its confirmed parts in order.
fn parts_blob(
    blob_id: BlobId,
    transfer: &TransferSnapshot,
    parts: &[PartSnapshot],
    chat_id: ChatId,
    encrypted: bool,
) -> Result<BlobRef, CatalogError> {
    let parts = parts
        .iter()
        .map(|part| {
            if part.phase != PartState::Complete {
                return Err(CatalogError::Corrupt);
            }
            Ok(BlobPart {
                size: WireInt::new(part.size).ok_or(CatalogError::Corrupt)?,
                sha256: part.sha256.into(),
                stored: stored(part.stored, encrypted)?,
                remote: RemoteLocator {
                    chat_id,
                    message_id: part
                        .final_message_id
                        .and_then(MessageId::new)
                        .ok_or(CatalogError::Corrupt)?,
                },
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(BlobRef::NewParts(NewPartsBlob {
        blob_id: blob_id.into(),
        size: transfer
            .size
            .and_then(WireInt::new)
            .ok_or(CatalogError::Corrupt)?,
        sha256: transfer.sha256.ok_or(CatalogError::Corrupt)?.into(),
        parts,
    }))
}
