-- Last rejected merge attempt recorded on a workspace.
--
-- Both columns are additive and nullable, so every pre-existing workspace and every workspace
-- created by an older build reads back without a conflict mark.
--
-- `merge_conflict_target_branch` keeps the target the merge was aiming at and
-- `merge_conflict_at` keeps the epoch-millisecond time it failed. This records a rejected merge;
-- the working tree is still left clean because the conflicting merge stays aborted.

ALTER TABLE proj_workspaces ADD COLUMN merge_conflict_target_branch TEXT;
ALTER TABLE proj_workspaces ADD COLUMN merge_conflict_at INTEGER;
