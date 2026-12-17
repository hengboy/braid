-- Session service capabilities: generic per-session authorization beyond SSH agent access.
--
-- `capabilities_json` stores an ordered JSON array of SessionCapability wire values (for example
-- ["ssh_agent","browser"]). The legacy `ssh_agent_access` column stays mirrored for old readers.

ALTER TABLE proj_session_isolation_state
    ADD COLUMN capabilities_json TEXT NOT NULL DEFAULT '[]';
