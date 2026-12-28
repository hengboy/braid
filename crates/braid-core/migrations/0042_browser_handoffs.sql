CREATE TABLE browser_handoffs (
    handoff_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES browser_sessions(session_id) ON DELETE CASCADE,
    thread_id TEXT,
    turn_id TEXT,
    reason TEXT NOT NULL,
    next_step TEXT,
    status TEXT NOT NULL DEFAULT 'waiting',
    requested_by TEXT NOT NULL,
    agent_owner TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    completed_at INTEGER,
    completed_by TEXT
);

CREATE INDEX idx_browser_handoffs_session ON browser_handoffs(session_id, created_at);
CREATE INDEX idx_browser_handoffs_status ON browser_handoffs(status, expires_at);
