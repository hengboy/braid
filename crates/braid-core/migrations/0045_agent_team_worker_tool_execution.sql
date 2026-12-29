-- Persist the deterministic failed-tool and evidence summary of the latest worker turn.
ALTER TABLE proj_agent_team_workers ADD COLUMN tool_execution_json TEXT NOT NULL DEFAULT '{}';
