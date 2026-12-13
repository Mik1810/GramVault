-- A virtual column keeps imports, replay and renames on the same search key.
ALTER TABLE nodes ADD COLUMN search_key TEXT COLLATE BINARY
 GENERATED ALWAYS AS (gv_search_key(name)) VIRTUAL;

DROP INDEX ix_nodes_search;
DROP INDEX ix_nodes_search_any;
CREATE INDEX ix_nodes_search ON nodes(vault_id,search_key,name_key,node_id)
 WHERE deleted_at IS NULL AND parent_id IS NOT NULL;
CREATE INDEX ix_nodes_search_any ON nodes(vault_id,search_key,name_key,node_id)
 WHERE parent_id IS NOT NULL;
