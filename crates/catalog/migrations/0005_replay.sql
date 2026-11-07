ALTER TABLE vaults ADD COLUMN replay_target_seq INTEGER NOT NULL DEFAULT 0 CHECK(replay_target_seq>=0);

CREATE INDEX ix_applied_events_message ON applied_events(vault_id,message_id);
CREATE INDEX ix_outbox_final_message ON outbox(vault_id,final_message_id);
CREATE TABLE replay_candidates (
 vault_id BLOB NOT NULL REFERENCES vaults(vault_id),
 seq INTEGER NOT NULL CHECK(seq>0),
 event_id BLOB NOT NULL CHECK(length(event_id)=16),
 operation_id BLOB NOT NULL CHECK(length(operation_id)=16),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 event_hash BLOB NOT NULL CHECK(length(event_hash)=32),
 event_bytes BLOB NOT NULL CHECK(length(event_bytes) BETWEEN 1 AND 1048576),
 PRIMARY KEY(vault_id,seq),
 UNIQUE(vault_id,event_id),
 UNIQUE(vault_id,operation_id),
 UNIQUE(vault_id,message_id)
) STRICT;
