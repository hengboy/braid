-- Background task completion wake hook marker normalization.
--
-- `wake_policy = on_completion` now marks only a task armed by a consumed notify hook; legacy
-- rows keep notify-only behavior so they never wake automatically after upgrade.

UPDATE proj_background_tasks
SET wake_policy = 'notify_only'
WHERE wake_policy IN ('on_completion', 'on_failure');
