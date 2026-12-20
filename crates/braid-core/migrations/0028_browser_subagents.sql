CREATE TABLE browser_subagent_runs (
    run_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES browser_spaces(space_id) ON DELETE CASCADE,
    session_id TEXT NOT NULL REFERENCES browser_sessions(session_id) ON DELETE CASCADE,
    project_id TEXT,
    thread_id TEXT,
    parent_turn_id TEXT,
    actor TEXT NOT NULL,
    task TEXT NOT NULL,
    status TEXT NOT NULL,
    fencing_token INTEGER,
    isolated_tools_only INTEGER NOT NULL DEFAULT 1,
    step_count INTEGER NOT NULL DEFAULT 0,
    final_url TEXT NOT NULL DEFAULT '',
    untrusted_summary TEXT,
    host_facts_json TEXT NOT NULL DEFAULT '{}',
    screenshot_blobs_json TEXT NOT NULL DEFAULT '[]',
    error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    finished_at INTEGER
);

CREATE TABLE browser_subagent_steps (
    step_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES browser_subagent_runs(run_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    tool TEXT NOT NULL,
    origin TEXT NOT NULL,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    screenshot_blob_sha256 TEXT,
    host_facts_json TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_browser_subagent_runs_session ON browser_subagent_runs(session_id);
CREATE INDEX idx_browser_subagent_runs_project ON browser_subagent_runs(project_id);
CREATE INDEX idx_browser_subagent_runs_thread ON browser_subagent_runs(thread_id);
CREATE INDEX idx_browser_subagent_steps_run ON browser_subagent_steps(run_id, seq);
