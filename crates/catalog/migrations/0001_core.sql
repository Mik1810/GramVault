CREATE TABLE vaults (
 vault_id BLOB PRIMARY KEY CHECK(length(vault_id)=16),
 account_id INTEGER NOT NULL CHECK(account_id>0),
 chat_id INTEGER NOT NULL CHECK(chat_id<0),
 root_id BLOB NOT NULL CHECK(length(root_id)=16),
 writer_id BLOB NOT NULL CHECK(length(writer_id)=16),
 protocol_version INTEGER NOT NULL CHECK(protocol_version=1),
 normalization_version INTEGER NOT NULL CHECK(normalization_version=1),
 max_depth INTEGER NOT NULL DEFAULT 256 CHECK(max_depth BETWEEN 1 AND 256),
 max_name_utf8_bytes INTEGER NOT NULL DEFAULT 255 CHECK(max_name_utf8_bytes BETWEEN 1 AND 255),
 head_seq INTEGER NOT NULL DEFAULT 0 CHECK(head_seq>=0),
 head_hash BLOB NOT NULL CHECK(length(head_hash)=32),
 read_only_reason TEXT CHECK(read_only_reason IN ('unknown_protocol','event_fork','event_gap','writer_mismatch','insufficient_permissions')),
 FOREIGN KEY(vault_id,root_id) REFERENCES nodes(vault_id,node_id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE TABLE nodes (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 node_id BLOB NOT NULL CHECK(length(node_id)=16),
 parent_id BLOB CHECK(parent_id IS NULL OR length(parent_id)=16),
 kind TEXT NOT NULL CHECK(kind IN ('file','dir')),
 name TEXT,
 name_key TEXT COLLATE BINARY,
 revision INTEGER NOT NULL CHECK(revision>=1),
 current_version_id BLOB CHECK(current_version_id IS NULL OR length(current_version_id)=16),
 deleted_at TEXT,
 PRIMARY KEY(vault_id,node_id),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id),
 FOREIGN KEY(vault_id,parent_id) REFERENCES nodes(vault_id,node_id),
 FOREIGN KEY(vault_id,node_id,current_version_id) REFERENCES versions(vault_id,node_id,version_id) DEFERRABLE INITIALLY DEFERRED,
 CHECK(parent_id IS NULL OR parent_id<>node_id),
 CHECK((parent_id IS NULL AND kind='dir' AND name IS NULL AND name_key IS NULL AND deleted_at IS NULL)
    OR (parent_id IS NOT NULL AND name IS NOT NULL AND name_key IS NOT NULL AND name_key=gv_name_key(name) COLLATE BINARY)),
 CHECK((kind='dir' AND current_version_id IS NULL) OR (kind='file' AND parent_id IS NOT NULL AND current_version_id IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX ux_nodes_root ON nodes(vault_id) WHERE parent_id IS NULL;
CREATE UNIQUE INDEX ux_nodes_active_name ON nodes(vault_id,parent_id,name_key COLLATE BINARY)
 WHERE deleted_at IS NULL AND parent_id IS NOT NULL;
CREATE INDEX ix_nodes_children ON nodes(vault_id,parent_id,name_key COLLATE BINARY,node_id) WHERE deleted_at IS NULL;
CREATE INDEX ix_nodes_search ON nodes(vault_id,name_key COLLATE BINARY,node_id) WHERE deleted_at IS NULL;
CREATE INDEX ix_nodes_parent_all ON nodes(vault_id,parent_id,node_id);

CREATE TABLE blobs (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 blob_id BLOB NOT NULL CHECK(length(blob_id)=16),
 sha256 BLOB NOT NULL CHECK(length(sha256)=32),
 size INTEGER NOT NULL CHECK(size>=0),
 PRIMARY KEY(vault_id,blob_id),
 UNIQUE(vault_id,sha256,size),
 FOREIGN KEY(vault_id) REFERENCES vaults(vault_id)
) STRICT;

CREATE TABLE versions (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 version_id BLOB NOT NULL CHECK(length(version_id)=16),
 node_id BLOB NOT NULL CHECK(length(node_id)=16),
 blob_id BLOB NOT NULL CHECK(length(blob_id)=16),
 created_at TEXT NOT NULL,
 PRIMARY KEY(vault_id,version_id),
 UNIQUE(vault_id,node_id,version_id),
 FOREIGN KEY(vault_id,node_id) REFERENCES nodes(vault_id,node_id),
 FOREIGN KEY(vault_id,blob_id) REFERENCES blobs(vault_id,blob_id)
) STRICT;
CREATE INDEX ix_versions_blob ON versions(vault_id,blob_id);

CREATE TABLE remote_objects (
 vault_id BLOB NOT NULL CHECK(length(vault_id)=16),
 blob_id BLOB NOT NULL CHECK(length(blob_id)=16),
 chat_id INTEGER NOT NULL CHECK(chat_id<0),
 message_id INTEGER NOT NULL CHECK(message_id>0),
 availability TEXT NOT NULL CHECK(availability IN ('available','missing','inaccessible','unknown')),
 last_checked_at TEXT,
 PRIMARY KEY(vault_id,chat_id,message_id),
 FOREIGN KEY(vault_id,blob_id) REFERENCES blobs(vault_id,blob_id)
) STRICT;
CREATE INDEX ix_remote_objects_blob ON remote_objects(vault_id,blob_id);

CREATE TRIGGER nodes_root_matches BEFORE INSERT ON nodes WHEN NEW.parent_id IS NULL BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM vaults WHERE vault_id=NEW.vault_id AND root_id=NEW.node_id)
 THEN RAISE(ABORT,'invalid_root') END;
END;
CREATE TRIGGER nodes_root_immutable_update BEFORE UPDATE ON nodes WHEN OLD.parent_id IS NULL BEGIN
 SELECT RAISE(ABORT,'immutable_root');
END;
CREATE TRIGGER nodes_root_immutable_delete BEFORE DELETE ON nodes WHEN OLD.parent_id IS NULL BEGIN
 SELECT RAISE(ABORT,'immutable_root');
END;
CREATE TRIGGER vault_policy_immutable BEFORE UPDATE OF root_id,normalization_version,max_depth,max_name_utf8_bytes ON vaults
 WHEN NEW.root_id<>OLD.root_id OR NEW.normalization_version<>OLD.normalization_version
 OR NEW.max_depth<>OLD.max_depth OR NEW.max_name_utf8_bytes<>OLD.max_name_utf8_bytes BEGIN
 SELECT RAISE(ABORT,'immutable_vault_policy');
END;
CREATE TRIGGER nodes_parent_insert BEFORE INSERT ON nodes WHEN NEW.parent_id IS NOT NULL BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM nodes WHERE vault_id=NEW.vault_id AND node_id=NEW.parent_id AND kind='dir')
 THEN RAISE(ABORT,'invalid_parent') END;
 SELECT CASE WHEN length(CAST(NEW.name AS BLOB))>(SELECT max_name_utf8_bytes FROM vaults WHERE vault_id=NEW.vault_id)
 THEN RAISE(ABORT,'name_policy') END;
END;
CREATE TRIGGER nodes_parent_update BEFORE UPDATE OF parent_id,name ON nodes WHEN NEW.parent_id IS NOT NULL BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM nodes WHERE vault_id=NEW.vault_id AND node_id=NEW.parent_id AND kind='dir')
 THEN RAISE(ABORT,'invalid_parent') END;
 SELECT CASE WHEN length(CAST(NEW.name AS BLOB))>(SELECT max_name_utf8_bytes FROM vaults WHERE vault_id=NEW.vault_id)
 THEN RAISE(ABORT,'name_policy') END;
END;
CREATE TRIGGER nodes_kind_update BEFORE UPDATE OF kind ON nodes WHEN NEW.kind<>OLD.kind BEGIN
 SELECT RAISE(ABORT,'immutable_node_kind');
END;
CREATE TRIGGER versions_file_insert BEFORE INSERT ON versions BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM nodes WHERE vault_id=NEW.vault_id AND node_id=NEW.node_id AND kind='file')
 THEN RAISE(ABORT,'version_requires_file') END;
END;
CREATE TRIGGER versions_file_update BEFORE UPDATE OF node_id,vault_id ON versions BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM nodes WHERE vault_id=NEW.vault_id AND node_id=NEW.node_id AND kind='file')
 THEN RAISE(ABORT,'version_requires_file') END;
END;
