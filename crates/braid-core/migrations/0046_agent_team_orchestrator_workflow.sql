-- Agent Team orchestrator workflow: thread collaboration mode, worker direction/progress columns,
-- worker escalation decisions and worker progress events. Legacy custom agent profile rows in
-- agent_team_agent_profiles are left untouched.
ALTER TABLE proj_threads ADD COLUMN team_mode TEXT NOT NULL DEFAULT 'standard';

ALTER TABLE proj_agent_team_workers ADD COLUMN direction TEXT;
ALTER TABLE proj_agent_team_workers ADD COLUMN worker_nonce TEXT;
ALTER TABLE proj_agent_team_workers ADD COLUMN stage_id TEXT;
ALTER TABLE proj_agent_team_workers ADD COLUMN latest_progress TEXT;
ALTER TABLE proj_agent_team_workers ADD COLUMN progress_updated_at INTEGER;

CREATE TABLE proj_agent_team_worker_decisions (
    decision_id TEXT PRIMARY KEY,
    worker_id TEXT NOT NULL REFERENCES proj_agent_team_workers(worker_id) ON DELETE CASCADE,
    parent_thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    turn_ordinal INTEGER NOT NULL DEFAULT 0,
    question TEXT NOT NULL,
    options_json TEXT NOT NULL DEFAULT '[]',
    recommended_option TEXT,
    impact TEXT,
    status TEXT NOT NULL DEFAULT 'pending',
    answer_text TEXT,
    answered_by TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER
);
CREATE INDEX idx_proj_agent_team_worker_decisions_worker
    ON proj_agent_team_worker_decisions(worker_id, created_at, decision_id);
CREATE INDEX idx_proj_agent_team_worker_decisions_thread
    ON proj_agent_team_worker_decisions(parent_thread_id, created_at, decision_id);
CREATE INDEX idx_proj_agent_team_worker_decisions_worker_status
    ON proj_agent_team_worker_decisions(worker_id, status);

CREATE TABLE proj_agent_team_worker_events (
    event_id TEXT PRIMARY KEY,
    worker_id TEXT NOT NULL REFERENCES proj_agent_team_workers(worker_id) ON DELETE CASCADE,
    parent_thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    percent INTEGER,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_proj_agent_team_worker_events_worker
    ON proj_agent_team_worker_events(worker_id, created_at, event_id);
CREATE INDEX idx_proj_agent_team_worker_events_thread
    ON proj_agent_team_worker_events(parent_thread_id, created_at, event_id);
