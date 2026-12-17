-- Host receipt time of the first streamed output token on a turn, used for TTFT.
--
-- Additive nullable column: existing turns read back with no first-token time and show `—`.

ALTER TABLE proj_turns ADD COLUMN first_token_at INTEGER;
