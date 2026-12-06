-- Upload of a file in parts (#87): one row per part, written once the whole
-- file has been read and hashed. Parts are sent in order and each keeps its
-- own receipt, so a restart resumes at the first part not yet complete. The
-- whole file's size and SHA-256 stay in transfers.
CREATE TABLE transfer_parts (
 operation_id BLOB NOT NULL CHECK(length(operation_id)=16),
 part_index INTEGER NOT NULL CHECK(part_index BETWEEN 1 AND 999),
 size INTEGER NOT NULL CHECK(size>0),
 sha256 BLOB NOT NULL CHECK(length(sha256)=32),
 phase TEXT NOT NULL CHECK(phase IN ('pending','sending','unknown','complete')),
 temp_message_id INTEGER CHECK(temp_message_id IS NULL OR temp_message_id<>0),
 final_message_id INTEGER CHECK(final_message_id IS NULL OR final_message_id>0),
 PRIMARY KEY(operation_id,part_index),
 CHECK(phase<>'complete' OR final_message_id IS NOT NULL),
 FOREIGN KEY(operation_id) REFERENCES operations(operation_id)
) STRICT;
CREATE TRIGGER transfer_part_receipt_immutable BEFORE UPDATE OF final_message_id ON transfer_parts WHEN OLD.final_message_id IS NOT NULL AND NEW.final_message_id IS NOT OLD.final_message_id BEGIN
 SELECT RAISE(ABORT,'immutable_data_receipt');
END;
