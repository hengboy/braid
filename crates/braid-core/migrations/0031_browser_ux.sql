-- Browser tab UX metadata (favicon, audio mute, loading state) and persistent sanitized visit history.

ALTER TABLE browser_sessions ADD COLUMN favicon_url TEXT;
ALTER TABLE browser_sessions ADD COLUMN muted INTEGER NOT NULL DEFAULT 0;
ALTER TABLE browser_sessions ADD COLUMN loading INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS browser_visit_history (
    visit_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    favicon_url TEXT,
    visit_count INTEGER NOT NULL DEFAULT 1,
    last_visited_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(space_id, url)
);

CREATE INDEX IF NOT EXISTS idx_browser_visit_history_space_recent
    ON browser_visit_history(space_id, last_visited_at DESC);
