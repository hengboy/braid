-- Provider-native subagent runs and their ordered evidence items.
--
-- Both tables are additive and defaulted, so an older build keeps reading its own rows and this
-- build reads every pre-existing row. A run is deleted with its parent thread, and an item with its
-- run. `proj_approvals.subagent_id` links a child approval to the run that raised it while a
-- pre-existing approval keeps a NULL link.

CREATE TABLE proj_subagents (
    subagent_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    parent_turn_id TEXT,
    parent_tool_call_id TEXT,
    provider TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    prompt TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'unknown',
    progress TEXT,
    result_preview TEXT,
    error_code TEXT,
    started_at INTEGER NOT NULL DEFAULT 0,
    finished_at INTEGER,
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    item_count INTEGER NOT NULL DEFAULT 0,
    last_sequence INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_subagents_thread ON proj_subagents(thread_id, started_at, subagent_id);

CREATE TABLE proj_subagent_items (
    item_id TEXT PRIMARY KEY,
    subagent_id TEXT NOT NULL REFERENCES proj_subagents(subagent_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    text_truncated INTEGER NOT NULL DEFAULT 0,
    blob_sha256 TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_subagent_items_run
    ON proj_subagent_items(subagent_id, ordinal, sequence);

ALTER TABLE proj_approvals
    ADD COLUMN subagent_id TEXT REFERENCES proj_subagents(subagent_id) ON DELETE SET NULL;