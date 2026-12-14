-- Ordered timeline segments captured within a turn (reasoning blocks, interleaved assistant
-- replies, tool invocations, user-input questions, and delegated subagent runs).
--
-- Additive column with a defaulted empty JSON array so pre-existing rows decode cleanly and
-- fall back to the legacy flat fields when empty.

ALTER TABLE proj_turns ADD COLUMN items_json TEXT NOT NULL DEFAULT '[]';
