ALTER TABLE operations ADD COLUMN transition_revision INTEGER NOT NULL DEFAULT 1 CHECK(transition_revision>=1);
ALTER TABLE operations ADD COLUMN resume_state TEXT CHECK(resume_state IN ('preparing','data_sending','ready_to_commit','event_sending'));
ALTER TABLE operations ADD COLUMN retry_due_ms INTEGER CHECK(retry_due_ms IS NULL OR retry_due_ms>=0);
ALTER TABLE transfers ADD COLUMN sha256 BLOB CHECK(sha256 IS NULL OR length(sha256)=32);
CREATE UNIQUE INDEX ux_upload_operation ON transfers(operation_id) WHERE direction='upload';
CREATE UNIQUE INDEX ux_single_outbox_event ON outbox(vault_id) WHERE state<>'applied';
CREATE INDEX ix_operations_pending ON operations(vault_id,operation_id) WHERE state NOT IN ('complete','failed','cancelled');
CREATE TABLE operation_dependencies (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 operation_id BLOB NOT NULL CHECK(length(operation_id)=16),
 depends_on BLOB NOT NULL CHECK(length(depends_on)=16),
 PRIMARY KEY(vault_id,operation_id,depends_on),
 CHECK(operation_id<>depends_on),
 FOREIGN KEY(vault_id,operation_id) REFERENCES operations(vault_id,operation_id),
 FOREIGN KEY(vault_id,depends_on) REFERENCES operations(vault_id,operation_id)
) STRICT;
CREATE TRIGGER operation_intention_immutable BEFORE UPDATE OF operation_id,vault_id,kind,payload_json,created_at ON operations
 WHEN NEW.operation_id IS NOT OLD.operation_id OR NEW.vault_id IS NOT OLD.vault_id OR NEW.kind IS NOT OLD.kind OR NEW.payload_json IS NOT OLD.payload_json OR NEW.created_at IS NOT OLD.created_at BEGIN
 SELECT RAISE(ABORT,'immutable_intention');
END;
CREATE TRIGGER operation_audit_retained BEFORE DELETE ON operations BEGIN SELECT RAISE(ABORT,'operation_audit_retained'); END;
CREATE TRIGGER dependencies_immutable_update BEFORE UPDATE ON operation_dependencies BEGIN SELECT RAISE(ABORT,'immutable_dependencies'); END;
CREATE TRIGGER dependencies_immutable_delete BEFORE DELETE ON operation_dependencies BEGIN SELECT RAISE(ABORT,'immutable_dependencies'); END;
CREATE TRIGGER outbox_event_immutable BEFORE UPDATE OF operation_id,vault_id,seq,event_id,prev_hash,event_hash,event_bytes ON outbox
 WHEN NEW.operation_id IS NOT OLD.operation_id OR NEW.vault_id IS NOT OLD.vault_id OR NEW.seq IS NOT OLD.seq OR NEW.event_id IS NOT OLD.event_id OR NEW.prev_hash IS NOT OLD.prev_hash OR NEW.event_hash IS NOT OLD.event_hash OR NEW.event_bytes IS NOT OLD.event_bytes BEGIN
 SELECT RAISE(ABORT,'immutable_event');
END;
CREATE TRIGGER outbox_receipt_immutable BEFORE UPDATE OF final_message_id ON outbox WHEN OLD.final_message_id IS NOT NULL AND NEW.final_message_id IS NOT OLD.final_message_id BEGIN
 SELECT RAISE(ABORT,'immutable_event_receipt');
END;
CREATE TRIGGER outbox_audit_retained BEFORE DELETE ON outbox BEGIN SELECT RAISE(ABORT,'outbox_audit_retained'); END;
CREATE TRIGGER operations_retry_shape BEFORE UPDATE OF state,resume_state,retry_due_ms ON operations
 WHEN (NEW.state='retry_wait' AND (NEW.resume_state IS NULL OR NEW.retry_due_ms IS NULL))
 OR (NEW.state<>'retry_wait' AND (NEW.resume_state IS NOT NULL OR NEW.retry_due_ms IS NOT NULL)) BEGIN
 SELECT RAISE(ABORT,'invalid_retry_shape');
END;
CREATE TRIGGER operations_retry_shape_insert BEFORE INSERT ON operations
 WHEN (NEW.state='retry_wait' AND (NEW.resume_state IS NULL OR NEW.retry_due_ms IS NULL))
 OR (NEW.state<>'retry_wait' AND (NEW.resume_state IS NOT NULL OR NEW.retry_due_ms IS NOT NULL)) BEGIN
 SELECT RAISE(ABORT,'invalid_retry_shape');
END;
CREATE TRIGGER transfer_receipt_immutable BEFORE UPDATE OF final_message_id ON transfers WHEN OLD.final_message_id IS NOT NULL AND NEW.final_message_id IS NOT OLD.final_message_id BEGIN
 SELECT RAISE(ABORT,'immutable_data_receipt');
END;
