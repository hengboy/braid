-- Orchestrator review fixes: thread promotion anchors, worker progress percent and the
-- full-auto delivery default policy (auto_merge_if_clean = 1) for untouched initial rows.
ALTER TABLE proj_threads ADD COLUMN promoted_to_orchestrator_after_turn_id TEXT;
ALTER TABLE proj_threads ADD COLUMN promoted_discussion_rounds INTEGER;

ALTER TABLE proj_agent_team_workers ADD COLUMN latest_progress_percent INTEGER;

UPDATE agent_team_policy
SET auto_merge_if_clean = 1
WHERE id = 1 AND updated_at = 0 AND auto_merge_if_clean = 0;
