-- Files in parts (#87): a blob too large for one Telegram document is
-- stored as 2 to 999 documents, joined in part_index order (1 is ".001").
-- A blob has either remote_objects (whole copies) or blob_parts, never both.
-- Availability is an observation, like for remote_objects.
CREATE TABLE blob_parts (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 blob_id BLOB NOT NULL CHECK(length(blob_id)=16),
 part_index INTEGER NOT NULL CHECK(part_index BETWEEN 1 AND 999),
 size INTEGER NOT NULL CHECK(size>0),
 sha256 BLOB NOT NULL CHECK(length(sha256)=32),
 chat_id INTEGER NOT NULL CHECK(chat_id<0),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 availability TEXT NOT NULL CHECK(availability IN ('available','missing','inaccessible','unknown')),
 last_checked_at TEXT,
 PRIMARY KEY(vault_id,blob_id,part_index),
 UNIQUE(vault_id,chat_id,message_id),
 FOREIGN KEY(vault_id,blob_id) REFERENCES blobs(vault_id,blob_id)
) STRICT;
