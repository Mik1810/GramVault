-- STORAGE-03, phase 2: the operations of this PC left out when it realigned
-- after losing a fork, kept in the rebuilt catalog so they can be made
-- again. `sent` tells an operation whose event went to the channel on the
-- branch set aside from one cancelled before leaving the queue.
CREATE TABLE left_out (
 vault_id BLOB NOT NULL REFERENCES vaults(vault_id),
 operation_id BLOB NOT NULL CHECK(length(operation_id)=16),
 kind TEXT NOT NULL,
 payload_json TEXT NOT NULL CHECK(json_valid(payload_json)),
 sent INTEGER NOT NULL CHECK(sent IN (0,1)),
 event_bytes BLOB,
 left_at TEXT NOT NULL,
 PRIMARY KEY(vault_id,operation_id)
) STRICT;
