-- Durable turn outputs: the final assistant answer, its reasoning summary, the digest that
-- addresses any spilled answer prefix, and the terminal tool-call trace.
--
-- These columns are additive. Streaming deltas stay in the hot buffer and are never written per
-- token; only the terminal state of a turn is persisted here, so historical replies survive a
-- reload without replaying the event log.

ALTER TABLE proj_turns ADD COLUMN assistant_message TEXT;
ALTER TABLE proj_turns ADD COLUMN reasoning_summary TEXT;
ALTER TABLE proj_turns ADD COLUMN assistant_blob_sha256 TEXT;
ALTER TABLE proj_turns ADD COLUMN tool_calls_json TEXT NOT NULL DEFAULT '[]';
