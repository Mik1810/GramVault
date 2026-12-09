-- Encrypted archives (#90, protocol v2, docs/PROTOCOL_V2.md). A v2 vault
-- keeps the SHA-256 of its archive key's recipient, as its bootstrap
-- publishes it; a v1 vault has none. The CHECKs on vaults.protocol_version
-- and on the event bytes of outbox and replay_candidates (sealed events
-- reach 1 MiB plus 64 KiB) are widened in code, see migrations.rs.
ALTER TABLE vaults ADD COLUMN recipient_sha256 BLOB
 CHECK((protocol_version=1 AND recipient_sha256 IS NULL)
    OR (protocol_version=2 AND length(recipient_sha256)=32));

-- The sealed (age) file of each document on the channel: size and SHA-256
-- of the one document of a whole blob, or of each part of a blob in parts.
-- size and sha256 stay those of the plaintext. Only in v2 vaults.
ALTER TABLE blobs ADD COLUMN stored_size INTEGER
 CHECK(stored_size IS NULL OR stored_size>size);
ALTER TABLE blobs ADD COLUMN stored_sha256 BLOB
 CHECK((stored_sha256 IS NULL AND stored_size IS NULL)
    OR (length(stored_sha256)=32 AND stored_size IS NOT NULL));
ALTER TABLE blob_parts ADD COLUMN stored_size INTEGER
 CHECK(stored_size IS NULL OR stored_size>size);
ALTER TABLE blob_parts ADD COLUMN stored_sha256 BLOB
 CHECK((stored_sha256 IS NULL AND stored_size IS NULL)
    OR (length(stored_sha256)=32 AND stored_size IS NOT NULL));

-- The same for an upload in a v2 vault: the sealed file of a whole upload,
-- or of each part, recorded before it is sent.
ALTER TABLE transfers ADD COLUMN stored_size INTEGER
 CHECK(stored_size IS NULL OR stored_size>0);
ALTER TABLE transfers ADD COLUMN stored_sha256 BLOB
 CHECK((stored_sha256 IS NULL AND stored_size IS NULL)
    OR (length(stored_sha256)=32 AND stored_size IS NOT NULL));
ALTER TABLE transfer_parts ADD COLUMN stored_size INTEGER
 CHECK(stored_size IS NULL OR stored_size>size);
ALTER TABLE transfer_parts ADD COLUMN stored_sha256 BLOB
 CHECK((stored_sha256 IS NULL AND stored_size IS NULL)
    OR (length(stored_sha256)=32 AND stored_size IS NOT NULL));
