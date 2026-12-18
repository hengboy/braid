-- Cached host-side forge analyses keyed by project, kind and forge number.
--
-- One row holds the latest structured result for `(project_id, kind, number)` together with the
-- context fingerprint it was computed from, so a matching fingerprint is served from cache and a
-- changed context recomputes and replaces the row. `created_at` records row creation while
-- `updated_at` records when the stored result was produced.

CREATE TABLE forge_analyses (
    project_id   TEXT NOT NULL REFERENCES proj_projects(project_id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    number       INTEGER NOT NULL,
    fingerprint  TEXT NOT NULL,
    result_json  TEXT NOT NULL,
    provider_id  TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    PRIMARY KEY (project_id, kind, number)
);
