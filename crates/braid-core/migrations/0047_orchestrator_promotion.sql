-- Pending orchestrator handoff brief: generated when a thread is promoted (or switched) into
-- orchestrator team mode and consumed once by the first main-session turn.
ALTER TABLE proj_threads ADD COLUMN orchestrator_handoff_brief TEXT;
