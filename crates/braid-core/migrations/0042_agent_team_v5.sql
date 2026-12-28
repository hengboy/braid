-- Protocol v5 Agent Team storage: agents, workers, structured worker turns, playbook runs,
-- generic thread artifacts and directed wake sources.

-- Agent profiles replace role profiles; profiles keep agent_id as the primary key.
ALTER TABLE agent_team_role_profiles RENAME TO agent_team_agent_profiles;
ALTER TABLE agent_team_agent_profiles RENAME COLUMN role_id TO agent_id;
ALTER TABLE agent_team_agent_profiles ADD COLUMN can_delegate INTEGER;
ALTER TABLE agent_team_agent_profiles ADD COLUMN max_child_depth INTEGER;

-- Workers replace child runs.
ALTER TABLE proj_agent_team_runs RENAME TO proj_agent_team_workers;
ALTER TABLE proj_agent_team_workers RENAME COLUMN run_id TO worker_id;
ALTER TABLE proj_agent_team_workers RENAME COLUMN role_id TO agent_id;
ALTER TABLE proj_agent_team_workers RENAME COLUMN parent_run_id TO parent_worker_id;
ALTER TABLE proj_agent_team_workers ADD COLUMN short_id TEXT NOT NULL DEFAULT '';
ALTER TABLE proj_agent_team_workers ADD COLUMN total_usage_json TEXT;
ALTER TABLE proj_agent_team_workers ADD COLUMN routing_note TEXT;
ALTER TABLE proj_agent_team_workers ADD COLUMN verification_results_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE proj_agent_team_workers ADD COLUMN playbook_run_id TEXT;
ALTER TABLE proj_agent_team_workers ADD COLUMN turn_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE proj_agent_team_workers ADD COLUMN consumed_by_wait INTEGER NOT NULL DEFAULT 0;
UPDATE proj_agent_team_workers
SET short_id = lower(substr(replace(worker_id, '-', ''), -8))
WHERE short_id = '';
UPDATE proj_agent_team_workers
SET total_usage_json = usage_json
WHERE total_usage_json IS NULL AND usage_json IS NOT NULL AND trim(usage_json) <> '';

DROP INDEX IF EXISTS idx_proj_agent_team_runs_parent;
DROP INDEX IF EXISTS idx_proj_agent_team_runs_status;
DROP INDEX IF EXISTS idx_proj_agent_team_runs_parent_run;
CREATE INDEX idx_proj_agent_team_workers_parent
    ON proj_agent_team_workers(parent_thread_id, created_at);
CREATE INDEX idx_proj_agent_team_workers_status
    ON proj_agent_team_workers(parent_thread_id, status);
CREATE INDEX idx_proj_agent_team_workers_parent_worker
    ON proj_agent_team_workers(parent_worker_id);
CREATE INDEX idx_proj_agent_team_workers_short_id
    ON proj_agent_team_workers(parent_thread_id, short_id);
CREATE INDEX idx_proj_agent_team_workers_playbook_run
    ON proj_agent_team_workers(playbook_run_id);

-- Legacy trace items now point at a worker instead of a run.
ALTER TABLE proj_agent_team_items RENAME COLUMN run_id TO worker_id;

-- Structured per-turn worker conversation storage; follow-up turns are separate rows.
CREATE TABLE proj_agent_team_worker_turns (
    turn_id TEXT PRIMARY KEY,
    worker_id TEXT NOT NULL REFERENCES proj_agent_team_workers(worker_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    status TEXT NOT NULL,
    user_message_json TEXT NOT NULL,
    items_json TEXT NOT NULL DEFAULT '[]',
    tool_calls_json TEXT NOT NULL DEFAULT '[]',
    usage_json TEXT,
    assistant_message TEXT,
    reasoning_summary TEXT,
    error_code TEXT,
    error_message TEXT,
    auth_required INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    first_token_at INTEGER,
    UNIQUE(worker_id, ordinal)
);
CREATE INDEX idx_proj_agent_team_worker_turns_worker
    ON proj_agent_team_worker_turns(worker_id, ordinal);

-- Persisted Agent Team playbook state machines.
CREATE TABLE proj_agent_team_playbook_runs (
    playbook_run_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    playbook_id TEXT NOT NULL,
    status TEXT NOT NULL,
    current_stage_index INTEGER NOT NULL DEFAULT 0,
    stages_json TEXT NOT NULL DEFAULT '[]',
    review_round INTEGER NOT NULL DEFAULT 0,
    review_rounds_limit INTEGER NOT NULL DEFAULT 2,
    started_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    completed_at INTEGER
);
CREATE INDEX idx_proj_agent_team_playbook_runs_thread
    ON proj_agent_team_playbook_runs(thread_id, started_at, playbook_run_id);

-- Generic host thread artifacts; not tied to the Agent Team plugin.
CREATE TABLE proj_thread_artifacts (
    artifact_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    source TEXT NOT NULL,
    source_worker_id TEXT,
    pinned INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_proj_thread_artifacts_thread_path
    ON proj_thread_artifacts(thread_id, path);
CREATE INDEX idx_proj_thread_artifacts_thread
    ON proj_thread_artifacts(thread_id, created_at, artifact_id);

-- Approvals link to a worker and the worker turn that raised them.
ALTER TABLE proj_approvals RENAME COLUMN agent_team_run_id TO agent_team_worker_id;
ALTER TABLE proj_approvals ADD COLUMN worker_turn_id TEXT;

-- Directed wake turns distinguish Agent Team feedback from background task wakes.
ALTER TABLE proj_turns ADD COLUMN wake_source TEXT;
