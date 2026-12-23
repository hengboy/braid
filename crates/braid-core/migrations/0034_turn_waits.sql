-- Persisted background waits a live turn is blocked on.
--
-- Only the newest `waiting` row of a turn projects onto `Turn.wait`; superseded, ended and closed
-- rows remain for diagnostics only and are not a bounded history.

CREATE TABLE proj_turn_waits (
    wait_id TEXT NOT NULL,
    turn_id TEXT NOT NULL REFERENCES proj_turns(turn_id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL REFERENCES proj_threads(thread_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    refs_json TEXT NOT NULL DEFAULT '[]',
    started_at INTEGER NOT NULL,
    last_activity_at INTEGER NOT NULL,
    deadline_at INTEGER NOT NULL,
    ended_at INTEGER,
    reason TEXT,
    PRIMARY KEY (turn_id, wait_id)
);

CREATE INDEX idx_turn_waits_turn_status
    ON proj_turn_waits(turn_id, status);

CREATE INDEX idx_turn_waits_status_deadline
    ON proj_turn_waits(status, deadline_at);
