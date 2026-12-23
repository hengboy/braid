-- Explicit background task class, wake policy and service metadata.
--
-- Existing local services stay services and wake the originating turn only by notification;
-- host services never wake a turn. Unclassified rows keep the generic task defaults.

ALTER TABLE proj_background_tasks ADD COLUMN class TEXT NOT NULL DEFAULT 'task';
ALTER TABLE proj_background_tasks ADD COLUMN wake_policy TEXT NOT NULL DEFAULT 'on_completion';
ALTER TABLE proj_background_tasks ADD COLUMN service_url TEXT;
ALTER TABLE proj_background_tasks ADD COLUMN service_ready INTEGER NOT NULL DEFAULT 0;

UPDATE proj_background_tasks
SET class = 'service', wake_policy = 'notify_only'
WHERE kind = 'local_service';

UPDATE proj_background_tasks
SET class = 'host_service', wake_policy = 'never'
WHERE source = 'host_service';
