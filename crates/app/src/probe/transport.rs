use super::store::{ProbePhase, ProbeReceipt, ProbeStore, document};
use super::{MAX_PROBE_BYTES, ProbeAction, ProbeError};
use crate::live_session::{LiveError, LiveSession};
use crate::session::Connection;
use gramvault_telegram::auth::AuthKind;
use gramvault_telegram::requests::Request;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

async fn query(live: &mut LiveSession, value: Value) -> Result<Value, ProbeError> {
    Ok(live.perform(Request::new(value)?).await?.payload().clone())
}
async fn ok(live: &mut LiveSession, value: Value) -> Result<(), ProbeError> {
    if query(live, value).await?["@type"] != "ok" {
        return Err(ProbeError::Invalid);
    }
    Ok(())
}
async fn ready(live: &mut LiveSession) -> Result<(), ProbeError> {
    if live.advance().await?.kind != AuthKind::Ready {
        return Err(ProbeError::AuthenticationRequired);
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while live.session().connection() != Connection::Ready {
        if !live.session().auth().is_ready() {
            return Err(ProbeError::AuthenticationRequired);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ProbeError::Limit);
        }
        live.poll_update(remaining).await?;
    }
    Ok(())
}
async fn tick(live: &mut LiveSession, deadline: Instant) -> Result<(), ProbeError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(ProbeError::Limit);
    }
    match live
        .poll_update(remaining.min(Duration::from_secs(1)))
        .await
    {
        Ok(()) | Err(LiveError::AuthTimeout) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn hash_file(path: &Path, expected: u64) -> Result<String, ProbeError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| ProbeError::Storage)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() != expected {
        return Err(ProbeError::Integrity);
    }
    let mut file = File::open(path).map_err(|_| ProbeError::Storage)?;
    let mut sha = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|_| ProbeError::Storage)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > expected {
            return Err(ProbeError::Integrity);
        }
        sha.update(&buffer[..count]);
    }
    if total != expected {
        return Err(ProbeError::Integrity);
    }
    Ok(format!("{:x}", sha.finalize()))
}

impl ProbeStore {
    fn operation_directory(&self, id: Uuid) -> Result<PathBuf, ProbeError> {
        let root = self
            .root()?
            .canonicalize()
            .map_err(|_| ProbeError::Storage)?;
        let path = root.join(id.to_string());
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| ProbeError::Storage)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(ProbeError::Invalid);
        }
        let canonical = path.canonicalize().map_err(|_| ProbeError::Storage)?;
        if canonical.parent() != Some(root.as_path()) {
            return Err(ProbeError::Invalid);
        }
        Ok(canonical)
    }

    fn generate(
        &self,
        id: Uuid,
        chat_id: i64,
        account_id: i64,
        bytes: u64,
    ) -> Result<(ProbeReceipt, PathBuf), ProbeError> {
        self.ensure_new(id)?;
        if bytes == 0 || bytes > MAX_PROBE_BYTES {
            return Err(ProbeError::Limit);
        }
        let directory = self.root()?.join(id.to_string());
        std::fs::create_dir(&directory).map_err(|_| ProbeError::Storage)?;
        let directory = self.operation_directory(id)?;
        let reference = directory.join("reference.bin");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&reference)
            .map_err(|_| ProbeError::Storage)?;
        let mut buffer = [0_u8; 16 * 1024];
        let mut remaining = bytes;
        while remaining > 0 {
            let count = remaining.min(buffer.len() as u64) as usize;
            getrandom::fill(&mut buffer[..count]).map_err(|_| ProbeError::Storage)?;
            file.write_all(&buffer[..count])
                .map_err(|_| ProbeError::Storage)?;
            remaining -= count as u64;
        }
        file.sync_all().map_err(|_| ProbeError::Storage)?;
        drop(file);
        let sha256 = hash_file(&reference, bytes)?;
        let upload = directory.join("upload.bin");
        if std::fs::copy(&reference, &upload).map_err(|_| ProbeError::Storage)? != bytes {
            return Err(ProbeError::Integrity);
        }
        OpenOptions::new()
            .write(true)
            .open(&upload)
            .and_then(|f| f.sync_all())
            .map_err(|_| ProbeError::Storage)?;
        let receipt = ProbeReceipt {
            format_version: 1,
            operation_id: id,
            chat_id,
            account_id,
            bytes,
            sha256,
            phase: ProbePhase::Prepared,
            temporary_message_id: None,
            final_message_id: None,
            confirmation_sequence: None,
            confirmation_run_id: None,
            failure_code: None,
            server_reconciled: false,
            download_verified: false,
            upload_file_complete_observed: false,
            connection_loss_observed: false,
            disconnect_attempted_while_pending: false,
            delete_confirmed: false,
        };
        self.prepare(receipt.clone())?;
        Ok((receipt, upload))
    }

    /// All actions are bounded diagnostic operations, never generic TDLib JSON.
    pub async fn execute(
        &self,
        live: &mut LiveSession,
        action: ProbeAction,
    ) -> Result<Value, ProbeError> {
        action.validate()?;
        if let ProbeAction::Upload { bytes, .. } = &action {
            self.capabilities()?.check(*bytes)?;
        }
        ready(live).await?;
        match action {
            ProbeAction::InspectChannel { chat_id } => {
                live.select_probe_channel(chat_id, Uuid::new_v4()).await?;
                Ok(
                    json!({"private_channel_validated":true,"posting_rights_validated":true,"vault_initialized":false}),
                )
            }
            ProbeAction::History {
                chat_id,
                before_message_id,
            } => {
                live.select_probe_channel(chat_id, Uuid::new_v4()).await?;
                let page = live.inspect_bootstrap(before_message_id).await?;
                Ok(json!({"history":page,"vault_initialized":false}))
            }
            ProbeAction::Upload {
                chat_id,
                operation_id,
                bytes,
                disconnect_ms,
                ..
            } => {
                self.upload(live, chat_id, operation_id, bytes, disconnect_ms)
                    .await
            }
            ProbeAction::Download { operation_id } => self.download(live, operation_id).await,
            ProbeAction::ClearCache { operation_id } => self.clear_cache(live, operation_id).await,
            ProbeAction::Delete {
                operation_id,
                confirm_chat_id,
            } => self.delete(live, operation_id, confirm_chat_id).await,
        }
    }

    async fn upload(
        &self,
        live: &mut LiveSession,
        chat_id: i64,
        id: Uuid,
        bytes: u64,
        disconnect_ms: u64,
    ) -> Result<Value, ProbeError> {
        self.ensure_new(id)?;
        let capabilities = self.capabilities()?;
        capabilities.check(bytes)?;
        live.select_probe_channel(chat_id, id).await?;
        let permit = live.session().probe_destination()?;
        let version = query(live, json!({"@type":"getOption","name":"version"})).await?;
        let revision = query(live, json!({"@type":"getOption","name":"commit_hash"})).await?;
        let account_id = live
            .session()
            .account_id()
            .ok_or(ProbeError::AuthenticationRequired)?;
        let (receipt, upload) = self.generate(id, chat_id, account_id, bytes)?;
        let path = upload.to_str().ok_or(ProbeError::Invalid)?;
        let request = super::wire::upload(&receipt, path);
        live.drain_updates()?;
        if let Err(error) = live.session().validate_probe_destination(permit) {
            self.change(id, |r| r.phase = ProbePhase::Failed)?;
            return Err(error.into());
        }
        self.change(id, |r| r.phase = ProbePhase::AwaitingConfirmation)?;
        match query(live, request).await {
            Ok(message) => self.response(id, &message)?,
            Err(_) if self.receipt(id)?.final_message_id.is_some() => {}
            Err(_) => {
                self.change(id, |r| {
                    if r.unresolved() {
                        r.phase = ProbePhase::Unknown;
                    }
                })?;
                return Err(ProbeError::Unknown(id));
            }
        }
        if disconnect_ms > 0 && self.receipt(id)?.final_message_id.is_none() {
            self.change(id, |r| r.disconnect_attempted_while_pending = true)?;
            let disconnected = ok(
                live,
                json!({"@type":"setNetworkType","type":{"@type":"networkTypeNone"}}),
            )
            .await;
            if disconnected.is_ok() {
                let wait = live
                    .wait_for_input(tokio::time::sleep(Duration::from_millis(disconnect_ms)))
                    .await;
                // Restore the app's network hint even if the observation loop failed.
                let restored = ok(
                    live,
                    json!({"@type":"setNetworkType","type":{"@type":"networkTypeOther"}}),
                )
                .await;
                wait?;
                restored?;
            } else {
                let _ = ok(
                    live,
                    json!({"@type":"setNetworkType","type":{"@type":"networkTypeOther"}}),
                )
                .await;
                disconnected?;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let receipt = self.receipt(id)?;
            if receipt.final_message_id.is_some() && receipt.confirmation_sequence.is_some() {
                break;
            }
            if receipt.phase == ProbePhase::Failed {
                return Err(ProbeError::Unknown(id));
            }
            if tick(live, deadline).await.is_err() {
                self.change(id, |r| {
                    if r.unresolved() {
                        r.phase = ProbePhase::Unknown;
                    }
                })?;
                return Err(ProbeError::Unknown(id));
            }
        }
        let mut result = self.download(live, id).await?;
        result["tdlib_version"] = if version["@type"] == "optionValueString" {
            version["value"].clone()
        } else {
            Value::Null
        };
        result["tdlib_commit_hash"] = if revision["@type"] == "optionValueString" {
            revision["value"].clone()
        } else {
            Value::Null
        };
        result["local_probe_cap_bytes"] = json!(capabilities.local_probe_max_bytes);
        result["remote_upload_limit_bytes"] = json!(capabilities.remote_upload_max_bytes);
        result["remote_upload_limit_measured"] = json!(false);
        Ok(result)
    }

    async fn lookup(
        &self,
        live: &mut LiveSession,
        receipt: &ProbeReceipt,
    ) -> Result<Option<Value>, ProbeError> {
        let mut before = 0_i64;
        let mut found = None;
        // A unique random marker should have one result; bound even malformed search pagination.
        for _ in 0..10 {
            let response = query(live, json!({"@type":"searchChatMessages",
                "chat_id":receipt.chat_id,"topic_id":null,"query":format!("GVPROBE op={}",receipt.operation_id),
                "sender_id":null,"from_message_id":before,"offset":0,"limit":100,
                "filter":{"@type":"searchMessagesFilterDocument"}})).await?;
            if response["@type"] != "foundChatMessages" {
                return Err(ProbeError::Invalid);
            }
            let messages = response["messages"]
                .as_array()
                .filter(|m| m.len() <= 100)
                .ok_or(ProbeError::Invalid)?;
            for message in messages {
                if message["content"]["caption"]["text"].as_str() != Some(receipt.marker().as_str())
                {
                    continue;
                }
                let parsed = document(message, receipt, true)?;
                if found.is_some()
                    || receipt
                        .final_message_id
                        .is_some_and(|id| id != parsed.message_id)
                {
                    return Err(ProbeError::Conflict);
                }
                found = Some(message.clone());
            }
            let next = response["next_from_message_id"]
                .as_i64()
                .filter(|id| *id >= 0)
                .ok_or(ProbeError::Invalid)?;
            if next == 0 {
                return Ok(found);
            }
            if before > 0 && next >= before {
                return Err(ProbeError::Invalid);
            }
            before = next;
        }
        Err(ProbeError::Limit)
    }

    async fn current_message(
        &self,
        live: &mut LiveSession,
        id: Uuid,
    ) -> Result<(ProbeReceipt, Value), ProbeError> {
        let receipt = self.activate(id)?;
        if live.session().account_id() != Some(receipt.account_id) {
            return Err(ProbeError::IdentityMismatch);
        }
        if receipt.phase == ProbePhase::Deleted {
            return Err(ProbeError::IdentityMismatch);
        }
        ready(live).await?;
        live.select_probe_channel(receipt.chat_id, id).await?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let message = loop {
            if let Some(message) = self.lookup(live, &receipt).await? {
                break message;
            }
            // Search indexing may lag. Never turn a miss into permission to resend.
            tick(live, deadline)
                .await
                .map_err(|_| ProbeError::Unknown(id))?;
            live.wait_for_input(tokio::time::sleep(Duration::from_millis(500)))
                .await?;
        };
        let parsed = document(&message, &receipt, true)?;
        if receipt.final_message_id.is_none() {
            self.change(id, |r| {
                r.final_message_id = Some(parsed.message_id);
                r.server_reconciled = true;
                r.phase = ProbePhase::Confirmed;
            })?;
        }
        let current = query(
            live,
            json!({"@type":"getMessage","chat_id":receipt.chat_id,"message_id":parsed.message_id}),
        )
        .await?;
        let current_document = document(&current, &self.receipt(id)?, true)?;
        if current_document.message_id != parsed.message_id {
            return Err(ProbeError::IdentityMismatch);
        }
        self.track_file(current_document.file_id)?;
        Ok((self.receipt(id)?, current))
    }

    async fn download(&self, live: &mut LiveSession, id: Uuid) -> Result<Value, ProbeError> {
        let (receipt, message) = self.current_message(live, id).await?;
        let parsed = document(&message, &receipt, true)?;
        let directory = self.operation_directory(id)?;
        let reference = directory.join("reference.bin");
        if hash_file(&reference, receipt.bytes)? != receipt.sha256 {
            return Err(ProbeError::Integrity);
        }
        let upload = directory.join("upload.bin");
        if upload.exists() {
            if hash_file(&upload, receipt.bytes)? != receipt.sha256 {
                return Err(ProbeError::Integrity);
            }
            // Only remove our generated upload copy, never a path returned by TDLib.
            std::fs::remove_file(&upload).map_err(|_| ProbeError::Storage)?;
        }
        let file = query(live, json!({"@type":"getFile","file_id":parsed.file_id})).await?;
        if file["@type"] != "file" {
            return Err(ProbeError::Invalid);
        }
        if file["local"]["is_downloading_completed"] == true
            && file["local"]["can_be_deleted"] == true
        {
            ok(live, json!({"@type":"deleteFile","file_id":parsed.file_id})).await?;
        }
        query(
            live,
            json!({"@type":"downloadFile","file_id":parsed.file_id,"priority":1,
            "offset":0,"limit":0,"synchronous":false}),
        )
        .await?;
        let deadline = Instant::now() + Duration::from_secs(120);
        let cached = loop {
            let current = query(live, json!({"@type":"getFile","file_id":parsed.file_id})).await?;
            if current["@type"] != "file"
                || current["id"].as_i64() != Some(i64::from(parsed.file_id))
            {
                return Err(ProbeError::Invalid);
            }
            if current["local"]["is_downloading_completed"] == true {
                if current["size"].as_u64() != Some(receipt.bytes) {
                    return Err(ProbeError::Integrity);
                }
                let path = PathBuf::from(
                    current["local"]["path"]
                        .as_str()
                        .ok_or(ProbeError::Invalid)?,
                );
                let path = path.canonicalize().map_err(|_| ProbeError::Storage)?;
                let cache_root = live
                    .files_directory()
                    .canonicalize()
                    .map_err(|_| ProbeError::Storage)?;
                if !path.starts_with(&cache_root) {
                    return Err(ProbeError::NotCache);
                }
                break path;
            }
            tick(live, deadline)
                .await
                .map_err(|_| ProbeError::Unknown(id))?;
            live.wait_for_input(tokio::time::sleep(Duration::from_millis(200)))
                .await?;
        };
        if hash_file(&cached, receipt.bytes)? != receipt.sha256 {
            return Err(ProbeError::Integrity);
        }
        self.change(id, |r| {
            r.download_verified = true;
            r.phase = ProbePhase::Downloaded;
        })?;
        Ok(
            json!({"receipt":self.receipt(id)?,"server_search_verified":true,
            "download_sha256_verified":true,"local_upload_copy_removed":true}),
        )
    }

    async fn clear_cache(&self, live: &mut LiveSession, id: Uuid) -> Result<Value, ProbeError> {
        let (receipt, message) = self.current_message(live, id).await?;
        let parsed = document(&message, &receipt, true)?;
        let file = query(live, json!({"@type":"getFile","file_id":parsed.file_id})).await?;
        if file["local"]["can_be_deleted"] != true
            || file["local"]["is_downloading_completed"] != true
        {
            return Err(ProbeError::NotCache);
        }
        let path = PathBuf::from(file["local"]["path"].as_str().ok_or(ProbeError::Invalid)?)
            .canonicalize()
            .map_err(|_| ProbeError::Storage)?;
        let cache_root = live
            .files_directory()
            .canonicalize()
            .map_err(|_| ProbeError::Storage)?;
        if !path.starts_with(cache_root) || hash_file(&path, receipt.bytes)? != receipt.sha256 {
            return Err(ProbeError::NotCache);
        }
        let permit = live.session().probe_destination()?;
        live.drain_updates()?;
        live.session().validate_probe_destination(permit)?;
        ok(live, json!({"@type":"deleteFile","file_id":parsed.file_id})).await?;
        let after = query(live, json!({"@type":"getFile","file_id":parsed.file_id})).await?;
        if after["local"]["is_downloading_completed"] != false || path.exists() {
            return Err(ProbeError::NotCache);
        }
        if self.lookup(live, &receipt).await?.is_none() {
            return Err(ProbeError::IdentityMismatch);
        }
        self.change(id, |r| r.phase = ProbePhase::CacheCleared)?;
        Ok(json!({"operation_id":id,"cache_deleted":true,"remote_message_preserved":true}))
    }

    async fn delete(
        &self,
        live: &mut LiveSession,
        id: Uuid,
        confirm_chat_id: i64,
    ) -> Result<Value, ProbeError> {
        let receipt = self.activate(id)?;
        if live.session().account_id() != Some(receipt.account_id) {
            return Err(ProbeError::IdentityMismatch);
        }
        if receipt.chat_id != confirm_chat_id {
            return Err(ProbeError::IdentityMismatch);
        }
        if receipt.phase == ProbePhase::Deleted {
            return Ok(json!({"operation_id":id,"already_deleted":true}));
        }
        live.select_probe_channel(receipt.chat_id, id).await?;
        if receipt.delete_confirmed && self.lookup(live, &receipt).await?.is_none() {
            self.change(id, |r| r.phase = ProbePhase::Deleted)?;
            return Ok(
                json!({"operation_id":id,"remote_probe_deleted":true,"permanent_update_observed":true}),
            );
        }
        // Rehash the actual remote document before any permanent deletion.
        self.download(live, id).await?;
        let (receipt, message) = self.current_message(live, id).await?;
        let parsed = document(&message, &receipt, true)?;
        let permit = live.session().probe_destination()?;
        live.drain_updates()?;
        live.session().validate_probe_destination(permit)?;
        ok(
            live,
            json!({"@type":"deleteMessages","chat_id":receipt.chat_id,
            "message_ids":[parsed.message_id],"revoke":true}),
        )
        .await?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.receipt(id)?.delete_confirmed {
            tick(live, deadline)
                .await
                .map_err(|_| ProbeError::Unknown(id))?;
        }
        while self.lookup(live, &receipt).await?.is_some() {
            tick(live, deadline)
                .await
                .map_err(|_| ProbeError::Unknown(id))?;
            live.wait_for_input(tokio::time::sleep(Duration::from_millis(300)))
                .await?;
        }
        self.change(id, |r| r.phase = ProbePhase::Deleted)?;
        Ok(json!({"operation_id":id,"remote_probe_deleted":true,"permanent_update_observed":true}))
    }
}
