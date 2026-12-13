CREATE TABLE downloads (
 sequence INTEGER PRIMARY KEY,
 job_id BLOB NOT NULL UNIQUE CHECK(length(job_id)=16),
 vault_id BLOB NOT NULL REFERENCES vaults(vault_id),
 node_id BLOB NOT NULL CHECK(length(node_id)=16),
 version_id BLOB NOT NULL CHECK(length(version_id)=16),
 blob_id BLOB NOT NULL CHECK(length(blob_id)=16),
 name TEXT NOT NULL,
 size INTEGER NOT NULL CHECK(size>=0),
 destination TEXT NOT NULL,
 target TEXT,
 parts_done INTEGER NOT NULL DEFAULT 0 CHECK(parts_done>=0),
 state TEXT NOT NULL CHECK(state IN ('queued','running','complete','failed','cancelled')),
 created_at TEXT NOT NULL,
 finished_at TEXT,
 result TEXT,
 CHECK ((state IN ('queued','running')) = (finished_at IS NULL))
) STRICT;

CREATE UNIQUE INDEX ux_downloads_active
 ON downloads(vault_id,node_id,version_id,destination) WHERE state IN ('queued','running');
CREATE INDEX ix_downloads_active
 ON downloads(vault_id,sequence) WHERE state IN ('queued','running');
CREATE INDEX ix_downloads_recent
 ON downloads(vault_id,finished_at DESC,sequence DESC) WHERE finished_at IS NOT NULL;
