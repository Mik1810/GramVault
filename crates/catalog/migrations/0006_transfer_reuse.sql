ALTER TABLE transfers ADD COLUMN reused_blob_id BLOB CHECK(reused_blob_id IS NULL OR length(reused_blob_id)=16);
CREATE INDEX ix_upload_content ON transfers(sha256,bytes_total,operation_id) WHERE direction='upload' AND sha256 IS NOT NULL;
