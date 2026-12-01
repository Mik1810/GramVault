-- Sorting a folder's files by size or upload date walks an index, like
-- sorting by name or type (#27: a folder of 100,000 files took 400-500 ms a
-- page because size and date live in blobs and versions). The node row keeps
-- a copy of its current version's size and upload time, maintained here by
-- triggers in every write path (events, local transactions, restore), even
-- when the version is inserted after the node in the same transaction.
ALTER TABLE nodes ADD COLUMN sort_size INTEGER CHECK(sort_size IS NULL OR sort_size>=0);
ALTER TABLE nodes ADD COLUMN sort_uploaded TEXT;

UPDATE nodes SET
 sort_size=(SELECT b.size FROM versions v JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
            WHERE v.vault_id=nodes.vault_id AND v.version_id=nodes.current_version_id),
 sort_uploaded=(SELECT v.created_at FROM versions v
                WHERE v.vault_id=nodes.vault_id AND v.version_id=nodes.current_version_id)
 WHERE kind='file';

-- When the version is not there yet (restore and event application insert
-- the node first), versions_sort_insert fills the row: no wasted update.
CREATE TRIGGER nodes_sort_insert AFTER INSERT ON nodes WHEN NEW.kind='file'
 AND EXISTS(SELECT 1 FROM versions WHERE vault_id=NEW.vault_id AND version_id=NEW.current_version_id) BEGIN
 UPDATE nodes SET
  sort_size=(SELECT b.size FROM versions v JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
             WHERE v.vault_id=NEW.vault_id AND v.version_id=NEW.current_version_id),
  sort_uploaded=(SELECT v.created_at FROM versions v WHERE v.vault_id=NEW.vault_id AND v.version_id=NEW.current_version_id)
  WHERE vault_id=NEW.vault_id AND node_id=NEW.node_id;
END;
CREATE TRIGGER nodes_sort_version AFTER UPDATE OF current_version_id ON nodes WHEN NEW.kind='file' BEGIN
 UPDATE nodes SET
  sort_size=(SELECT b.size FROM versions v JOIN blobs b ON b.vault_id=v.vault_id AND b.blob_id=v.blob_id
             WHERE v.vault_id=NEW.vault_id AND v.version_id=NEW.current_version_id),
  sort_uploaded=(SELECT v.created_at FROM versions v WHERE v.vault_id=NEW.vault_id AND v.version_id=NEW.current_version_id)
  WHERE vault_id=NEW.vault_id AND node_id=NEW.node_id;
END;
-- The version may arrive after its node (the foreign key is deferred). A
-- node already carrying these values (a restore fills them when inserting
-- the nodes) is not written again.
CREATE TRIGGER versions_sort_insert AFTER INSERT ON versions WHEN EXISTS(
 SELECT 1 FROM nodes WHERE vault_id=NEW.vault_id AND node_id=NEW.node_id AND current_version_id=NEW.version_id
  AND (sort_uploaded IS NOT NEW.created_at
       OR sort_size IS NOT (SELECT b.size FROM blobs b WHERE b.vault_id=NEW.vault_id AND b.blob_id=NEW.blob_id))) BEGIN
 UPDATE nodes SET
  sort_size=(SELECT b.size FROM blobs b WHERE b.vault_id=NEW.vault_id AND b.blob_id=NEW.blob_id),
  sort_uploaded=NEW.created_at
  WHERE vault_id=NEW.vault_id AND node_id=NEW.node_id AND current_version_id=NEW.version_id;
END;

CREATE INDEX ix_nodes_children_size ON nodes(vault_id,parent_id,sort_size,name_key COLLATE BINARY,node_id)
 WHERE deleted_at IS NULL AND kind='file';
CREATE INDEX ix_nodes_children_uploaded ON nodes(vault_id,parent_id,sort_uploaded,name_key COLLATE BINARY,node_id)
 WHERE deleted_at IS NULL AND kind='file';
-- Folders come first in every folder page: find them without walking the files.
CREATE INDEX ix_nodes_children_dirs ON nodes(vault_id,parent_id,name_key COLLATE BINARY,node_id)
 WHERE deleted_at IS NULL AND kind='dir';
