-- Remote host federation and thread title locking.
--
-- Every statement is additive on top of the earlier schema: an older build ignores the new table
-- and column and keeps reading its own rows, and a database opened by this build keeps every
-- pre-existing row.
--
-- `remote_hosts` holds public connection metadata of a peer host. The device token is never stored
-- here; `secret_key` names the entry in the host's secret backend that holds it.
-- `proj_threads.title_locked` records that the operator fixed a thread title against automatic
-- renaming.

CREATE TABLE remote_hosts (
    host_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    base_url TEXT NOT NULL,
    ws_url TEXT NOT NULL,
    token_id TEXT NOT NULL,
    secret_key TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

ALTER TABLE proj_threads ADD COLUMN title_locked INTEGER NOT NULL DEFAULT 0;
