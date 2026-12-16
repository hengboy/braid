-- Performance indexes for long-lived hosts with large histories.
--
-- All statements are additive and only improve read/cleanup plans; an older build reading the same
-- database keeps working unchanged. `events(created_at)` and `events(stream_id, event_type, seq)`
-- let retention cleanup and activity reads avoid full table scans. The partial thread index keeps
-- the small set of auth-blocked threads cheap to find without a low-selectivity full status index.

CREATE INDEX IF NOT EXISTS idx_threads_archived_updated
    ON proj_threads(archived_at, updated_at DESC, thread_id);
CREATE INDEX IF NOT EXISTS idx_threads_workspace_updated
    ON proj_threads(workspace_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_threads_auth_required
    ON proj_threads(thread_id) WHERE status = 'auth_required';

CREATE INDEX IF NOT EXISTS idx_turns_created_at
    ON proj_turns(created_at);
CREATE INDEX IF NOT EXISTS idx_approvals_thread_status_created
    ON proj_approvals(thread_id, status, created_at);
CREATE INDEX IF NOT EXISTS idx_attachments_thread_created
    ON attachments(thread_id, created_at);
CREATE INDEX IF NOT EXISTS idx_subagents_parent_turn
    ON proj_subagents(parent_turn_id);
CREATE INDEX IF NOT EXISTS idx_pull_requests_thread_stack
    ON proj_pull_requests(thread_id, stack_order, number);

CREATE INDEX IF NOT EXISTS idx_events_created_at
    ON events(created_at);
CREATE INDEX IF NOT EXISTS idx_events_stream_type_seq
    ON events(stream_id, event_type, seq);

-- Small key/value state owned by background maintenance. `min_retained_seq` records the event
-- retention floor (one past the highest sequence any retention pass deleted) so a reconnect from
-- an older cursor can be told its replay window is truncated.
CREATE TABLE IF NOT EXISTS maintenance_state (
    key TEXT PRIMARY KEY,
    value INTEGER NOT NULL
);
