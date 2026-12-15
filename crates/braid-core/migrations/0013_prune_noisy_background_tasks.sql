DELETE FROM proj_background_tasks
WHERE kind IN ('long_running_command', 'script', 'verification');
