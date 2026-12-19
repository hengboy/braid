-- Built-in SSH agent: wrapped private keys, authorization policies, trusted host keys and
-- pending signing requests.
--
-- Private key material is stored only as an authenticated ciphertext wrapped by the host master
-- key kept in the OS keychain; the plaintext never touches the database. Policy JSON mirrors the
-- wire `SshKeyPolicy` document. Pending sign requests exist so an approval survives a UI reload
-- while the socket handler waits for a decision; startup cancels leftovers from a dead process.

CREATE TABLE ssh_agent_settings (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    enabled     INTEGER NOT NULL DEFAULT 0,
    revision    INTEGER NOT NULL DEFAULT 0,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE ssh_keys (
    key_id             TEXT PRIMARY KEY,
    label              TEXT NOT NULL,
    algorithm          TEXT NOT NULL,
    public_key         TEXT NOT NULL,
    fingerprint        TEXT NOT NULL UNIQUE,
    comment            TEXT NOT NULL DEFAULT '',
    wrapped_private_key TEXT NOT NULL,
    policy_json        TEXT NOT NULL DEFAULT '{}',
    use_count          INTEGER NOT NULL DEFAULT 0,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
);

CREATE TABLE ssh_known_hosts (
    fingerprint TEXT PRIMARY KEY,
    host        TEXT,
    algorithm   TEXT NOT NULL,
    public_key  TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE ssh_sign_requests (
    request_id      TEXT PRIMARY KEY,
    thread_id       TEXT NOT NULL,
    key_id          TEXT NOT NULL,
    key_label       TEXT NOT NULL,
    fingerprint     TEXT NOT NULL,
    algorithm       TEXT NOT NULL,
    reason          TEXT NOT NULL,
    host_fingerprint TEXT,
    host_label      TEXT,
    repo_path       TEXT,
    data_sha256     TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'pending',
    decision        TEXT,
    created_at      INTEGER NOT NULL,
    resolved_at     INTEGER
);

CREATE INDEX idx_ssh_sign_requests_status ON ssh_sign_requests(status, created_at);
