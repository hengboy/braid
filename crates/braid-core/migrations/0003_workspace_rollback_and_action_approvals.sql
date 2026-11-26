-- Workspaces, rollback markers and standalone Quick Action approvals.
--
-- Every statement is additive on top of the initial schema: older hosts keep reading the columns
-- they already know, and a database opened by this build keeps every pre-existing row.
--
-- `proj_projects.auto_worktree` records the project's isolated-worktree policy.
-- `proj_workspaces.base_branch` records the branch an isolated worktree was cut from.
-- `proj_turns.rolled_back_at` / `rolled_back_by_checkpoint_id` mark conversation soft-rollback
-- without deleting history.
-- `checkpoints.captured_max_turn_ordinal` anchors a hidden pre-rollback snapshot to the highest
-- turn ordinal that existed when it was captured, which makes undo deterministic.

ALTER TABLE proj_projects ADD COLUMN auto_worktree INTEGER NOT NULL DEFAULT 0;
ALTER TABLE proj_workspaces ADD COLUMN base_branch TEXT;
ALTER TABLE proj_turns ADD COLUMN rolled_back_at INTEGER;
ALTER TABLE proj_turns ADD COLUMN rolled_back_by_checkpoint_id TEXT;
ALTER TABLE checkpoints ADD COLUMN captured_max_turn_ordinal INTEGER;

-- Quick Action approvals are workspace-scoped and may outlive a thread, so they carry no
-- foreign key to `proj_threads`; `thread_id` stays a nullable attribution column.
CREATE TABLE proj_action_approvals (
    approval_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    thread_id TEXT,
    action_id TEXT NOT NULL,
    canonical_commands_json TEXT NOT NULL,
    command_sha256 TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    outcome TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER
);
CREATE INDEX idx_action_approvals_pending
    ON proj_action_approvals(workspace_id, status, created_at);
CREATE INDEX idx_action_approvals_sha
    ON proj_action_approvals(project_id, action_id, command_sha256);
