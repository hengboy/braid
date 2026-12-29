-- Persist the worker-reported verdict separately from the host-effective gated verdict.
ALTER TABLE proj_agent_team_workers ADD COLUMN reported_verdict TEXT;
