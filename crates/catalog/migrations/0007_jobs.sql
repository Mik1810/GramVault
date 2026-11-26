ALTER TABLE jobs ADD COLUMN root_node_id BLOB CHECK(root_node_id IS NULL OR length(root_node_id)=16);
ALTER TABLE jobs ADD COLUMN source_job_id BLOB CHECK(source_job_id IS NULL OR length(source_job_id)=16);
ALTER TABLE jobs ADD COLUMN created_at TEXT;
ALTER TABLE job_items ADD COLUMN position INTEGER CHECK(position IS NULL OR position>=0);
CREATE UNIQUE INDEX ux_job_items_position ON job_items(job_id,position) WHERE position IS NOT NULL;
CREATE INDEX ix_jobs_active ON jobs(vault_id,state) WHERE state IN ('queued','running','paused');
CREATE INDEX ix_jobs_root ON jobs(vault_id,root_node_id,kind);
CREATE TRIGGER job_plan_immutable BEFORE UPDATE OF kind,root_node_id,source_job_id,created_at ON jobs
 WHEN NEW.kind IS NOT OLD.kind OR NEW.root_node_id IS NOT OLD.root_node_id OR NEW.source_job_id IS NOT OLD.source_job_id OR NEW.created_at IS NOT OLD.created_at BEGIN
 SELECT RAISE(ABORT,'immutable_job_plan');
END;
CREATE TRIGGER job_item_plan_immutable BEFORE UPDATE OF job_id,item_id,position ON job_items
 WHEN NEW.job_id IS NOT OLD.job_id OR NEW.item_id IS NOT OLD.item_id OR NEW.position IS NOT OLD.position BEGIN
 SELECT RAISE(ABORT,'immutable_job_plan');
END;
CREATE TRIGGER job_item_operation_immutable BEFORE UPDATE OF operation_id ON job_items
 WHEN OLD.operation_id IS NOT NULL AND NEW.operation_id IS NOT OLD.operation_id BEGIN
 SELECT RAISE(ABORT,'immutable_job_operation');
END;
CREATE TRIGGER jobs_audit_retained BEFORE DELETE ON jobs BEGIN SELECT RAISE(ABORT,'job_audit_retained'); END;
CREATE TRIGGER job_items_audit_retained BEFORE DELETE ON job_items BEGIN SELECT RAISE(ABORT,'job_audit_retained'); END;
