-- Sorting a folder's files by type walks this index, like sorting by name
-- walks ix_nodes_children. gv_extension is registered on every connection.
CREATE INDEX ix_nodes_children_type ON nodes(vault_id,parent_id,gv_extension(name_key),name_key COLLATE BINARY,node_id)
 WHERE deleted_at IS NULL AND kind='file';
