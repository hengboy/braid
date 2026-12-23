-- Cross-turn background wake metadata on persisted turns.
--
-- Ordinary user turns keep origin 'user'. A provider wake opens a new turn with
-- origin 'background_wake' and links its immutable source turn; wake_key deduplicates repeated
-- provider wake notifications across retries and late frames.

ALTER TABLE proj_turns ADD COLUMN origin TEXT NOT NULL DEFAULT 'user';
ALTER TABLE proj_turns ADD COLUMN wake_of_turn_id TEXT;
ALTER TABLE proj_turns ADD COLUMN wake_key TEXT;

CREATE UNIQUE INDEX idx_turns_wake_key
    ON proj_turns(wake_key) WHERE wake_key IS NOT NULL;
