-- Source link for a conversation forked from another thread.
--
-- The column is nullable, so every pre-existing thread and every thread created by an older
-- build reads back with no fork source.

ALTER TABLE proj_threads ADD COLUMN forked_from_thread_id TEXT;