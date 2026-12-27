-- Collapse Agent Team role profiles and collaboration policy to a single global set.

CREATE TABLE agent_team_role_profiles_new (
    role_id TEXT PRIMARY KEY,
    display_name TEXT,
    provider TEXT,
    model TEXT,
    reasoning_effort TEXT,
    permission_policy TEXT,
    prefer_heterogeneous INTEGER,
    system_prompt TEXT,
    updated_at INTEGER NOT NULL
);

INSERT INTO agent_team_role_profiles_new
    (role_id, display_name, provider, model, reasoning_effort, permission_policy,
     prefer_heterogeneous, system_prompt, updated_at)
SELECT
    role_id,
    display_name,
    provider,
    model,
    reasoning_effort,
    permission_policy,
    prefer_heterogeneous,
    CASE
        WHEN role_id IN ('scout', 'implementer', 'reviewer', 'orchestrator') THEN NULL
        ELSE system_prompt
    END,
    updated_at
FROM agent_team_role_profiles
WHERE scope_kind = 'global' AND (scope_id = '' OR scope_id IS NULL);

DELETE FROM agent_team_role_profiles_new
WHERE role_id IN ('scout', 'implementer', 'reviewer', 'orchestrator')
  AND display_name IS NULL
  AND provider IS NULL
  AND model IS NULL
  AND reasoning_effort IS NULL
  AND permission_policy IS NULL
  AND prefer_heterogeneous IS NULL
  AND system_prompt IS NULL;

DROP TABLE agent_team_role_profiles;
ALTER TABLE agent_team_role_profiles_new RENAME TO agent_team_role_profiles;

CREATE TABLE agent_team_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    max_concurrency INTEGER NOT NULL,
    auto_merge_if_clean INTEGER NOT NULL,
    review_rounds_limit INTEGER NOT NULL,
    auto_feedback_to_lead INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

INSERT INTO agent_team_policy
    (id, max_concurrency, auto_merge_if_clean, review_rounds_limit, auto_feedback_to_lead, updated_at)
VALUES (1, 4, 0, 2, 1, 0);

ALTER TABLE proj_threads ADD COLUMN agent_team_review_rounds_used INTEGER NOT NULL DEFAULT 0;
UPDATE proj_threads SET agent_team_policy_json = NULL;
