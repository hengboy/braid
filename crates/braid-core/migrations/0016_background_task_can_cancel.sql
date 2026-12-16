ALTER TABLE proj_background_tasks ADD COLUMN can_cancel INTEGER NOT NULL DEFAULT 0;

DELETE FROM proj_background_tasks
WHERE kind IN ('long_running_command', 'script', 'verification');
