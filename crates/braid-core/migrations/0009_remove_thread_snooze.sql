-- Drop the thread snooze wake time now that the snooze feature is removed.
ALTER TABLE proj_threads DROP COLUMN snoozed_until;
