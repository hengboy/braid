CREATE TABLE collab_role_profiles (
    scope_kind TEXT NOT NULL,
    scope_id TEXT NOT NULL DEFAULT '',
    role_id TEXT NOT NULL,
    display_name TEXT,
    provider TEXT,
    model TEXT,
    reasoning_effort TEXT,
    permission_policy TEXT,
    prefer_heterogeneous INTEGER,
    system_prompt TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (scope_kind, scope_id, role_id)
);

CREATE TABLE proj_collab_runs (
    run_id TEXT PRIMARY KEY,
    parent_thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    parent_turn_id TEXT,
    trigger_source TEXT NOT NULL,
    role_id TEXT,
    title TEXT NOT NULL,
    provider TEXT NOT NULL,
    provider_session_id TEXT,
    model TEXT NOT NULL,
    reasoning_effort TEXT,
    permission_policy TEXT NOT NULL,
    isolation_mode TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    worktree_branch TEXT,
    worktree_merge_state TEXT NOT NULL DEFAULT 'none',
    merge_conflict_json TEXT,
    task_packet_json TEXT NOT NULL,
    status TEXT NOT NULL,
    verdict TEXT,
    result_summary TEXT,
    error_code TEXT,
    error_message TEXT,
    usage_json TEXT,
    changed_files_json TEXT NOT NULL DEFAULT '[]',
    review_round INTEGER NOT NULL DEFAULT 0,
    summarized_to_lead INTEGER NOT NULL DEFAULT 0,
    item_count INTEGER NOT NULL DEFAULT 0,
    last_sequence INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER
);

CREATE INDEX idx_proj_collab_runs_parent ON proj_collab_runs(parent_thread_id, created_at);
CREATE INDEX idx_proj_collab_runs_status ON proj_collab_runs(parent_thread_id, status);

CREATE TABLE proj_collab_items (
    run_id TEXT NOT NULL REFERENCES proj_collab_runs(run_id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL,
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    tool_name TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (run_id, sequence)
);

ALTER TABLE proj_approvals ADD COLUMN collab_run_id TEXT;
ALTER TABLE proj_threads ADD COLUMN collab_policy_json TEXT;
