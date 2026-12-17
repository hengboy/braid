CREATE TABLE browser_spaces (
    space_id TEXT PRIMARY KEY,
    project_id TEXT,
    name TEXT NOT NULL,
    profile_dir_name TEXT NOT NULL UNIQUE,
    display_mode TEXT NOT NULL DEFAULT 'headful',
    policy_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'idle',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE browser_sessions (
    session_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES browser_spaces(space_id) ON DELETE CASCADE,
    thread_id TEXT,
    target_id TEXT,
    url TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active',
    last_snapshot_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE browser_leases (
    session_id TEXT PRIMARY KEY REFERENCES browser_sessions(session_id) ON DELETE CASCADE,
    owner_kind TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    lease_id TEXT NOT NULL,
    fencing_token INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    acquired_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE browser_actions (
    action_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES browser_sessions(session_id) ON DELETE CASCADE,
    turn_id TEXT,
    actor TEXT NOT NULL,
    tool TEXT NOT NULL,
    origin TEXT NOT NULL,
    action_kind TEXT NOT NULL DEFAULT 'snapshot',
    input_digest TEXT NOT NULL,
    result_status TEXT NOT NULL,
    host_facts_json TEXT NOT NULL DEFAULT '{}',
    approval_id TEXT,
    trace_id TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER
);

CREATE TABLE browser_snapshots (
    snapshot_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES browser_sessions(session_id) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    url TEXT NOT NULL,
    node_count INTEGER NOT NULL,
    screenshot_blob_sha256 TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE browser_downloads (
    download_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES browser_sessions(session_id) ON DELETE CASCADE,
    url TEXT NOT NULL,
    redirect_origin TEXT,
    filename TEXT NOT NULL,
    mime TEXT NOT NULL,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    sandbox_path TEXT NOT NULL,
    status TEXT NOT NULL,
    approval_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE browser_approvals (
    approval_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES browser_sessions(session_id) ON DELETE CASCADE,
    thread_id TEXT,
    turn_id TEXT,
    action_kind TEXT NOT NULL,
    target_origin TEXT NOT NULL,
    payload_summary_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'pending',
    decided_by TEXT,
    created_at INTEGER NOT NULL,
    decided_at INTEGER
);

CREATE INDEX idx_browser_spaces_project ON browser_spaces(project_id);
CREATE INDEX idx_browser_sessions_space ON browser_sessions(space_id);
CREATE INDEX idx_browser_sessions_thread ON browser_sessions(thread_id);
CREATE INDEX idx_browser_sessions_status ON browser_sessions(status);
CREATE INDEX idx_browser_leases_expiry ON browser_leases(expires_at);
CREATE INDEX idx_browser_actions_session ON browser_actions(session_id, started_at);
CREATE INDEX idx_browser_actions_trace ON browser_actions(trace_id);
CREATE INDEX idx_browser_snapshots_session ON browser_snapshots(session_id, generation);
CREATE INDEX idx_browser_downloads_session ON browser_downloads(session_id, created_at);
CREATE INDEX idx_browser_approvals_pending ON browser_approvals(status, created_at);
CREATE INDEX idx_browser_approvals_session ON browser_approvals(session_id);
