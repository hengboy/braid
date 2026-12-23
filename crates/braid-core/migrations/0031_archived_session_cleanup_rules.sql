-- Host-wide archived-session cleanup rules. Default on with a thirty-day retention window.
CREATE TABLE IF NOT EXISTS host_archived_session_cleanup_rules (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    enabled INTEGER NOT NULL DEFAULT 1,
    retention_days INTEGER NOT NULL DEFAULT 30,
    updated_at INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO host_archived_session_cleanup_rules (id, enabled, retention_days, updated_at)
VALUES (1, 1, 30, 0);
