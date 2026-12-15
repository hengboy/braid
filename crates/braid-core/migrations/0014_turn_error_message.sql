-- Human-readable failure reason recorded on a failed turn.
--
-- Additive nullable column, so every pre-existing turn and every turn written by an older build
-- reads back without a message.

ALTER TABLE proj_turns ADD COLUMN error_message TEXT;
