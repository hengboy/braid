-- Initial Braid host schema: idempotent command receipts, the durable event log and the
-- projection tables every host keeps in its local SQLite database.
--
-- Connection pragmas (WAL, NORMAL synchronous, busy timeout, foreign keys, in-memory temp store)
-- are applied per connection by the storage layer, not by this migration.

-- Idempotent command receipts, pruned by the 7-day TTL maintenance pass.
CREATE TABLE command_receipts (
    command_id TEXT PRIMARY KEY,
    accepted_at INTEGER NOT NULL,
    result_json TEXT
);
CREATE INDEX idx_receipts_accepted_at ON command_receipts(accepted_at);

-- Append-only event log. `seq` is the global ordering key used for resumable subscriptions.
CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT UNIQUE NOT NULL,
    stream_id TEXT NOT NULL,
    schema_version INTEGER NOT NULL DEFAULT 1,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_events_stream ON events(stream_id, seq);

-- Project projection: one registered repository root per project.
CREATE TABLE proj_projects (
    project_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT UNIQUE NOT NULL,
    default_branch TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Workspace projection: the main checkout or an isolated worktree of a project.
CREATE TABLE proj_workspaces (
    workspace_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES proj_projects(project_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    branch_name TEXT NOT NULL,
    worktree_path TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_workspaces_project ON proj_workspaces(project_id, status);

-- Thread projection: a durable conversation that outlives any agent subprocess.
CREATE TABLE proj_threads (
    thread_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES proj_projects(project_id) ON DELETE CASCADE,
    workspace_id TEXT NOT NULL REFERENCES proj_workspaces(workspace_id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    status TEXT NOT NULL,
    provider TEXT NOT NULL,
    provider_session_id TEXT,
    model TEXT NOT NULL,
    reasoning_effort TEXT,
    permission_mode TEXT NOT NULL,
    interaction_mode TEXT NOT NULL,
    queue_held INTEGER NOT NULL DEFAULT 0,
    last_event_seq INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_threads_project ON proj_threads(project_id, updated_at DESC);

-- Turn projection: active, historical and first-class queued turns of a thread.
CREATE TABLE proj_turns (
    turn_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    status TEXT NOT NULL,
    queue_position INTEGER,
    steer_when_ready_turn_id TEXT,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    reasoning_effort TEXT,
    user_message_json TEXT NOT NULL,
    checkpoint_id TEXT,
    usage_json TEXT,
    error_code TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER
);
CREATE INDEX idx_turns_thread ON proj_turns(thread_id, ordinal);
CREATE INDEX idx_turns_queued ON proj_turns(thread_id, status, queue_position);

-- Human-in-the-loop approvals and structured question answers.
CREATE TABLE proj_approvals (
    approval_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL REFERENCES proj_turns(turn_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    request_json TEXT NOT NULL,
    decision_json TEXT,
    resolved_by_client TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER
);
CREATE INDEX idx_approvals_pending ON proj_approvals(status, created_at);

-- Pull request stack entries linked to a thread.
CREATE TABLE proj_pull_requests (
    pr_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    url TEXT NOT NULL,
    state TEXT NOT NULL,
    base_branch TEXT NOT NULL,
    head_branch TEXT NOT NULL,
    stack_order INTEGER NOT NULL DEFAULT 0,
    synced_at INTEGER NOT NULL
);

-- Checkpoint metadata used by rollback and garbage collection.
CREATE TABLE checkpoints (
    checkpoint_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'turn',
    git_ref TEXT NOT NULL,
    commit_sha TEXT NOT NULL,
    skipped_files_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_checkpoints_gc ON checkpoints(thread_id, created_at);

-- Attachment metadata and blob references for reference counting and orphan collection.
CREATE TABLE attachments (
    attachment_id TEXT PRIMARY KEY,
    thread_id TEXT REFERENCES proj_threads(thread_id) ON DELETE SET NULL,
    sha256 TEXT NOT NULL,
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_attachments_sha ON attachments(sha256);

-- Remote device tokens, stored only as SHA-256 digests so revocation is immediate.
CREATE TABLE auth_tokens (
    token_id TEXT PRIMARY KEY,
    device_name TEXT NOT NULL,
    token_hash TEXT UNIQUE NOT NULL,
    scopes_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    revoked_at INTEGER
);

-- Idempotent short side effects executed by lease-holding workers.
CREATE TABLE outbox_effects (
    effect_id TEXT PRIMARY KEY,
    effect_type TEXT NOT NULL,
    dedupe_key TEXT,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    locked_until INTEGER,
    retry_count INTEGER NOT NULL DEFAULT 0,
    max_retries INTEGER NOT NULL DEFAULT 5,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_outbox_pending ON outbox_effects(status, locked_until, created_at);
