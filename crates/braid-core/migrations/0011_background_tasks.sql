-- Long-running provider tool calls and provider-native background jobs projected under a thread.
--
-- Rows are bounded summaries: full output stays addressable through `output_blob_sha256`, while
-- `output_preview`, `command` and `title` are truncated before they reach the wire.

CREATE TABLE proj_background_tasks (
    task_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    turn_ordinal INTEGER,
    kind TEXT NOT NULL,
    source TEXT NOT NULL,
    status TEXT NOT NULL,
    title TEXT NOT NULL,
    badge TEXT,
    command TEXT,
    cwd TEXT,
    output_preview TEXT,
    output_blob_sha256 TEXT,
    output_truncated INTEGER NOT NULL DEFAULT 0,
    exit_code INTEGER,
    returned_to_session INTEGER NOT NULL DEFAULT 0,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_background_tasks_thread
    ON proj_background_tasks(thread_id, updated_at DESC, started_at DESC);
