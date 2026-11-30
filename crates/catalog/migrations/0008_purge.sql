-- Permanent deletion (node_purge). The kind CHECK of operations is widened
-- by migrations::widen_operation_kinds, run with this migration.

-- Data documents of purged content, to delete from the channel. A row is
-- written with the purge, in the same transaction, and closed once the
-- message is gone (or found not to be ours).
CREATE TABLE remote_deletions (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 chat_id INTEGER NOT NULL CHECK(chat_id<0),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 blob_id BLOB NOT NULL CHECK(length(blob_id)=16),
 sha256 BLOB NOT NULL CHECK(length(sha256)=32),
 size INTEGER NOT NULL CHECK(size>=0),
 state TEXT NOT NULL CHECK(state IN ('pending','deleted','skipped')),
 PRIMARY KEY(vault_id,chat_id,message_id),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;
CREATE INDEX ix_remote_deletions_pending ON remote_deletions(vault_id,message_id) WHERE state='pending';
