use super::*;

pub(super) enum Claim {
    Upload,
    Reuse(BlobId),
    Unavailable,
}

pub(super) fn available(
    conn: &Connection,
    vault: VaultId,
    blob: BlobId,
) -> Result<bool, CatalogError> {
    // A whole copy that is available, or (#87) parts that all are.
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM remote_objects r JOIN vaults v ON v.vault_id=r.vault_id AND v.chat_id=r.chat_id WHERE r.vault_id=?1 AND r.blob_id=?2 AND r.availability='available')
         OR (EXISTS(SELECT 1 FROM blob_parts q WHERE q.vault_id=?1 AND q.blob_id=?2)
             AND NOT EXISTS(SELECT 1 FROM blob_parts q LEFT JOIN vaults v ON v.vault_id=q.vault_id AND v.chat_id=q.chat_id
                            WHERE q.vault_id=?1 AND q.blob_id=?2 AND (q.availability<>'available' OR v.vault_id IS NULL)))",
        params![vault.as_bytes(), blob.as_bytes()],
        |row| row.get(0),
    )?)
}

/// Runs inside the writer transaction before the phase changes to sending.
/// Prepared followers remain eligible after the leader commits or fails.
pub(super) fn claim(conn: &Connection, op: &OperationSnapshot) -> Result<Claim, CatalogError> {
    let command = &op.intention.command;
    let transfer = op
        .transfer
        .as_ref()
        .ok_or(CatalogError::InvalidTransition)?;
    let sha256 = transfer.sha256.ok_or(CatalogError::InvalidTransition)?;
    let size = transfer
        .size
        .and_then(|size| i64::try_from(size).ok())
        .ok_or(CatalogError::InvalidTransition)?;
    require(transfer.staging_path.is_some() && !op.cancel_requested)?;
    let existing: Option<Vec<u8>> = conn
        .query_row(
            "SELECT blob_id FROM blobs WHERE vault_id=?1 AND sha256=?2 AND size=?3",
            params![command.vault_id.as_bytes(), sha256.as_bytes(), size],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing) = existing {
        let blob = BlobId::from_bytes(queries::bytes16(existing)?)?;
        return if available(conn, command.vault_id, blob)? {
            Ok(Claim::Reuse(blob))
        } else {
            Ok(Claim::Unavailable)
        };
    }
    let busy: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM transfers t JOIN operations o USING(operation_id) WHERE o.vault_id=?1 AND t.sha256=?2 AND t.bytes_total=?3 AND t.direction='upload' AND o.operation_id<>?4 AND t.phase IN ('sending','unknown','complete') AND (o.state NOT IN ('complete','failed','cancelled') OR (o.state='cancelled' AND t.phase='unknown')))",
        params![command.vault_id.as_bytes(), sha256.as_bytes(), size, command.operation_id.as_bytes()], |row| row.get(0),
    )?;
    if busy {
        return Err(CatalogError::TransferOccupied);
    }
    Ok(Claim::Upload)
}
