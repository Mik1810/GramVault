-- #115: the download of an earlier version of a file. It has a name of its
-- own, never stands for the copy of the current version on this PC, and may
-- wait beside a plain download of the same content.
ALTER TABLE downloads ADD COLUMN earlier INTEGER NOT NULL DEFAULT 0 CHECK(earlier IN (0,1));
DROP INDEX ux_downloads_active;
CREATE UNIQUE INDEX ux_downloads_active
 ON downloads(vault_id,node_id,version_id,destination,earlier) WHERE state IN ('queued','running');
