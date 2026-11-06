use super::{MAX_PROBE_BYTES, ProbeCapabilities, ProbeError};
use gramvault_platform::lock::WriterLock;
use gramvault_telegram::requests::Error;
use gramvault_telegram::updates::{Observation, ObservationKind, ObservationSink};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbePhase {
    Prepared,
    AwaitingConfirmation,
    Confirmed,
    Failed,
    Unknown,
    Downloaded,
    CacheCleared,
    Deleted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeReceipt {
    pub format_version: u8,
    pub operation_id: Uuid,
    pub chat_id: i64,
    pub account_id: i64,
    pub bytes: u64,
    pub sha256: String,
    pub phase: ProbePhase,
    pub temporary_message_id: Option<i64>,
    pub final_message_id: Option<i64>,
    pub confirmation_sequence: Option<u64>,
    pub confirmation_run_id: Option<Uuid>,
    pub failure_code: Option<i32>,
    pub server_reconciled: bool,
    pub download_verified: bool,
    pub upload_file_complete_observed: bool,
    pub connection_loss_observed: bool,
    pub disconnect_attempted_while_pending: bool,
    pub delete_confirmed: bool,
}

impl ProbeReceipt {
    pub(crate) fn marker(&self) -> String {
        format!("GVPROBE op={} sha256={}", self.operation_id, self.sha256)
    }
    fn validate(&self) -> Result<(), ProbeError> {
        if self.format_version != 1
            || self.operation_id.is_nil()
            || self.chat_id >= 0
            || self.account_id <= 0
            || self.bytes == 0
            || self.bytes > MAX_PROBE_BYTES
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.final_message_id.is_some_and(|id| id <= 0)
            || self.temporary_message_id == Some(0)
        {
            return Err(ProbeError::Invalid);
        }
        Ok(())
    }
    pub(crate) fn unresolved(&self) -> bool {
        matches!(
            self.phase,
            ProbePhase::Prepared | ProbePhase::AwaitingConfirmation | ProbePhase::Unknown
        )
    }
}

struct Inner {
    root: PathBuf,
    _writer: WriterLock,
    trace: File,
    trace_bytes: u64,
    run_id: Uuid,
    sequence: u64,
    active: Option<ProbeReceipt>,
    current_file_id: Option<i32>,
}

#[derive(Clone)]
pub struct ProbeStore(Arc<Mutex<Inner>>);

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, ProbeError> {
    let file = File::open(path).map_err(|_| ProbeError::Storage)?;
    let mut bytes = Vec::new();
    file.take(65_537)
        .read_to_end(&mut bytes)
        .map_err(|_| ProbeError::Storage)?;
    if bytes.len() > 65_536 {
        return Err(ProbeError::Limit);
    }
    serde_json::from_slice(&bytes).map_err(|_| ProbeError::Invalid)
}

fn atomic_json<T: Serialize>(root: &Path, path: &Path, value: &T) -> Result<(), ProbeError> {
    let mut file = tempfile::NamedTempFile::new_in(root).map_err(|_| ProbeError::Storage)?;
    serde_json::to_writer(&mut file, value).map_err(|_| ProbeError::Storage)?;
    file.as_file().sync_all().map_err(|_| ProbeError::Storage)?;
    let committed = file.persist(path).map_err(|_| ProbeError::Storage)?;
    committed.sync_all().map_err(|_| ProbeError::Storage)?;
    Ok(())
}

impl Inner {
    fn receipt_path(&self, id: Uuid) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }
}

impl ProbeStore {
    pub fn open(root: &Path) -> Result<Self, ProbeError> {
        if !root.is_absolute() {
            return Err(ProbeError::Invalid);
        }
        let writer = WriterLock::acquire(root).map_err(|_| ProbeError::Storage)?;
        let active_path = root.join("active.json");
        let active = if active_path.exists() {
            let id: Uuid = read_json(&active_path)?;
            let receipt: ProbeReceipt = read_json(&root.join(format!("{id}.json")))?;
            receipt.validate()?;
            if receipt.operation_id != id {
                return Err(ProbeError::Invalid);
            }
            Some(receipt)
        } else {
            None
        };
        let run_id = Uuid::new_v4();
        let trace = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(format!("trace-{run_id}.jsonl")))
            .map_err(|_| ProbeError::Storage)?;
        Ok(Self(Arc::new(Mutex::new(Inner {
            root: root.into(),
            _writer: writer,
            trace,
            trace_bytes: 0,
            run_id,
            sequence: 0,
            active,
            current_file_id: None,
        }))))
    }

    pub(crate) fn root(&self) -> Result<PathBuf, ProbeError> {
        Ok(self.0.lock().map_err(|_| ProbeError::Storage)?.root.clone())
    }
    pub fn capabilities(&self) -> Result<ProbeCapabilities, ProbeError> {
        let path = self.root()?.join("capabilities.json");
        let value: ProbeCapabilities = if path.exists() {
            read_json(&path)?
        } else {
            ProbeCapabilities::default()
        };
        value.check(1)?;
        Ok(value)
    }
    pub(crate) fn track_file(&self, id: i32) -> Result<(), ProbeError> {
        if id <= 0 {
            return Err(ProbeError::Invalid);
        }
        self.0
            .lock()
            .map_err(|_| ProbeError::Storage)?
            .current_file_id = Some(id);
        Ok(())
    }
    pub(crate) fn ensure_new(&self, id: Uuid) -> Result<(), ProbeError> {
        let inner = self.0.lock().map_err(|_| ProbeError::Storage)?;
        if inner.active.as_ref().is_some_and(ProbeReceipt::unresolved) {
            return Err(ProbeError::Unresolved);
        }
        if id.is_nil() || inner.receipt_path(id).exists() {
            return Err(ProbeError::Invalid);
        }
        Ok(())
    }
    pub(crate) fn prepare(&self, receipt: ProbeReceipt) -> Result<(), ProbeError> {
        receipt.validate()?;
        self.ensure_new(receipt.operation_id)?;
        let mut inner = self.0.lock().map_err(|_| ProbeError::Storage)?;
        let id = receipt.operation_id;
        atomic_json(&inner.root, &inner.receipt_path(id), &receipt)?;
        atomic_json(&inner.root, &inner.root.join("active.json"), &id)?;
        inner.active = Some(receipt);
        inner.current_file_id = None;
        Ok(())
    }
    pub fn receipt(&self, id: Uuid) -> Result<ProbeReceipt, ProbeError> {
        let inner = self.0.lock().map_err(|_| ProbeError::Storage)?;
        if let Some(receipt) = &inner.active
            && receipt.operation_id == id
        {
            return Ok(receipt.clone());
        }
        let receipt: ProbeReceipt = read_json(&inner.receipt_path(id))?;
        receipt.validate()?;
        if receipt.operation_id != id {
            return Err(ProbeError::Invalid);
        }
        Ok(receipt)
    }
    pub(crate) fn activate(&self, id: Uuid) -> Result<ProbeReceipt, ProbeError> {
        let receipt = self.receipt(id)?;
        let mut inner = self.0.lock().map_err(|_| ProbeError::Storage)?;
        if inner
            .active
            .as_ref()
            .is_some_and(|old| old.operation_id != id && old.unresolved())
        {
            return Err(ProbeError::Unresolved);
        }
        atomic_json(&inner.root, &inner.root.join("active.json"), &id)?;
        inner.active = Some(receipt.clone());
        inner.current_file_id = None;
        Ok(receipt)
    }
    pub(crate) fn change(
        &self,
        id: Uuid,
        apply: impl FnOnce(&mut ProbeReceipt),
    ) -> Result<(), ProbeError> {
        let mut inner = self.0.lock().map_err(|_| ProbeError::Storage)?;
        let mut receipt = inner
            .active
            .as_ref()
            .filter(|r| r.operation_id == id)
            .ok_or(ProbeError::Invalid)?
            .clone();
        apply(&mut receipt);
        receipt.validate()?;
        atomic_json(&inner.root, &inner.receipt_path(id), &receipt)?;
        inner.active = Some(receipt);
        Ok(())
    }
    pub(crate) fn response(&self, id: Uuid, message: &Value) -> Result<(), ProbeError> {
        let mut inner = self.0.lock().map_err(|_| ProbeError::Storage)?;
        let receipt = inner
            .active
            .as_ref()
            .filter(|r| r.operation_id == id)
            .ok_or(ProbeError::Invalid)?;
        let parsed = document(message, receipt, false)?;
        let mut receipt = inner.active.as_ref().ok_or(ProbeError::Invalid)?.clone();
        if parsed.pending {
            if receipt
                .temporary_message_id
                .is_some_and(|old| old != parsed.message_id)
            {
                return Err(ProbeError::Conflict);
            }
            receipt.temporary_message_id = Some(parsed.message_id);
        } else if receipt
            .final_message_id
            .is_some_and(|old| old != parsed.message_id)
        {
            return Err(ProbeError::Conflict);
        }
        if receipt.phase == ProbePhase::Prepared {
            receipt.phase = ProbePhase::AwaitingConfirmation;
        }
        atomic_json(&inner.root, &inner.receipt_path(id), &receipt)?;
        inner.active = Some(receipt);
        inner.current_file_id = Some(parsed.file_id);
        Ok(())
    }

    fn observe(&self, sequence: u64, kind: &str, payload: &Value) -> Result<(), ProbeError> {
        let mut inner = self.0.lock().map_err(|_| ProbeError::Storage)?;
        if sequence <= inner.sequence {
            return Err(ProbeError::Invalid);
        }
        let mut event = json!({"run_id":inner.run_id,"sequence":sequence,"type":kind});
        let run_id = inner.run_id;
        let mut critical = false;
        let mut file_id = inner.current_file_id;
        let mut working = inner.active.clone();
        if let Some(receipt) = working.as_mut() {
            match kind {
                "updateMessageSendSucceeded" | "updateMessageSendFailed" | "updateNewMessage"
                    if payload["message"]["chat_id"].as_i64() == Some(receipt.chat_id)
                        && payload["message"]["content"]["caption"]["text"].as_str()
                            == Some(receipt.marker().as_str()) =>
                {
                    let success = kind == "updateMessageSendSucceeded";
                    let parsed = document(&payload["message"], receipt, success)?;
                    event["message_id"] = json!(parsed.message_id);
                    file_id = Some(parsed.file_id);
                    critical = true;
                    if kind == "updateNewMessage" && parsed.pending {
                        if receipt
                            .temporary_message_id
                            .is_some_and(|old| old != parsed.message_id)
                        {
                            return Err(ProbeError::Conflict);
                        }
                        receipt.temporary_message_id = Some(parsed.message_id);
                        if receipt.phase == ProbePhase::Prepared {
                            receipt.phase = ProbePhase::AwaitingConfirmation;
                        }
                    }
                    if kind != "updateNewMessage" {
                        let old_id = payload["old_message_id"]
                            .as_i64()
                            .filter(|v| *v != 0)
                            .ok_or(ProbeError::Invalid)?;
                        event["old_message_id"] = json!(old_id);
                        if receipt
                            .temporary_message_id
                            .is_some_and(|old| old != old_id)
                        {
                            return Err(ProbeError::Conflict);
                        }
                        receipt.temporary_message_id = Some(old_id);
                    }
                    if success {
                        if receipt
                            .final_message_id
                            .is_some_and(|old| old != parsed.message_id)
                            || receipt.phase == ProbePhase::Failed
                        {
                            return Err(ProbeError::Conflict);
                        }
                        receipt.final_message_id = Some(parsed.message_id);
                        receipt.confirmation_sequence = Some(sequence);
                        receipt.confirmation_run_id = Some(run_id);
                        if matches!(
                            receipt.phase,
                            ProbePhase::Prepared
                                | ProbePhase::AwaitingConfirmation
                                | ProbePhase::Unknown
                                | ProbePhase::Confirmed
                        ) {
                            receipt.phase = ProbePhase::Confirmed;
                        }
                    } else if kind == "updateMessageSendFailed" {
                        if receipt.final_message_id.is_some() {
                            return Err(ProbeError::Conflict);
                        }
                        receipt.failure_code = payload["error"]["code"]
                            .as_i64()
                            .and_then(|v| i32::try_from(v).ok());
                        if receipt.failure_code.is_none() {
                            return Err(ProbeError::Invalid);
                        }
                        receipt.phase = ProbePhase::Failed;
                        event["error_code"] = json!(receipt.failure_code);
                    }
                }
                "updateFile"
                    if payload["file"]["id"].as_i64() == file_id.map(i64::from)
                        && file_id.is_some() =>
                {
                    let complete = payload["file"]["remote"]["is_uploading_completed"]
                        .as_bool()
                        .ok_or(ProbeError::Invalid)?;
                    receipt.upload_file_complete_observed |= complete;
                    event["upload_file_complete"] = json!(complete);
                    event["file_id"] = json!(file_id);
                    critical = true;
                }
                "updateConnectionState" => {
                    let state = match payload["state"]["@type"].as_str() {
                        Some("connectionStateReady") => "ready",
                        Some("connectionStateWaitingForNetwork") => {
                            receipt.connection_loss_observed = true;
                            "offline"
                        }
                        Some("connectionStateConnecting") => "connecting",
                        Some("connectionStateUpdating") => "updating",
                        _ => "unknown",
                    };
                    event["connection"] = json!(state);
                    critical = true;
                }
                "updateDeleteMessages" if payload["chat_id"].as_i64() == Some(receipt.chat_id) => {
                    if let Some(id) = receipt.final_message_id
                        && payload["message_ids"]
                            .as_array()
                            .is_some_and(|ids| ids.iter().any(|v| v.as_i64() == Some(id)))
                    {
                        let permanent = payload["is_permanent"]
                            .as_bool()
                            .ok_or(ProbeError::Invalid)?;
                        receipt.delete_confirmed |= permanent;
                        event["probe_deleted_permanently"] = json!(permanent);
                        critical = true;
                    }
                }
                _ => {}
            }
        }
        let mut row = serde_json::to_vec(&event).map_err(|_| ProbeError::Storage)?;
        row.push(b'\n');
        if inner.trace_bytes + row.len() as u64 > 16 * 1024 * 1024 {
            return Err(ProbeError::Limit);
        }
        inner
            .trace
            .write_all(&row)
            .map_err(|_| ProbeError::Storage)?;
        inner.trace_bytes += row.len() as u64;
        if critical {
            inner.trace.sync_all().map_err(|_| ProbeError::Storage)?;
            if let Some(receipt) = &working {
                receipt.validate()?;
                atomic_json(
                    &inner.root,
                    &inner.receipt_path(receipt.operation_id),
                    receipt,
                )?;
            }
        }
        inner.active = working;
        inner.current_file_id = file_id;
        inner.sequence = sequence;
        Ok(())
    }
}

impl ObservationSink for ProbeStore {
    fn commit(&mut self, observation: &Observation) -> Result<(), Error> {
        let kind = match &observation.kind {
            ObservationKind::Update(name) => name.as_str(),
            ObservationKind::LateResponse(_) => "late_response",
            ObservationKind::MalformedEnvelope => "malformed",
            ObservationKind::ForeignClient(_) => "foreign_client",
        };
        self.observe(observation.sequence, kind, observation.payload())
            .map_err(|_| Error::ObservationNotCommitted)
    }
}

pub(crate) struct Document {
    pub message_id: i64,
    pub file_id: i32,
    pub pending: bool,
}

pub(crate) fn document(
    message: &Value,
    receipt: &ProbeReceipt,
    final_only: bool,
) -> Result<Document, ProbeError> {
    if message["@type"] != "message"
        || message["chat_id"].as_i64() != Some(receipt.chat_id)
        || message["is_outgoing"] != true
        || message["content"]["@type"] != "messageDocument"
        || message["content"]["caption"]["text"].as_str() != Some(receipt.marker().as_str())
    {
        return Err(ProbeError::IdentityMismatch);
    }
    let id = message["id"]
        .as_i64()
        .filter(|v| *v != 0)
        .ok_or(ProbeError::Invalid)?;
    let state = &message["sending_state"];
    let pending = state["@type"] == "messageSendingStatePending";
    if final_only && (!state.is_null() || id <= 0) {
        return Err(ProbeError::Invalid);
    }
    let file = &message["content"]["document"]["document"];
    let file_id = file["id"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(ProbeError::Invalid)?;
    if file["@type"] != "file" || (final_only && file["size"].as_u64() != Some(receipt.bytes)) {
        return Err(ProbeError::Integrity);
    }
    Ok(Document {
        message_id: id,
        file_id,
        pending,
    })
}

#[cfg(test)]
mod tests;
