-- Collaborative child runs do not have their own proj_turns row, so an approval raised by a
-- collab worker carries the child run id in turn_id while collab_run_id names the run. Rebuild
-- the approval table without the turn foreign key so both lead and child approvals persist under
-- the same schema, keeping the thread cascade and nullable subagent link.
CREATE TABLE proj_approvals_new (
    approval_id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    request_json TEXT NOT NULL,
    decision_json TEXT,
    resolved_by_client TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER,
    subagent_id TEXT REFERENCES proj_subagents(subagent_id) ON DELETE SET NULL,
    collab_run_id TEXT
);

INSERT INTO proj_approvals_new
    (approval_id, thread_id, turn_id, kind, status, request_json, decision_json,
     resolved_by_client, created_at, resolved_at, subagent_id, collab_run_id)
SELECT approval_id, thread_id, turn_id, kind, status, request_json, decision_json,
       resolved_by_client, created_at, resolved_at, subagent_id, collab_run_id
FROM proj_approvals;

DROP TABLE proj_approvals;
ALTER TABLE proj_approvals_new RENAME TO proj_approvals;

CREATE INDEX idx_approvals_pending ON proj_approvals(status, created_at);
CREATE INDEX idx_approvals_thread_status_created
    ON proj_approvals(thread_id, status, created_at);
