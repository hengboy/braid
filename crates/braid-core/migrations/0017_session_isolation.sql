-- Session workspace isolation: dynamic path grants, per-session posture and violation audit.
--
-- Every timestamp is epoch milliseconds. A grant row is active while `revoked_at` stays NULL;
-- revoking keeps the row so the audit trail and the next policy epoch survive.

CREATE TABLE proj_session_path_grants (
    grant_id        TEXT PRIMARY KEY,
    thread_id       TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    workspace_id    TEXT NOT NULL REFERENCES proj_workspaces(workspace_id) ON DELETE CASCADE,
    canonical_path  TEXT NOT NULL,
    is_directory    INTEGER NOT NULL,
    access_mode     TEXT NOT NULL,
    scope           TEXT NOT NULL,
    source          TEXT NOT NULL,
    source_turn_id  TEXT,
    policy_epoch    INTEGER NOT NULL,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    revoked_at      INTEGER
);

CREATE INDEX idx_session_path_grants_active ON proj_session_path_grants(thread_id, revoked_at);

CREATE UNIQUE INDEX idx_session_path_grants_unique_active
    ON proj_session_path_grants(thread_id, canonical_path) WHERE revoked_at IS NULL;

CREATE TABLE proj_session_isolation_state (
    thread_id          TEXT PRIMARY KEY REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    isolation_mode     TEXT NOT NULL DEFAULT 'strict',
    ssh_agent_access   INTEGER NOT NULL DEFAULT 0,
    policy_epoch       INTEGER NOT NULL DEFAULT 0,
    updated_at         INTEGER NOT NULL
);

CREATE TABLE proj_sandbox_violations (
    violation_id   TEXT PRIMARY KEY,
    thread_id      TEXT NOT NULL,
    turn_id        TEXT NOT NULL,
    canonical_path TEXT NOT NULL,
    operation      TEXT NOT NULL,
    rule_hit       TEXT NOT NULL,
    created_at     INTEGER NOT NULL
);

CREATE INDEX idx_sandbox_violations_thread
    ON proj_sandbox_violations(thread_id, canonical_path, created_at);
