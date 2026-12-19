-- Remove the retired session sandbox, path-grant, access-scope and built-in SSH agent state.
-- Historical migrations stay untouched so existing databases upgrade forward by dropping these
-- tables instead of rewriting earlier schema steps.

DROP TABLE IF EXISTS proj_session_path_grants;
DROP TABLE IF EXISTS proj_session_isolation_state;
DROP TABLE IF EXISTS proj_sandbox_violations;
DROP TABLE IF EXISTS host_access_scope_defaults;
DROP TABLE IF EXISTS ssh_sign_requests;
DROP TABLE IF EXISTS ssh_known_hosts;
DROP TABLE IF EXISTS ssh_keys;
DROP TABLE IF EXISTS ssh_agent_settings;
