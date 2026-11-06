CREATE TABLE operations (
 operation_id BLOB PRIMARY KEY CHECK(length(operation_id)=16),
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 kind TEXT NOT NULL CHECK(kind IN ('dir_create','file_create','node_rename','node_move','file_version_add','node_trash','node_restore')),
 payload_json TEXT NOT NULL CHECK(json_valid(payload_json) AND length(CAST(payload_json AS BLOB))<=1048576),
 state TEXT NOT NULL CHECK(state IN ('queued','preparing','data_sending','data_unknown','ready_to_commit','event_sending','event_unknown','retry_wait','complete','failed','cancelled')),
 created_at TEXT NOT NULL,
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts>=0),
 not_before TEXT,
 last_error TEXT CHECK(last_error IS NULL OR length(last_error)<=128),
 cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0,1)),
 UNIQUE(vault_id,operation_id),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
CREATE INDEX ix_operations_ready ON operations(vault_id,state,not_before,created_at);

CREATE TABLE transfers (
 transfer_id BLOB PRIMARY KEY CHECK(length(transfer_id)=16),
 operation_id BLOB NOT NULL CHECK(length(operation_id)=16),
 direction TEXT NOT NULL CHECK(direction IN ('upload','download')),
 phase TEXT NOT NULL CHECK(phase IN ('queued','preparing','sending','unknown','downloading','verifying','complete','failed','cancelled')),
 staging_path TEXT,
 temp_message_id INTEGER CHECK(temp_message_id IS NULL OR temp_message_id<>0),
 final_message_id INTEGER CHECK(final_message_id IS NULL OR final_message_id>0),
 td_file_id INTEGER CHECK(td_file_id IS NULL OR td_file_id>0),
 bytes_total INTEGER CHECK(bytes_total IS NULL OR bytes_total>=0),
 bytes_done INTEGER NOT NULL DEFAULT 0 CHECK(bytes_done>=0 AND (bytes_total IS NULL OR bytes_done<=bytes_total)),
 priority INTEGER NOT NULL DEFAULT 1 CHECK(priority BETWEEN 1 AND 32),
 FOREIGN KEY(operation_id) REFERENCES operations(operation_id)
) STRICT;
CREATE INDEX ix_transfers_operation ON transfers(operation_id);

CREATE TABLE outbox (
 operation_id BLOB PRIMARY KEY CHECK(length(operation_id)=16),
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 seq INTEGER NOT NULL CHECK(seq>0),
 event_id BLOB NOT NULL UNIQUE CHECK(length(event_id)=16),
 prev_hash BLOB NOT NULL CHECK(length(prev_hash)=32),
 event_hash BLOB NOT NULL CHECK(length(event_hash)=32),
 event_bytes BLOB NOT NULL CHECK(length(event_bytes) BETWEEN 1 AND 1048576),
 state TEXT NOT NULL CHECK(state IN ('prepared','sending','unknown','confirmed','applied','failed')),
 temp_message_id INTEGER CHECK(temp_message_id IS NULL OR temp_message_id<>0),
 final_message_id INTEGER CHECK(final_message_id IS NULL OR final_message_id>0),
 UNIQUE(vault_id,seq),
 FOREIGN KEY(vault_id,operation_id) REFERENCES operations(vault_id,operation_id)
) STRICT;
CREATE TABLE applied_events (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 seq INTEGER NOT NULL CHECK(seq>0),
 event_id BLOB NOT NULL CHECK(length(event_id)=16),
 operation_id BLOB NOT NULL CHECK(length(operation_id)=16),
 event_hash BLOB NOT NULL CHECK(length(event_hash)=32),
 prev_hash BLOB NOT NULL CHECK(length(prev_hash)=32),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 PRIMARY KEY(vault_id,seq),
 UNIQUE(vault_id,event_id),
 UNIQUE(vault_id,operation_id),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
CREATE TABLE observations (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 chat_id INTEGER NOT NULL CHECK(chat_id<0),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 marker_type TEXT NOT NULL CHECK(marker_type IN ('external','invalid','unknown','bootstrap','data','event','checkpoint_part','checkpoint')),
 marker_operation_id BLOB CHECK(marker_operation_id IS NULL OR length(marker_operation_id)=16),
 raw_document_hash BLOB CHECK(raw_document_hash IS NULL OR length(raw_document_hash)=32),
 validation_state TEXT NOT NULL CHECK(validation_state IN ('unvalidated','valid','invalid','unknown_protocol','conflict')),
 PRIMARY KEY(vault_id,chat_id,message_id),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
CREATE INDEX ix_observations_operation ON observations(vault_id,marker_operation_id,marker_type);
CREATE TABLE cache_entries (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 blob_id BLOB NOT NULL CHECK(length(blob_id)=16),
 path TEXT NOT NULL,
 size INTEGER NOT NULL CHECK(size>=0),
 verified_at TEXT,
 last_access TEXT NOT NULL,
 pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0,1)),
 state TEXT NOT NULL CHECK(state IN ('partial','verified','missing','evicting')),
 PRIMARY KEY(vault_id,blob_id),
 FOREIGN KEY(vault_id,blob_id) REFERENCES blobs(vault_id,blob_id)
) STRICT;
CREATE TABLE jobs (
 job_id BLOB PRIMARY KEY CHECK(length(job_id)=16),
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 kind TEXT NOT NULL CHECK(kind IN ('import','export','trash','restore','checkpoint','scan','reconcile')),
 state TEXT NOT NULL CHECK(state IN ('queued','running','paused','complete','failed','cancelled')),
 manifest_path TEXT,
 progress_cursor TEXT,
 summary_json TEXT CHECK(summary_json IS NULL OR (json_valid(summary_json) AND length(CAST(summary_json AS BLOB))<=1048576)),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
CREATE TABLE job_items (
 job_id BLOB NOT NULL CHECK(length(job_id)=16),
 item_id BLOB NOT NULL CHECK(length(item_id)=16),
 parent_item_id BLOB CHECK(parent_item_id IS NULL OR length(parent_item_id)=16),
 source TEXT,
 destination TEXT,
 operation_id BLOB CHECK(operation_id IS NULL OR length(operation_id)=16),
 state TEXT NOT NULL CHECK(state IN ('queued','running','complete','failed','cancelled','skipped')),
 error TEXT CHECK(error IS NULL OR length(error)<=128),
 PRIMARY KEY(job_id,item_id),
 FOREIGN KEY(job_id) REFERENCES jobs(job_id),
 FOREIGN KEY(job_id,parent_item_id) REFERENCES job_items(job_id,item_id) DEFERRABLE INITIALLY DEFERRED,
 FOREIGN KEY(operation_id) REFERENCES operations(operation_id),
 CHECK(parent_item_id IS NULL OR parent_item_id<>item_id)
) STRICT;
CREATE INDEX ix_job_items_operation ON job_items(operation_id);
CREATE TRIGGER operations_vault_immutable BEFORE UPDATE OF vault_id ON operations WHEN NEW.vault_id<>OLD.vault_id BEGIN
 SELECT RAISE(ABORT,'immutable_operation_vault');
END;
CREATE TRIGGER jobs_vault_immutable BEFORE UPDATE OF vault_id ON jobs WHEN NEW.vault_id<>OLD.vault_id BEGIN
 SELECT RAISE(ABORT,'immutable_job_vault');
END;
CREATE TRIGGER job_items_operation_vault_insert BEFORE INSERT ON job_items WHEN NEW.operation_id IS NOT NULL BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM jobs j JOIN operations o ON o.vault_id=j.vault_id WHERE j.job_id=NEW.job_id AND o.operation_id=NEW.operation_id)
 THEN RAISE(ABORT,'job_operation_vault_mismatch') END;
END;
CREATE TRIGGER job_items_operation_vault_update BEFORE UPDATE OF operation_id,job_id ON job_items WHEN NEW.operation_id IS NOT NULL BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM jobs j JOIN operations o ON o.vault_id=j.vault_id WHERE j.job_id=NEW.job_id AND o.operation_id=NEW.operation_id)
 THEN RAISE(ABORT,'job_operation_vault_mismatch') END;
END;
CREATE TABLE checkpoints (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 checkpoint_id BLOB NOT NULL CHECK(length(checkpoint_id)=16),
 seq INTEGER NOT NULL CHECK(seq>=0),
 head_hash BLOB NOT NULL CHECK(length(head_hash)=32),
 root_message_id INTEGER CHECK(root_message_id IS NULL OR root_message_id>0),
 state TEXT NOT NULL CHECK(state IN ('preparing','sending','complete','invalid','failed')),
 created_at TEXT NOT NULL,
 PRIMARY KEY(vault_id,checkpoint_id),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
CREATE TABLE scan_state (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 scan_kind TEXT NOT NULL CHECK(scan_kind IN ('discovery','history','reconcile','restore')),
 upper_message_id INTEGER CHECK(upper_message_id IS NULL OR upper_message_id>0),
 cursor_message_id INTEGER NOT NULL DEFAULT 0 CHECK(cursor_message_id>=0),
 scan_generation INTEGER NOT NULL CHECK(scan_generation>=0),
 complete INTEGER NOT NULL DEFAULT 0 CHECK(complete IN (0,1)),
 PRIMARY KEY(vault_id,scan_kind),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id),
 CHECK(upper_message_id IS NULL OR cursor_message_id<=upper_message_id)
) STRICT;
