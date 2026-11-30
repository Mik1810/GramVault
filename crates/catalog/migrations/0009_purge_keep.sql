-- A purge removes content from the archive; deleting its data documents
-- from the channel is a separate choice of the user (a setting, off by
-- default). Rows of kept content only drop the local copy.
ALTER TABLE remote_deletions ADD COLUMN delete_remote INTEGER NOT NULL DEFAULT 1 CHECK(delete_remote IN (0,1));
