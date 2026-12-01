-- Hidden "No Project" scratch space and thread archive marker.
--
-- Both statements are additive and defaulted, so an older build keeps reading its own rows and a
-- database opened by this build keeps every pre-existing row.
--
-- `proj_projects.hidden` marks the single hidden scratch project that never appears in the visible
-- project listing, while `proj_threads.archived_at` records when a thread was archived in epoch
-- milliseconds; a NULL value keeps the thread active.

ALTER TABLE proj_projects ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;
ALTER TABLE proj_threads ADD COLUMN archived_at INTEGER;
