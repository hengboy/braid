-- Durable thread arrangement markers: pin time and snooze wake time.
--
-- Both statements are additive and nullable, so an older build keeps reading its own rows and a
-- database opened by this build keeps every pre-existing row.
--
-- `proj_threads.pinned_at` records when the operator pinned a thread in epoch milliseconds;
-- `proj_threads.snoozed_until` records its wake time in epoch milliseconds. A NULL value keeps the
-- thread unpinned or awake, and neither column is cleared by archiving.

ALTER TABLE proj_threads ADD COLUMN pinned_at INTEGER;
ALTER TABLE proj_threads ADD COLUMN snoozed_until INTEGER;