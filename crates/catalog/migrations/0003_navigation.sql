CREATE TABLE catalog_generation (
 singleton INTEGER PRIMARY KEY CHECK(singleton=1),
 generation INTEGER NOT NULL CHECK(generation>=0)
) STRICT;
INSERT INTO catalog_generation VALUES(1,0);
CREATE INDEX ix_nodes_children_any ON nodes(vault_id,parent_id,name_key COLLATE BINARY,node_id);
CREATE INDEX ix_nodes_search_any ON nodes(vault_id,name_key COLLATE BINARY,node_id);
CREATE TRIGGER navigation_vaults_insert AFTER INSERT ON vaults BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_vaults_update AFTER UPDATE ON vaults BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_vaults_delete AFTER DELETE ON vaults BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_nodes_insert AFTER INSERT ON nodes BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_nodes_update AFTER UPDATE ON nodes BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_nodes_delete AFTER DELETE ON nodes BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_versions_insert AFTER INSERT ON versions BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_versions_update AFTER UPDATE ON versions BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_versions_delete AFTER DELETE ON versions BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_blobs_insert AFTER INSERT ON blobs BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_blobs_update AFTER UPDATE ON blobs BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_blobs_delete AFTER DELETE ON blobs BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_remote_objects_insert AFTER INSERT ON remote_objects BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_remote_objects_update AFTER UPDATE ON remote_objects BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
CREATE TRIGGER navigation_remote_objects_delete AFTER DELETE ON remote_objects BEGIN
 UPDATE catalog_generation SET generation=generation+1 WHERE singleton=1;
END;
