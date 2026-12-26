ALTER TABLE proj_collab_runs ADD COLUMN parent_run_id TEXT;
ALTER TABLE proj_collab_runs ADD COLUMN depth INTEGER NOT NULL DEFAULT 0;
ALTER TABLE proj_collab_runs ADD COLUMN auto_feedback INTEGER NOT NULL DEFAULT 1;
CREATE INDEX IF NOT EXISTS idx_proj_collab_runs_parent_run ON proj_collab_runs (parent_run_id);
