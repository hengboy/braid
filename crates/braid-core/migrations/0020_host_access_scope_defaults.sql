-- Host-level default access scope for newly created sessions.
--
-- One singleton row (`id = 1`) stores canonical default grants, the normalized capability list
-- and a monotonic revision used for optimistic conflict detection. An absent row means empty
-- defaults at revision 0.

CREATE TABLE host_access_scope_defaults (
    id                INTEGER PRIMARY KEY CHECK (id = 1),
    grants_json       TEXT NOT NULL DEFAULT '[]',
    capabilities_json TEXT NOT NULL DEFAULT '[]',
    revision          INTEGER NOT NULL DEFAULT 0,
    updated_at        INTEGER NOT NULL
);
