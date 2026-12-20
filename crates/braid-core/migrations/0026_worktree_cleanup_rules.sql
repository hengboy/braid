-- Host-wide worktree cleanup rules. Default off with a seven-day idle window.
CREATE TABLE IF NOT EXISTS host_worktree_cleanup_rules (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    enabled INTEGER NOT NULL DEFAULT 0,
    idle_days INTEGER NOT NULL DEFAULT 7,
    updated_at INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO host_worktree_cleanup_rules (id, enabled, idle_days, updated_at)
VALUES (1, 0, 7, 0);
