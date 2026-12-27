-- Rename collaboration tables, columns and indexes to the Agent Team names.
ALTER TABLE collab_role_profiles RENAME TO agent_team_role_profiles;
ALTER TABLE proj_collab_runs RENAME TO proj_agent_team_runs;
ALTER TABLE proj_collab_items RENAME TO proj_agent_team_items;

DROP INDEX IF EXISTS idx_proj_collab_runs_parent;
DROP INDEX IF EXISTS idx_proj_collab_runs_status;
DROP INDEX IF EXISTS idx_proj_collab_runs_parent_run;
CREATE INDEX idx_proj_agent_team_runs_parent ON proj_agent_team_runs(parent_thread_id, created_at);
CREATE INDEX idx_proj_agent_team_runs_status ON proj_agent_team_runs(parent_thread_id, status);
CREATE INDEX idx_proj_agent_team_runs_parent_run ON proj_agent_team_runs(parent_run_id);

ALTER TABLE proj_approvals RENAME COLUMN collab_run_id TO agent_team_run_id;
ALTER TABLE proj_threads RENAME COLUMN collab_policy_json TO agent_team_policy_json;
