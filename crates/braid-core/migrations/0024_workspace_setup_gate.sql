-- Durable workspace setup gate for the worktree `setup_startup = "wait"` policy.
--
-- `none` is the default and matches hosts without a gate, `waiting` holds the first turn while
-- setup actions run or await approval, and `skipped` records an explicit operator skip.

ALTER TABLE proj_workspaces ADD COLUMN setup_gate TEXT NOT NULL DEFAULT 'none';
