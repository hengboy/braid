use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use braid_core::auth::{AuthContext, AuthTokenInfo, PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::config::HostConfig;
use braid_core::error::CoreError;
use braid_core::host_identity::HostIdentity;
use braid_core::storage::{NO_PROJECT_ID, Storage, StorageConfig};
use braid_protocol::domain::{
    InteractionMode, PermissionMode, ThreadStatus, ToolCallCategory, ToolCallMetadata,
    ToolCallProgress, ToolCallStatus, ToolFileChange, ToolSearchMetadata, ToolWebMetadata,
    ToolWebResult, TurnStatus, WorkspaceKind, WorkspaceStatus,
};

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_millis(5_000),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir))
        .await
        .expect("storage should open")
}

#[tokio::test]
async fn open_creates_private_database() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let db_path = storage.db_path();
    assert!(db_path.exists(), "database file must be created on open");
    assert_eq!(db_path.extension().and_then(|s| s.to_str()), Some("db"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(db_path)
            .expect("database metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "database must be private on Unix");
    }

    Storage::open(config(dir.path()))
        .await
        .expect("re-opening the same data directory must succeed");
}

#[tokio::test]
async fn schema_has_twelve_tables_and_indexes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let tables = storage
        .read_string_column("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .await
        .expect("table list");
    for table in [
        "command_receipts",
        "events",
        "proj_projects",
        "proj_workspaces",
        "proj_threads",
        "proj_turns",
        "proj_approvals",
        "proj_pull_requests",
        "checkpoints",
        "attachments",
        "auth_tokens",
        "outbox_effects",
    ] {
        assert!(
            tables.iter().any(|name| name == table),
            "missing table {table}"
        );
    }

    let indexes = storage
        .read_string_column("SELECT name FROM sqlite_master WHERE type='index'")
        .await
        .expect("index list");
    for index in [
        "idx_receipts_accepted_at",
        "idx_events_stream",
        "idx_workspaces_project",
        "idx_threads_project",
        "idx_turns_thread",
        "idx_turns_queued",
        "idx_approvals_pending",
        "idx_checkpoints_gc",
        "idx_attachments_sha",
        "idx_outbox_pending",
    ] {
        assert!(
            indexes.iter().any(|name| name == index),
            "missing index {index}"
        );
    }
}

#[tokio::test]
async fn pools_use_wal_foreign_keys_and_bounded_sizes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let journal_modes = storage
        .read_string_column("SELECT * FROM pragma_journal_mode()")
        .await
        .expect("journal mode");
    assert_eq!(journal_modes.first().map(String::as_str), Some("wal"));

    let foreign_keys = storage
        .read_string_column("SELECT * FROM pragma_foreign_keys()")
        .await
        .expect("foreign keys");
    assert_eq!(foreign_keys.first().map(String::as_str), Some("1"));
    assert_eq!(
        storage
            .read_scalar_i64("PRAGMA foreign_keys")
            .await
            .expect("foreign_keys pragma"),
        1
    );
    assert_eq!(
        storage
            .read_scalar_i64("PRAGMA temp_store")
            .await
            .expect("temp_store pragma"),
        2
    );

    assert_eq!(storage.write_pool_max_connections(), 1);
    assert_eq!(storage.read_pool_max_connections(), 4);
}

#[tokio::test]
async fn read_pool_rejects_writes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let err = storage
        .execute_read(
            "INSERT INTO proj_projects (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ('x','x','/x','main',0,0)",
        )
        .await
        .expect_err("read pool must reject writes");
    let text = format!("{err}").to_lowercase();
    assert!(
        text.contains("readonly") || text.contains("read-only"),
        "expected a read-only error, got: {text}"
    );
}

#[tokio::test]
async fn read_pool_query_timeout_aborts_and_releases_snapshot() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut cfg = config(dir.path());
    cfg.read_timeout = Duration::from_millis(200);
    let storage = Storage::open(cfg).await.expect("storage should open");

    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        storage.read_scalar_i64(
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
        ),
    )
    .await;
    assert!(outcome.is_ok(), "the harness timeout itself must not fire");
    assert!(
        outcome.expect("harness deadline").is_err(),
        "a query beyond the read timeout must be aborted"
    );

    assert_eq!(
        storage
            .read_scalar_i64("SELECT 1")
            .await
            .expect("read pool must remain usable after abort"),
        1
    );
}

#[tokio::test]
async fn create_project_provisions_single_main_workspace() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let project = storage
        .create_project("Demo", "/tmp/braid-demo", "main")
        .await
        .expect("project creation");
    let workspaces = storage
        .list_workspaces(&project.project_id)
        .await
        .expect("workspace list");

    assert_eq!(workspaces.len(), 1, "exactly one default workspace");
    let ws = &workspaces[0];
    assert_eq!(ws.project_id, project.project_id);
    assert_eq!(ws.kind, WorkspaceKind::Main);
    assert_eq!(ws.status, WorkspaceStatus::Active);
    assert_eq!(ws.branch_name, "main");
    assert_eq!(ws.worktree_path, "/tmp/braid-demo");
}

#[tokio::test]
async fn maintenance_purges_only_expired_receipts_and_checkpoints() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64;

    storage
        .execute_write(
            "INSERT INTO command_receipts (command_id, accepted_at, result_json) VALUES ('old-receipt', 1000, NULL)",
        )
        .await
        .expect("insert expired receipt");
    storage
        .execute_write(&format!(
            "INSERT INTO command_receipts (command_id, accepted_at, result_json) VALUES ('recent-receipt', {now_ms}, NULL)"
        ))
        .await
        .expect("insert recent receipt");

    let report = storage.maintenance().await.expect("maintenance");
    assert_eq!(report.receipts_purged, 1);
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM command_receipts")
            .await
            .expect("receipt count"),
        1
    );
    let remaining = storage
        .read_string_column("SELECT command_id FROM command_receipts")
        .await
        .expect("remaining receipts");
    assert_eq!(remaining, vec!["recent-receipt".to_string()]);
    assert!(report.checkpoint_ran, "maintenance must run a checkpoint");
    storage
        .wal_checkpoint_passive()
        .await
        .expect("passive checkpoint");
}

#[tokio::test]
async fn maintenance_prunes_only_stale_streaming_noise_of_idle_threads() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    let stale = base - 8 * 24 * 60 * 60 * 1_000;
    let recent = base - 60 * 60 * 1_000;

    insert_project_row(&storage, "stream-project", "Streaming", base).await;
    insert_workspace_row(&storage, "stream-ws", "stream-project", base).await;
    insert_thread_row(
        &storage,
        "idle-thread",
        "stream-project",
        "stream-ws",
        "Idle",
        "idle",
        base,
    )
    .await;
    insert_thread_row(
        &storage,
        "busy-thread",
        "stream-project",
        "stream-ws",
        "Busy",
        "working",
        base,
    )
    .await;

    let events = [
        ("idle-old-delta", "idle-thread", "subagent_delta", stale),
        ("idle-old-progress", "idle-thread", "tool_progress", stale),
        ("idle-old-activity", "idle-thread", "activity", stale),
        ("idle-old-completed", "idle-thread", "turn_completed", stale),
        ("idle-recent-delta", "idle-thread", "subagent_delta", recent),
        ("busy-old-delta", "busy-thread", "subagent_delta", stale),
    ];
    for (event_id, thread_id, event_type, created_at) in events {
        insert_event_row(&storage, event_id, thread_id, event_type, created_at).await;
    }

    let report = storage.maintenance().await.expect("maintenance");
    assert_eq!(
        report.streaming_events_purged, 2,
        "only the stale deltas of the idle thread are collectable"
    );

    let remaining = storage
        .read_string_column("SELECT event_id FROM events ORDER BY event_id")
        .await
        .expect("remaining events");
    assert_eq!(
        remaining,
        vec![
            "busy-old-delta".to_string(),
            "idle-old-activity".to_string(),
            "idle-old-completed".to_string(),
            "idle-recent-delta".to_string(),
        ],
        "recent noise, active threads and non-noise events must survive"
    );
    let watermark = storage
        .read_scalar_i64("SELECT last_event_seq FROM proj_threads WHERE thread_id = 'idle-thread'")
        .await
        .expect("idle thread watermark");
    assert_eq!(watermark, 7, "pruning must not move the resume watermark");
}

#[tokio::test]
async fn host_identity_is_stable_uuid_v7_with_private_file() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("host.json");

    let first = HostIdentity::load_or_create(&path).expect("first identity");
    let second = HostIdentity::load_or_create(&path).expect("second identity");

    assert_eq!(first.host_id, second.host_id, "host id must be stable");
    assert_eq!(first.host_id.len(), 36);
    assert_eq!(
        first.host_id.as_bytes()[14],
        b'7',
        "host id must carry the UUIDv7 version nibble"
    );
    assert!(!first.display_name.is_empty());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("host file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "host identity file must be private");
    }
}

#[tokio::test]
async fn host_identity_replaces_generated_display_names() {
    let dir = tempfile::tempdir().expect("temp dir");
    for generated in ["Braid Host", "Local Host"] {
        let path = dir.path().join(format!("host-{generated}.json"));
        std::fs::write(
            &path,
            format!(
                r#"{{"host_id":"01a22a67-e4cf-70c9-830e-58093a74842e","display_name":"{generated}"}}"#
            ),
        )
        .expect("seed generated identity");

        let loaded = HostIdentity::load_or_create(&path).expect("load generated identity");

        assert_eq!(loaded.host_id, "01a22a67-e4cf-70c9-830e-58093a74842e");
        assert!(!loaded.display_name.is_empty());
        assert_ne!(loaded.display_name, "Local Host");
        assert_ne!(loaded.display_name, "Braid Host");
    }
}

#[tokio::test]
async fn blob_store_round_trips_and_deduplicates() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().to_path_buf());

    let sha = store.put(b"hello braid").await.expect("first put");
    assert_eq!(sha.len(), 64);
    assert!(
        sha.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "sha256 must be lowercase hex"
    );
    assert_eq!(store.get(&sha).await.expect("get"), b"hello braid");
    assert_eq!(
        store.put(b"hello braid").await.expect("dedup put"),
        sha,
        "same bytes must yield the same digest"
    );

    let path = store.path_for(&sha).expect("blob path");
    assert!(path.exists(), "blob file must be present");
    assert_eq!(
        path.file_name().and_then(|s| s.to_str()),
        Some(sha.as_str())
    );
    let copies = std::fs::read_dir(path.parent().expect("blob parent"))
        .expect("blob directory")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy() == sha)
        .count();
    assert_eq!(copies, 1, "same content must not create duplicate files");

    let other = store.put(b"hello braid!").await.expect("different put");
    assert_ne!(other, sha, "different bytes must yield a different digest");
}

#[tokio::test]
async fn blob_store_rejects_invalid_hashes_before_io() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().to_path_buf());

    let short = "a".repeat(63);
    let upper = "A".repeat(64);
    for bad in ["../etc/passwd", "ABC123", short.as_str(), upper.as_str()] {
        let err = store
            .get(bad)
            .await
            .expect_err("invalid hash must be rejected");
        assert!(
            matches!(err, CoreError::InvalidHash),
            "hash {bad} must be InvalidHash"
        );
    }

    let missing = "0".repeat(64);
    let err = store
        .get(&missing)
        .await
        .expect_err("well-formed but absent hash must be NotFound");
    assert!(matches!(err, CoreError::NotFound));
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64
}

fn backdate_blob_mtime(path: &Path, age: Duration) {
    use std::fs::{FileTimes, OpenOptions};

    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open blob for mtime update");
    let modified = SystemTime::now()
        .checked_sub(age)
        .expect("timestamp in range");
    file.set_times(FileTimes::new().set_modified(modified))
        .expect("set blob mtime");
}

#[tokio::test]
async fn device_tokens_are_random_and_stored_only_as_hashes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let first = TokenService::generate_token();
    let second = TokenService::generate_token();
    for token in [&first, &second] {
        assert_eq!(token.len(), 64, "token must be 64 chars");
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "token must be lowercase hex"
        );
    }
    assert_ne!(first, second, "tokens must be independently random");

    let service = TokenService::new(storage.clone());
    let (token, info) = service
        .issue_device_token("Laptop")
        .await
        .expect("issue device token");

    let stored = storage
        .read_string_column("SELECT token_hash FROM auth_tokens")
        .await
        .expect("stored token hashes");
    assert_eq!(stored.len(), 1, "exactly one token record");
    assert_ne!(token, stored[0], "plaintext token must not be persisted");
    assert_eq!(stored[0].len(), 64, "stored hash must be 64 chars");
    assert!(
        stored[0]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "stored hash must be lowercase hex"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM auth_tokens")
            .await
            .expect("token count"),
        1
    );

    let listed = service.list_tokens().await.expect("list tokens");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].device_name, "Laptop");
    assert!(listed[0].revoked_at.is_none(), "new device token is active");

    let verified: AuthContext = service
        .verify(&token)
        .await
        .expect("verify device token")
        .expect("device token must verify");
    assert_eq!(verified.token_id, Some(info.token_id.clone()));
    assert_eq!(verified.device_name, "Laptop");
}

#[tokio::test]
async fn memory_token_verification_is_constant_time_and_not_persisted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let memory = "ab".repeat(32);
    let service = TokenService::with_memory_token(storage.clone(), &memory);

    let verified: AuthContext = service
        .verify(&memory)
        .await
        .expect("verify memory token")
        .expect("memory token must verify");
    assert_eq!(verified.token_id, None, "memory token has no stored id");

    let wrong = "cd".repeat(32);
    assert!(
        service
            .verify(&wrong)
            .await
            .expect("verify wrong token")
            .is_none(),
        "a different token must not verify"
    );
    assert!(
        service
            .verify("short")
            .await
            .expect("verify short token")
            .is_none(),
        "a short token must not verify"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM auth_tokens")
            .await
            .expect("token count"),
        0,
        "memory token must not be persisted"
    );
}

#[tokio::test]
async fn revoked_device_tokens_are_rejected_immediately() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage);
    let (token, info) = service
        .issue_device_token("Phone")
        .await
        .expect("issue device token");

    service.revoke(&info.token_id).await.expect("revoke token");

    assert!(
        service
            .verify(&token)
            .await
            .expect("verify revoked token")
            .is_none(),
        "revoked token must be rejected"
    );
    let listed = service.list_tokens().await.expect("list tokens");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].token_id, info.token_id);
    assert!(
        listed[0].revoked_at.is_some(),
        "revocation timestamp must be set"
    );
}

async fn seed_last_used_at(storage: &Storage, token_id: &str, value: i64) {
    let affected = storage
        .execute_write(&format!(
            "UPDATE auth_tokens SET last_used_at = {value} WHERE token_id = {}",
            sql_text(token_id)
        ))
        .await
        .expect("seed last_used_at");
    assert_eq!(affected, 1, "the issued token must exist");
}

fn listed_last_used_at(tokens: &[AuthTokenInfo], token_id: &str) -> Option<i64> {
    tokens
        .iter()
        .find(|token| token.token_id == token_id)
        .unwrap_or_else(|| panic!("token {token_id} must be listed"))
        .last_used_at
}

#[tokio::test]
async fn invalid_tokens_never_block_on_the_write_pool() {
    // REQ-002 / AC-004
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage.clone());

    let pinned_writer = storage
        .write_pool()
        .begin()
        .await
        .expect("pin the single writer connection");

    let outcome =
        tokio::time::timeout(Duration::from_secs(2), service.verify("not-a-real-token")).await;
    assert!(
        outcome.is_ok(),
        "invalid token verification must not block on the write pool"
    );
    assert!(
        outcome
            .expect("verification harness deadline")
            .expect("verify invalid token")
            .is_none(),
        "invalid token must return Ok(None)"
    );
    drop(pinned_writer);
}

#[tokio::test]
async fn unknown_well_formed_hex_tokens_never_block_on_the_write_pool() {
    // REQ-002 / AC-004
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage.clone());
    let unknown = "0".repeat(64);

    let pinned_writer = storage
        .write_pool()
        .begin()
        .await
        .expect("pin the single writer connection");

    let outcome = tokio::time::timeout(Duration::from_secs(2), service.verify(&unknown)).await;
    assert!(
        outcome.is_ok(),
        "a well-formed unknown token must not block on the write pool"
    );
    assert!(
        outcome
            .expect("verification harness deadline")
            .expect("verify unknown token")
            .is_none(),
        "unknown 64-hex token must return Ok(None)"
    );
    drop(pinned_writer);
}

#[tokio::test]
async fn freshly_used_tokens_skip_redundant_last_used_at_writes() {
    // REQ-002 / AC-004
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage.clone());
    let (token, info) = service
        .issue_device_token("Fresh")
        .await
        .expect("issue device token");
    let seeded = braid_core::now_ms();
    seed_last_used_at(&storage, &info.token_id, seeded).await;
    tokio::time::sleep(Duration::from_millis(20)).await;

    service
        .verify(&token)
        .await
        .expect("verify fresh token")
        .expect("fresh token must verify");

    let listed = service.list_tokens().await.expect("list tokens");
    assert_eq!(
        listed_last_used_at(&listed, &info.token_id),
        Some(seeded),
        "verification inside the throttle window must not advance last_used_at"
    );
}

#[tokio::test]
async fn stale_tokens_refresh_last_used_at_on_verification() {
    // REQ-002 / AC-004
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage.clone());
    let (token, info) = service
        .issue_device_token("Stale")
        .await
        .expect("issue device token");
    let seeded = braid_core::now_ms() - 61_000;
    seed_last_used_at(&storage, &info.token_id, seeded).await;

    service
        .verify(&token)
        .await
        .expect("verify stale token")
        .expect("stale token must verify");

    let listed = service.list_tokens().await.expect("list tokens");
    let refreshed = listed_last_used_at(&listed, &info.token_id);
    assert!(refreshed.is_some(), "verification must record a use time");
    assert!(
        refreshed.expect("refreshed timestamp") > seeded,
        "stale usage must advance last_used_at beyond {seeded}"
    );
}

#[tokio::test]
async fn stale_tokens_verify_when_last_used_at_write_fails() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage.clone());
    let (token, info) = service
        .issue_device_token("ReadOnly")
        .await
        .expect("issue device token");
    let seeded = braid_core::now_ms() - 61_000;
    seed_last_used_at(&storage, &info.token_id, seeded).await;

    // Flip the single writer connection to reject writes, simulating a read-only/locked database.
    let mut conn = storage
        .write_pool()
        .acquire()
        .await
        .expect("acquire writer");
    sqlx::query("PRAGMA query_only = ON")
        .execute(&mut *conn)
        .await
        .expect("enable query_only");
    drop(conn);

    let verified = service
        .verify(&token)
        .await
        .expect("verify stale token despite write failure")
        .expect("valid token must still authenticate");
    assert_eq!(verified.token_id, Some(info.token_id.clone()));
    assert_eq!(verified.device_name, "ReadOnly");

    let listed = service.list_tokens().await.expect("list tokens");
    assert_eq!(
        listed_last_used_at(&listed, &info.token_id),
        Some(seeded),
        "failed last_used_at refresh must leave the stored timestamp untouched"
    );
}

#[tokio::test]
async fn revocation_is_immediate_after_last_used_at_refresh() {
    // REQ-002 / AC-004
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage.clone());
    let (token, info) = service
        .issue_device_token("Revoked")
        .await
        .expect("issue device token");
    seed_last_used_at(&storage, &info.token_id, braid_core::now_ms() - 61_000).await;

    service
        .verify(&token)
        .await
        .expect("verify before revocation")
        .expect("token must verify before revocation");
    service.revoke(&info.token_id).await.expect("revoke token");

    assert!(
        service
            .verify(&token)
            .await
            .expect("verify after revocation")
            .is_none(),
        "revocation must take effect on the very next verification"
    );
}

#[tokio::test]
async fn pairing_codes_are_hashed_single_use_and_expire() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage);
    let path = dir.path().join("pairing_codes.json");
    let pairing = PairingStore::new(path.clone());
    let now = now_ms();

    let code = pairing.mint(now).expect("mint pairing code");
    assert!(!code.is_empty(), "pairing code must not be empty");
    let file = std::fs::read_to_string(&path).expect("pairing file");
    assert!(
        !file.contains(&code),
        "pairing file must not contain the plaintext code"
    );

    let (token, _) = pairing
        .redeem(&code, now + 1_000, "Laptop", &service)
        .await
        .expect("redeem pairing code");
    assert!(
        service
            .verify(&token)
            .await
            .expect("verify redeemed token")
            .is_some(),
        "redeemed token must verify"
    );

    let err = pairing
        .redeem(&code, now + 2_000, "Laptop", &service)
        .await
        .expect_err("reused code must fail");
    assert!(
        matches!(err, CoreError::Unauthorized(_)),
        "reuse must return Unauthorized"
    );

    let expiring = pairing.mint(now).expect("mint expiring code");
    let err = pairing
        .redeem(&expiring, now + 301_000, "Laptop", &service)
        .await
        .expect_err("expired code must fail");
    assert!(
        matches!(err, CoreError::Unauthorized(_)),
        "expiry must return Unauthorized"
    );
}

#[tokio::test]
async fn pairing_codes_are_burned_across_process_instances() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage);
    let path = dir.path().join("pairing_codes.json");
    let first = PairingStore::new(path.clone());
    let second = PairingStore::new(path);
    let now = now_ms();

    let code = first.mint(now).expect("mint via first instance");
    let (token, _) = second
        .redeem(&code, now + 1_000, "Laptop", &service)
        .await
        .expect("redeem via second instance");
    assert!(
        service
            .verify(&token)
            .await
            .expect("verify token")
            .is_some(),
        "cross-instance redemption must issue a valid token"
    );

    let err = first
        .redeem(&code, now + 2_000, "Laptop", &service)
        .await
        .expect_err("burned code must fail");
    assert!(
        matches!(err, CoreError::Unauthorized(_)),
        "burn must be shared across instances"
    );
}

#[tokio::test]
async fn five_invalid_pairing_attempts_trigger_exponential_cooldown() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage);
    let path = dir.path().join("pairing_codes.json");
    let pairing = PairingStore::new(path);
    let now = now_ms();
    let ip = "10.0.0.7";

    for attempt in 0..5 {
        let bogus = format!("{:064x}", attempt + 1);
        let at = now + (attempt as i64) * 1_000;
        pairing
            .redeem_from_ip(&bogus, at, ip, "Laptop", &service)
            .await
            .expect_err("invalid code must fail");
    }

    let valid = pairing.mint(now + 1_000).expect("mint valid code");
    let err = pairing
        .redeem_from_ip(&valid, now + 5_000, ip, "Laptop", &service)
        .await
        .expect_err("sixth attempt must be rate limited");
    assert!(
        matches!(err, CoreError::RateLimited(_)),
        "cooldown must return RateLimited"
    );

    let fresh = pairing.mint(now + 40_000).expect("mint after cooldown");
    let (token, _) = pairing
        .redeem_from_ip(&fresh, now + 41_000, ip, "Laptop", &service)
        .await
        .expect("redeem after cooldown elapsed");
    assert!(
        service
            .verify(&token)
            .await
            .expect("verify token")
            .is_some(),
        "post-cooldown token must verify"
    );
}

#[tokio::test]
async fn pairing_file_is_private_on_unix() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("pairing_codes.json");
    let pairing = PairingStore::new(path.clone());

    pairing.mint(now_ms()).expect("mint pairing code");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("pairing file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "pairing file must be private on Unix");
    }
}

#[tokio::test]
async fn pairing_codes_survive_and_deduplicate_multiple_mints() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let service = TokenService::new(storage);
    let path = dir.path().join("pairing_codes.json");
    let pairing = PairingStore::new(path.clone());
    let now = now_ms();

    let first_code = pairing.mint(now).expect("mint first code");
    let second_code = pairing.mint(now).expect("mint second code");
    assert_ne!(first_code, second_code, "minted codes must be distinct");

    let file = std::fs::read_to_string(&path).expect("pairing file");
    let value: serde_json::Value = serde_json::from_str(&file).expect("pairing JSON");
    let codes = value
        .get("codes")
        .and_then(|codes| codes.as_array())
        .expect("codes array");
    assert_eq!(codes.len(), 2, "both minted codes must be stored");
    for record in codes {
        assert!(
            record.get("code_hash").is_some(),
            "each record must store a hash, not a plaintext code"
        );
    }
    assert!(!file.contains(&first_code));
    assert!(!file.contains(&second_code));

    let (second_token, _) = pairing
        .redeem(&second_code, now + 1_000, "Tablet", &service)
        .await
        .expect("redeem second code first");
    assert!(
        service
            .verify(&second_token)
            .await
            .expect("verify second token")
            .is_some()
    );

    let (first_token, _) = pairing
        .redeem(&first_code, now + 2_000, "Laptop", &service)
        .await
        .expect("redeem first code second");
    assert!(
        service
            .verify(&first_token)
            .await
            .expect("verify first token")
            .is_some()
    );
}

// Test fixtures below insert rows through the public writer so list/get behavior is exercised
// through the Storage API rather than through private decoders. Quotes are escaped as SQL literals;
// the identifiers themselves remain raw when passed to the parameterized read methods.

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

async fn insert_project_row(storage: &Storage, project_id: &str, name: &str, created_at: i64) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ({}, {}, {}, 'main', {created_at}, {created_at})",
            sql_text(project_id),
            sql_text(name),
            sql_text(&format!("/repos/{project_id}")),
        ))
        .await
        .expect("insert project row");
}

async fn insert_workspace_row(
    storage: &Storage,
    workspace_id: &str,
    project_id: &str,
    created_at: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES ({}, {}, 'main', 'active', 'main', {}, {created_at}, {created_at})",
            sql_text(workspace_id),
            sql_text(project_id),
            sql_text(&format!("/repos/{project_id}")),
        ))
        .await
        .expect("insert workspace row");
}

async fn insert_thread_row(
    storage: &Storage,
    thread_id: &str,
    project_id: &str,
    workspace_id: &str,
    title: &str,
    status: &str,
    updated_at: i64,
) {
    let session_id = format!("session-{thread_id}");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, provider_session_id, \
              model, reasoning_effort, permission_mode, interaction_mode, queue_held, last_event_seq, updated_at) \
             VALUES ({}, {}, {}, {}, {}, 'claude', {}, 'claude-sonnet-4', 'high', \
             'supervised', 'plan', 1, 7, {updated_at})",
            sql_text(thread_id),
            sql_text(project_id),
            sql_text(workspace_id),
            sql_text(title),
            sql_text(status),
            sql_text(&session_id),
        ))
        .await
        .expect("insert thread row");
}

async fn insert_event_row(
    storage: &Storage,
    event_id: &str,
    thread_id: &str,
    event_type: &str,
    created_at: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO events (event_id, stream_id, event_type, payload_json, created_at) \
             VALUES ({}, {}, {}, '{{}}', {created_at})",
            sql_text(event_id),
            sql_text(&format!("thread:{thread_id}")),
            sql_text(event_type),
        ))
        .await
        .expect("insert event row");
}

struct StoredOutputs<'a> {
    assistant_message: &'a str,
    reasoning_summary: &'a str,
    assistant_blob_sha256: &'a str,
    checkpoint_id: &'a str,
    tool_calls_json: &'a str,
}

async fn insert_turn_row(
    storage: &Storage,
    turn_id: &str,
    thread_id: &str,
    ordinal: i64,
    status: &str,
    created_at: i64,
    outputs: Option<StoredOutputs<'_>>,
) {
    let mut columns = "turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
                       user_message_json, usage_json, error_code, created_at, finished_at"
        .to_string();
    let mut values = vec![
        sql_text(turn_id),
        sql_text(thread_id),
        ordinal.to_string(),
        sql_text(status),
        "'codex'".to_string(),
        "'gpt-5'".to_string(),
        "'medium'".to_string(),
        sql_text(r#"{"text":"please summarize","attachments":["a.txt"]}"#),
        "NULL".to_string(),
        "NULL".to_string(),
        created_at.to_string(),
        created_at.to_string(),
    ];
    if let Some(outputs) = outputs {
        columns.push_str(
            ", assistant_message, reasoning_summary, assistant_blob_sha256, checkpoint_id, tool_calls_json",
        );
        values.push(sql_text(outputs.assistant_message));
        values.push(sql_text(outputs.reasoning_summary));
        values.push(sql_text(outputs.assistant_blob_sha256));
        values.push(sql_text(outputs.checkpoint_id));
        values.push(sql_text(outputs.tool_calls_json));
    }
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns ({columns}) VALUES ({})",
            values.join(", ")
        ))
        .await
        .expect("insert turn row");
}

#[tokio::test]
async fn completed_turn_outputs_round_trip_through_get_and_list() {
    // REQ-002 / AC-002
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let project_id = "o'brien-output-project";
    let workspace_id = "ws-outputs";
    let thread_id = "thread-outputs";
    let turn_id = "turn-outputs";
    let created = now_ms();

    insert_project_row(&storage, project_id, "Output project", created).await;
    insert_workspace_row(&storage, workspace_id, project_id, created).await;
    insert_thread_row(
        &storage,
        thread_id,
        project_id,
        workspace_id,
        "Output thread",
        "idle",
        created,
    )
    .await;

    let tool_calls = vec![
        ToolCallProgress {
            tool_call_id: "call-read".to_string(),
            name: "read_file".to_string(),
            status: ToolCallStatus::Completed,
            output_preview: Some("line one of the file".to_string()),
            blob_sha256: None,
            ..Default::default()
        },
        ToolCallProgress {
            tool_call_id: "call-test".to_string(),
            name: "run_tests".to_string(),
            status: ToolCallStatus::Completed,
            output_preview: None,
            blob_sha256: Some("d".repeat(64)),
            ..Default::default()
        },
    ];
    let tool_calls_json = serde_json::to_string(&tool_calls).expect("tool calls JSON");
    let blob_sha = "a".repeat(64);
    insert_turn_row(
        &storage,
        turn_id,
        thread_id,
        0,
        "completed",
        created,
        Some(StoredOutputs {
            assistant_message: "The answer survived the reload",
            reasoning_summary: "Checked two files before answering",
            assistant_blob_sha256: &blob_sha,
            checkpoint_id: "checkpoint-outputs-42",
            tool_calls_json: &tool_calls_json,
        }),
    )
    .await;

    let fetched = storage
        .get_turn(turn_id)
        .await
        .expect("get completed turn")
        .expect("completed turn must exist");
    assert_eq!(
        fetched.assistant_message.as_deref(),
        Some("The answer survived the reload")
    );
    assert_eq!(
        fetched.reasoning_summary.as_deref(),
        Some("Checked two files before answering")
    );
    assert_eq!(
        fetched.assistant_blob_sha256.as_deref(),
        Some(blob_sha.as_str())
    );
    assert_eq!(
        fetched.checkpoint_id.as_deref(),
        Some("checkpoint-outputs-42")
    );
    assert_eq!(fetched.tool_calls, tool_calls);

    let listed = storage.list_turns(thread_id).await.expect("list turns");
    assert_eq!(listed.len(), 1, "only this thread's turn is returned");
    assert_eq!(
        listed[0], fetched,
        "list_turns must return the same complete turn as get_turn"
    );
}

#[tokio::test]
async fn legacy_turn_outputs_decode_as_empty_and_migration_survives_reopen() {
    // REQ-002 / AC-002
    let dir = tempfile::tempdir().expect("temp dir");
    let first = open_storage(dir.path()).await;
    let project_id = "legacy-project";
    let workspace_id = "ws-legacy";
    let thread_id = "thread-legacy";
    let turn_id = "turn-legacy";
    let created = now_ms();

    insert_project_row(&first, project_id, "Legacy project", created).await;
    insert_workspace_row(&first, workspace_id, project_id, created).await;
    insert_thread_row(
        &first,
        thread_id,
        project_id,
        workspace_id,
        "Legacy thread",
        "interrupted",
        created,
    )
    .await;
    insert_turn_row(&first, turn_id, thread_id, 0, "interrupted", created, None).await;
    drop(first);

    let second = Storage::open(config(dir.path()))
        .await
        .expect("reopening the same data directory must succeed");
    let applied = second
        .read_scalar_i64("SELECT COUNT(*) FROM _sqlx_migrations WHERE success = 1")
        .await
        .expect("applied migration count");
    assert_eq!(
        applied, 48,
        "all forty-eight migrations must be recorded once"
    );
    let versions = second
        .read_string_column("SELECT version FROM _sqlx_migrations ORDER BY version")
        .await
        .expect("migration versions");
    assert_eq!(
        versions,
        vec![
            "1".to_string(),
            "2".to_string(),
            "3".to_string(),
            "4".to_string(),
            "5".to_string(),
            "6".to_string(),
            "7".to_string(),
            "8".to_string(),
            "9".to_string(),
            "10".to_string(),
            "11".to_string(),
            "12".to_string(),
            "13".to_string(),
            "14".to_string(),
            "15".to_string(),
            "16".to_string(),
            "17".to_string(),
            "18".to_string(),
            "19".to_string(),
            "20".to_string(),
            "21".to_string(),
            "22".to_string(),
            "23".to_string(),
            "24".to_string(),
            "25".to_string(),
            "26".to_string(),
            "27".to_string(),
            "28".to_string(),
            "29".to_string(),
            "30".to_string(),
            "31".to_string(),
            "32".to_string(),
            "33".to_string(),
            "34".to_string(),
            "35".to_string(),
            "36".to_string(),
            "37".to_string(),
            "38".to_string(),
            "39".to_string(),
            "40".to_string(),
            "41".to_string(),
            "42".to_string(),
            "43".to_string(),
            "44".to_string(),
            "45".to_string(),
            "46".to_string(),
            "47".to_string(),
            "48".to_string()
        ],
        "all forty-eight migrations must be recorded once"
    );

    let decoded = second
        .get_turn(turn_id)
        .await
        .expect("get legacy turn")
        .expect("pre-existing row must survive the reopen");
    assert_eq!(decoded.turn_id, turn_id);
    assert_eq!(decoded.user_message.text, "please summarize");
    assert_eq!(decoded.status, TurnStatus::Interrupted);
    assert_eq!(decoded.assistant_message, None);
    assert_eq!(decoded.reasoning_summary, None);
    assert_eq!(decoded.assistant_blob_sha256, None);
    assert_eq!(decoded.checkpoint_id, None);
    assert!(decoded.tool_calls.is_empty());
}

#[tokio::test]
async fn list_queries_return_complete_rows_with_quoted_ids() {
    // REQ-002 / AC-002
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    let project_a = "o'brien-project";
    let project_b = "zeta-project";

    // Two projects share a creation time to exercise the id tiebreaker; the third is newer.
    insert_project_row(&storage, project_b, "Zeta", base).await;
    insert_project_row(&storage, project_a, "O'Brien", base).await;
    insert_project_row(&storage, "alpha-project", "Alpha", base + 5_000).await;

    let projects = storage.list_projects().await.expect("list projects");
    let ids: Vec<&str> = projects
        .iter()
        .map(|project| project.project_id.as_str())
        .collect();
    assert_eq!(ids, vec![project_a, project_b, "alpha-project"]);
    assert_eq!(projects[0].name, "O'Brien");
    assert_eq!(projects[0].root_path, format!("/repos/{project_a}"));
    assert_eq!(projects[0].default_branch, "main");
    assert_eq!(projects[0].created_at, base);
    assert_eq!(projects[0].updated_at, base);

    insert_workspace_row(&storage, "ws-a", project_a, base).await;
    insert_workspace_row(&storage, "ws-b", project_b, base).await;
    let thread_a = "o'brien-thread";
    let thread_b = "zeta-thread";
    insert_thread_row(
        &storage,
        thread_b,
        project_b,
        "ws-b",
        "Zeta thread",
        "working",
        base + 1,
    )
    .await;
    insert_thread_row(
        &storage,
        thread_a,
        project_a,
        "ws-a",
        "O'Brien thread",
        "idle",
        base + 2,
    )
    .await;

    let threads = storage
        .list_threads(project_a)
        .await
        .expect("list project threads");
    assert_eq!(
        threads.len(),
        1,
        "only the quoted project's thread is returned"
    );
    let thread = &threads[0];
    let expected_session = format!("session-{thread_a}");
    assert_eq!(thread.thread_id, thread_a);
    assert_eq!(thread.project_id, project_a);
    assert_eq!(thread.workspace_id, "ws-a");
    assert_eq!(thread.title, "O'Brien thread");
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(thread.provider, "claude");
    assert_eq!(
        thread.provider_session_id.as_deref(),
        Some(expected_session.as_str())
    );
    assert_eq!(thread.model, "claude-sonnet-4");
    assert_eq!(thread.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(thread.permission_mode, PermissionMode::Supervised);
    assert_eq!(thread.interaction_mode, InteractionMode::Plan);
    assert!(thread.queue_held);
    assert_eq!(thread.last_event_seq, 7);
    assert_eq!(thread.updated_at, base + 2);

    let turn_a = "o'brien-turn";
    let turn_b = "zeta-turn";
    let tool_calls_json = serde_json::to_string(&vec![ToolCallProgress {
        tool_call_id: "call-list".to_string(),
        name: "grep".to_string(),
        status: ToolCallStatus::Completed,
        output_preview: Some("matches in three files".to_string()),
        blob_sha256: None,
        ..Default::default()
    }])
    .expect("tool calls JSON");
    let blob_sha = "e".repeat(64);
    insert_turn_row(&storage, turn_b, thread_b, 0, "completed", base + 3, None).await;
    insert_turn_row(
        &storage,
        turn_a,
        thread_a,
        0,
        "completed",
        base + 4,
        Some(StoredOutputs {
            assistant_message: "Quoted ids still return complete turns",
            reasoning_summary: "Parameterized lookup confirmed",
            assistant_blob_sha256: &blob_sha,
            checkpoint_id: "checkpoint-list-7",
            tool_calls_json: &tool_calls_json,
        }),
    )
    .await;

    let turns = storage
        .list_turns(thread_a)
        .await
        .expect("list thread turns");
    assert_eq!(turns.len(), 1, "turns from another thread must not leak");
    let turn = &turns[0];
    assert_eq!(turn.turn_id, turn_a);
    assert_eq!(turn.thread_id, thread_a);
    assert_eq!(turn.ordinal, 0);
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.provider, "codex");
    assert_eq!(turn.model, "gpt-5");
    assert_eq!(turn.reasoning_effort.as_deref(), Some("medium"));
    assert_eq!(turn.user_message.text, "please summarize");
    assert_eq!(turn.user_message.attachments, vec!["a.txt".to_string()]);
    assert_eq!(
        turn.assistant_message.as_deref(),
        Some("Quoted ids still return complete turns")
    );
    assert_eq!(
        turn.reasoning_summary.as_deref(),
        Some("Parameterized lookup confirmed")
    );
    assert_eq!(
        turn.assistant_blob_sha256.as_deref(),
        Some(blob_sha.as_str())
    );
    assert_eq!(turn.checkpoint_id.as_deref(), Some("checkpoint-list-7"));
    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(turn.tool_calls[0].name, "grep");
}

// Expected HostConfig constructors: HostConfig::load_from(&Path) -> Result<HostConfig, CoreError>
// (an absent file yields the documented defaults) and HostConfig::load_default() -> HostConfig
// (built-in defaults with no filesystem access). All file cases use an isolated temp home.

fn isolated_config_path(home: &Path) -> PathBuf {
    home.join(".braid").join("config.toml")
}

fn write_config(home: &Path, contents: &str) {
    let path = isolated_config_path(home);
    std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config dir");
    std::fs::write(&path, contents).expect("write config file");
}

#[test]
fn host_config_falls_back_to_every_documented_default_when_file_is_absent() {
    // REQ-005 / AC-011
    let home = tempfile::tempdir().expect("isolated home");
    let loaded = HostConfig::load_from(&isolated_config_path(home.path()))
        .expect("an absent config file must use defaults");
    let defaults = HostConfig::load_default();

    assert_eq!(loaded.display_name, None);
    assert!(loaded.allowed_origins.is_empty());
    assert_eq!(loaded.outbox_poll_interval_ms, 1000);
    assert_eq!(loaded.maintenance_interval_secs, 300);
    assert_eq!(loaded.watchdog_streaming_timeout_secs, 120);
    assert_eq!(loaded.watchdog_reasoning_timeout_secs, 300);
    assert_eq!(loaded.watchdog_tool_timeout_secs, 600);
    assert_eq!(loaded.background_wait_timeout_secs, 3600);
    assert_eq!(loaded.idle_process_reap_secs, 60);

    assert_eq!(defaults.display_name, None);
    assert!(defaults.allowed_origins.is_empty());
    assert_eq!(defaults.outbox_poll_interval_ms, 1000);
    assert_eq!(defaults.maintenance_interval_secs, 300);
    assert_eq!(defaults.watchdog_streaming_timeout_secs, 120);
    assert_eq!(defaults.watchdog_reasoning_timeout_secs, 300);
    assert_eq!(defaults.watchdog_tool_timeout_secs, 600);
    assert_eq!(defaults.background_wait_timeout_secs, 3600);
    assert_eq!(defaults.idle_process_reap_secs, 60);
}

#[test]
fn host_config_file_overrides_display_name_origins_and_all_intervals() {
    // REQ-005 / AC-011
    let home = tempfile::tempdir().expect("isolated home");
    write_config(
        home.path(),
        r#"
display_name = "hardening-host"
allowed_origins = ["http://localhost:5173", "https://app.example.test"]
outbox_poll_interval_ms = 250
maintenance_interval_secs = 45
watchdog_streaming_timeout_secs = 31
watchdog_reasoning_timeout_secs = 62
watchdog_tool_timeout_secs = 93
background_wait_timeout_secs = 144
idle_process_reap_secs = 17
"#,
    );

    let loaded = HostConfig::load_from(&isolated_config_path(home.path()))
        .expect("a fully specified config must load");
    assert_eq!(loaded.display_name.as_deref(), Some("hardening-host"));
    assert_eq!(
        loaded.allowed_origins,
        vec![
            "http://localhost:5173".to_string(),
            "https://app.example.test".to_string(),
        ]
    );
    assert_eq!(loaded.outbox_poll_interval_ms, 250);
    assert_eq!(loaded.maintenance_interval_secs, 45);
    assert_eq!(loaded.watchdog_streaming_timeout_secs, 31);
    assert_eq!(loaded.watchdog_reasoning_timeout_secs, 62);
    assert_eq!(loaded.watchdog_tool_timeout_secs, 93);
    assert_eq!(loaded.background_wait_timeout_secs, 144);
    assert_eq!(loaded.idle_process_reap_secs, 17);
}

#[test]
fn malformed_or_wrong_typed_host_config_fails_closed() {
    // REQ-005 / AC-011
    for contents in [
        "display_name = \"unterminated\n",
        "outbox_poll_interval_ms = \"1000\"\n",
        "allowed_origins = 42\n",
    ] {
        let home = tempfile::tempdir().expect("isolated home");
        write_config(home.path(), contents);
        let error = HostConfig::load_from(&isolated_config_path(home.path()))
            .expect_err("invalid config must fail closed");
        assert!(
            !error.to_string().is_empty(),
            "the failure must include a readable reason"
        );
    }
}

#[test]
fn every_zero_interval_fails_closed() {
    // REQ-005 / AC-011
    for field in [
        "outbox_poll_interval_ms",
        "maintenance_interval_secs",
        "watchdog_streaming_timeout_secs",
        "watchdog_reasoning_timeout_secs",
        "watchdog_tool_timeout_secs",
        "background_wait_timeout_secs",
        "idle_process_reap_secs",
    ] {
        let home = tempfile::tempdir().expect("isolated home");
        write_config(home.path(), &format!("{field} = 0\n"));
        let error = HostConfig::load_from(&isolated_config_path(home.path()))
            .err()
            .unwrap_or_else(|| panic!("{field} = 0 must fail closed"));
        assert!(
            !error.to_string().is_empty(),
            "{field} must report a clear error"
        );
    }
}

// Phase 2 persistence and configuration boundaries appended below. Existing tests above stay intact.

use braid_core::storage::ActionApprovalRecord;
use braid_protocol::domain::{ActionApprovalStatus, CheckpointKind};

async fn columns_of(storage: &Storage, table: &str) -> Vec<String> {
    storage
        .read_string_column(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .await
        .expect("table columns")
}

async fn seed_checkpoint(
    storage: &Storage,
    checkpoint_id: &str,
    thread_id: &str,
    turn_id: &str,
    kind: &str,
    ordinal: Option<i64>,
    created_at: i64,
) {
    let ordinal = ordinal
        .map(|value| value.to_string())
        .unwrap_or_else(|| "NULL".to_string());
    storage
        .execute_write(&format!(
            "INSERT INTO checkpoints \
             (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, skipped_files_json, \
              captured_max_turn_ordinal, created_at) \
             VALUES ({}, {}, {}, {}, 'refs/braid/checkpoints/seed', 'seedsha', '[]', {ordinal}, {created_at})",
            sql_text(checkpoint_id),
            sql_text(thread_id),
            sql_text(turn_id),
            sql_text(kind),
        ))
        .await
        .expect("seed checkpoint row");
}

// REQ-001 / AC-002, REQ-005 / AC-011
#[test]
fn host_config_defaults_worktree_root_and_phase2_quotas() {
    let home = tempfile::tempdir().expect("isolated home");
    let loaded = HostConfig::load_from(&isolated_config_path(home.path()))
        .expect("an absent config must use defaults");

    let root = &loaded.worktrees_directory;
    assert!(root.is_absolute(), "worktree root must be absolute");
    assert!(
        root.parent().is_some(),
        "worktree root must not be a filesystem root"
    );
    assert_eq!(
        root.file_name().and_then(|value| value.to_str()),
        Some("worktrees")
    );
    assert!(loaded.previous_worktrees_directories.is_empty());
    assert_eq!(loaded.checkpoint_max_file_bytes, 10 * 1024 * 1024);
    assert_eq!(loaded.checkpoint_max_untracked, 5_000);
    assert_eq!(loaded.checkpoint_max_count, 50);
    assert_eq!(loaded.checkpoint_max_age_days, 7);
    assert_eq!(loaded.max_watchers, 16);
    assert_eq!(loaded.max_pty_sessions, 16);
    assert_eq!(loaded.max_attachment_bytes, 10 * 1024 * 1024);
}

// REQ-001 / AC-002
#[test]
fn root_or_relative_worktree_paths_fail_closed() {
    for contents in [
        "worktrees_directory = \"/\"\n",
        "worktrees_directory = \"relative/worktrees\"\n",
        "previous_worktrees_directories = [\"/\"]\n",
        "previous_worktrees_directories = [\"old/worktrees\"]\n",
        "previous_worktrees_directories = [\"/tmp/ok\", \"relative\"]\n",
    ] {
        let home = tempfile::tempdir().expect("isolated home");
        write_config(home.path(), contents);
        let error = HostConfig::load_from(&isolated_config_path(home.path()))
            .expect_err("an unsafe worktree root must fail closed");
        assert!(
            !error.to_string().is_empty(),
            "unsafe path must report a reason"
        );
    }
}

// REQ-002 / AC-004, REQ-005 / AC-011
#[test]
fn zero_phase2_quotas_and_wrong_types_fail_but_unknown_keys_are_ignored() {
    for key in [
        "checkpoint_max_file_bytes",
        "checkpoint_max_untracked",
        "checkpoint_max_count",
        "checkpoint_max_age_days",
        "max_watchers",
        "max_pty_sessions",
        "max_attachment_bytes",
    ] {
        let home = tempfile::tempdir().expect("isolated home");
        write_config(home.path(), &format!("{key} = 0\n"));
        HostConfig::load_from(&isolated_config_path(home.path()))
            .expect_err(&format!("{key} = 0 must fail closed"));
    }
    for contents in [
        "max_watchers = \"sixteen\"\n",
        "max_attachment_bytes = true\n",
        "previous_worktrees_directories = 7\n",
    ] {
        let home = tempfile::tempdir().expect("isolated home");
        write_config(home.path(), contents);
        HostConfig::load_from(&isolated_config_path(home.path()))
            .expect_err("a wrong value type must fail closed");
    }
    let home = tempfile::tempdir().expect("isolated home");
    write_config(home.path(), "brand_new_future_key = 42\nmax_watchers = 4\n");
    let loaded = HostConfig::load_from(&isolated_config_path(home.path()))
        .expect("unknown keys must stay ignored");
    assert_eq!(loaded.max_watchers, 4);
}

// REQ-001 / AC-001, REQ-002 / AC-003, REQ-008
#[tokio::test]
async fn migration_0003_adds_all_phase2_schema_objects() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    for (table, expected) in [
        ("proj_projects", "auto_worktree"),
        ("proj_workspaces", "base_branch"),
        ("proj_turns", "rolled_back_at"),
        ("proj_turns", "rolled_back_by_checkpoint_id"),
        ("proj_turns", "first_token_at"),
        ("checkpoints", "kind"),
        ("checkpoints", "captured_max_turn_ordinal"),
    ] {
        assert!(
            columns_of(&storage, table)
                .await
                .contains(&expected.to_string()),
            "{table} must expose {expected}"
        );
    }
    let tables = storage
        .read_string_column("SELECT name FROM sqlite_master WHERE type='table'")
        .await
        .expect("table list");
    assert!(tables.iter().any(|name| name == "proj_action_approvals"));
    assert!(
        tables.iter().any(|name| name == "proj_background_tasks"),
        "the background task table must exist"
    );
    assert!(
        columns_of(&storage, "proj_turns")
            .await
            .contains(&"items_json".to_string()),
        "proj_turns must expose items_json"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM _sqlx_migrations WHERE success = 1")
            .await
            .expect("migration count"),
        48,
        "all forty-eight migrations must be recorded"
    );
}

// REQ-001 / AC-001
#[tokio::test]
async fn project_auto_worktree_defaults_false_and_updates_survive_reopen() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let project = storage
        .create_project("Auto", "/tmp/braid-auto", "main")
        .await
        .expect("create project");
    assert_eq!(
        project.auto_worktree,
        Some(false),
        "new projects stay on main"
    );

    let updated = storage
        .set_project_auto_worktree(&project.project_id, true)
        .await
        .expect("update auto_worktree");
    assert_eq!(updated.auto_worktree, Some(true));
    drop(storage);

    let reopened = Storage::open(config(dir.path())).await.expect("reopen");
    let projects = reopened.list_projects().await.expect("list projects");
    assert_eq!(
        projects[0].auto_worktree,
        Some(true),
        "the update must persist"
    );
}

// REQ-001 / AC-001
#[tokio::test]
async fn workspace_base_branch_persists_survive_reopen() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let project = storage
        .create_project("Branch", "/tmp/braid-branch", "main")
        .await
        .expect("create project");
    let workspace = &storage
        .list_workspaces(&project.project_id)
        .await
        .expect("list workspaces")[0];
    assert_eq!(workspace.base_branch, None);

    let updated = storage
        .set_workspace_base_branch(&workspace.workspace_id, "develop")
        .await
        .expect("set base branch");
    assert_eq!(updated.base_branch.as_deref(), Some("develop"));
    drop(storage);

    let reopened = Storage::open(config(dir.path())).await.expect("reopen");
    let workspaces = reopened
        .list_workspaces(&project.project_id)
        .await
        .expect("list workspaces");
    assert_eq!(workspaces[0].base_branch.as_deref(), Some("develop"));
}

// REQ-003 / AC-005
#[tokio::test]
async fn turn_rollback_markers_persist() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "rb-project", "Rollback", base).await;
    insert_workspace_row(&storage, "rb-ws", "rb-project", base).await;
    insert_thread_row(
        &storage,
        "rb-thread",
        "rb-project",
        "rb-ws",
        "RB",
        "idle",
        base,
    )
    .await;
    insert_turn_row(&storage, "rb-turn", "rb-thread", 0, "completed", base, None).await;

    assert_eq!(
        storage
            .get_turn("rb-turn")
            .await
            .unwrap()
            .unwrap()
            .rolled_back_at,
        None
    );
    let marker = storage
        .mark_turn_rolled_back("rb-turn", base + 99, "cp-pre-1")
        .await
        .expect("mark rolled back");
    assert_eq!(marker.rolled_back_at, Some(base + 99));
    assert_eq!(
        marker.rolled_back_by_checkpoint_id.as_deref(),
        Some("cp-pre-1")
    );

    let listed = storage.list_turns("rb-thread").await.expect("list turns");
    assert_eq!(listed[0].rolled_back_at, Some(base + 99));
    assert_eq!(
        listed[0].rolled_back_by_checkpoint_id.as_deref(),
        Some("cp-pre-1")
    );
}

// REQ-002 / AC-003, AC-004
#[tokio::test]
async fn checkpoint_kind_and_captured_ordinal_persist() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "cp-project", "Checkpoints", base).await;
    insert_workspace_row(&storage, "cp-ws", "cp-project", base).await;
    insert_thread_row(
        &storage,
        "cp-thread",
        "cp-project",
        "cp-ws",
        "CP",
        "idle",
        base,
    )
    .await;
    seed_checkpoint(
        &storage,
        "cp-turn",
        "cp-thread",
        "cp-turn-1",
        "turn",
        None,
        base,
    )
    .await;
    seed_checkpoint(
        &storage,
        "cp-pre",
        "cp-thread",
        "cp-turn-1",
        "pre_rollback",
        Some(7),
        base,
    )
    .await;

    let turn = storage
        .get_checkpoint("cp-turn")
        .await
        .expect("get turn checkpoint")
        .expect("exists");
    assert_eq!(turn.kind, CheckpointKind::Turn);
    assert_eq!(turn.captured_max_turn_ordinal, None);
    let pre = storage
        .get_checkpoint("cp-pre")
        .await
        .expect("get pre-rollback")
        .expect("exists");
    assert_eq!(pre.kind, CheckpointKind::PreRollback);
    assert_eq!(pre.captured_max_turn_ordinal, Some(7));
    assert_eq!(pre.thread_id, "cp-thread");
}

// REQ-005 / AC-009
#[tokio::test]
async fn action_approvals_round_trip_and_are_pending_strictly_per_workspace() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "ap-project", "Approvals", base).await;
    insert_workspace_row(&storage, "ap-ws-a", "ap-project", base).await;
    insert_workspace_row(&storage, "ap-ws-b", "ap-project", base).await;

    let pending = ActionApprovalRecord {
        approval_id: "ap-1".to_string(),
        project_id: "ap-project".to_string(),
        workspace_id: "ap-ws-a".to_string(),
        thread_id: None,
        action_id: "build".to_string(),
        canonical_commands_json: r#"[{"command":"cargo","args":["build"]}]"#.to_string(),
        command_sha256: "a".repeat(64),
        status: ActionApprovalStatus::Pending,
        outcome: None,
        created_at: base,
        resolved_at: None,
    };
    storage
        .insert_action_approval(&pending)
        .await
        .expect("insert approval");
    let got = storage
        .get_action_approval("ap-1")
        .await
        .expect("get approval")
        .expect("approval exists");
    assert_eq!(got.project_id, "ap-project");
    assert_eq!(got.workspace_id, "ap-ws-a");
    assert_eq!(got.thread_id, None);
    assert_eq!(got.action_id, "build");
    assert_eq!(
        got.canonical_commands_json.as_str(),
        pending.canonical_commands_json.as_str()
    );
    assert_eq!(got.command_sha256, "a".repeat(64));
    assert_eq!(got.status, ActionApprovalStatus::Pending);

    let mut other = pending.clone();
    other.approval_id = "ap-2".to_string();
    other.created_at = base + 1;
    storage
        .insert_action_approval(&other)
        .await
        .expect("second approval");
    let mut foreign = other.clone();
    foreign.approval_id = "ap-3".to_string();
    foreign.workspace_id = "ap-ws-b".to_string();
    storage
        .insert_action_approval(&foreign)
        .await
        .expect("foreign approval");
    let mut resolved = other.clone();
    resolved.approval_id = "ap-4".to_string();
    resolved.status = ActionApprovalStatus::AllowedOnce;
    storage
        .insert_action_approval(&resolved)
        .await
        .expect("resolved approval");

    let ids = |rows: Vec<ActionApprovalRecord>| -> Vec<String> {
        rows.iter().map(|row| row.approval_id.clone()).collect()
    };
    let mut ws_a = ids(storage
        .list_pending_action_approvals("ap-ws-a")
        .await
        .expect("list ws-a"));
    ws_a.sort();
    assert_eq!(ws_a, vec!["ap-1".to_string(), "ap-2".to_string()]);
    assert!(
        !ws_a.contains(&"ap-4".to_string()),
        "resolved approvals are not pending"
    );

    let mut cancelled = storage
        .cancel_pending_action_approvals("ap-ws-a")
        .await
        .expect("bulk cancel");
    cancelled.sort();
    assert_eq!(cancelled, vec!["ap-1".to_string(), "ap-2".to_string()]);
    assert!(
        storage
            .list_pending_action_approvals("ap-ws-a")
            .await
            .expect("list after cancel")
            .is_empty()
    );
    assert_eq!(
        storage
            .get_action_approval("ap-1")
            .await
            .unwrap()
            .unwrap()
            .status,
        ActionApprovalStatus::Cancelled
    );
    assert_eq!(
        ids(storage
            .list_pending_action_approvals("ap-ws-b")
            .await
            .expect("list ws-b")),
        vec!["ap-3".to_string()],
        "bulk cancel must be strictly scoped to one workspace"
    );
}

// REQ-008
#[tokio::test]
async fn attachments_insert_list_fetch_and_sha_deduplicate() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "at-project", "Attachments", base).await;
    insert_workspace_row(&storage, "at-ws", "at-project", base).await;
    insert_thread_row(
        &storage,
        "at-thread",
        "at-project",
        "at-ws",
        "AT",
        "idle",
        base,
    )
    .await;

    let sha = storage
        .blob_store()
        .put(b"identical screenshot bytes")
        .await
        .expect("put");
    assert_eq!(
        storage
            .blob_store()
            .put(b"identical screenshot bytes")
            .await
            .expect("dedup put"),
        sha,
        "identical bytes must reuse one blob"
    );
    let file_count = std::fs::read_dir(
        storage
            .blob_store()
            .path_for(&sha)
            .expect("blob path")
            .parent()
            .expect("blob parent"),
    )
    .expect("blob dir")
    .filter_map(Result::ok)
    .filter(|entry| entry.file_name().to_string_lossy() == sha)
    .count();
    assert_eq!(file_count, 1, "one blob file per digest");

    for (id, filename) in [("at-1", "shot.png"), ("at-2", "shot-copy.png")] {
        storage
            .insert_attachment(id, Some("at-thread"), &sha, filename, "image/png", 26, base)
            .await
            .expect("insert attachment");
    }
    let listed = storage
        .list_attachments("at-thread")
        .await
        .expect("list attachments");
    assert_eq!(listed.len(), 2);
    let got = storage
        .get_attachment("at-1")
        .await
        .expect("get")
        .expect("exists");
    assert_eq!(got.attachment_id, "at-1");
    assert_eq!(got.thread_id.as_deref(), Some("at-thread"));
    assert_eq!(got.sha256, sha);
    assert_eq!(got.filename, "shot.png");
    assert_eq!(got.mime_type, "image/png");
    assert_eq!(got.size_bytes, 26);
}

// REQ-008
#[tokio::test]
async fn maintenance_prunes_orphan_attachments_and_only_unreferenced_blobs() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    let old = base - 25 * 60 * 60 * 1_000;
    insert_project_row(&storage, "m-project", "Maintenance", base).await;
    insert_workspace_row(&storage, "m-ws", "m-project", base).await;
    insert_thread_row(&storage, "m-thread", "m-project", "m-ws", "M", "idle", base).await;

    let keep_sha = storage
        .blob_store()
        .put(b"kept by an attachment")
        .await
        .expect("put keep");
    let null_sha = storage
        .blob_store()
        .put(b"owned by a null-thread row")
        .await
        .expect("put null");
    let old_sha = storage
        .blob_store()
        .put(b"owned by an old unreferenced row")
        .await
        .expect("put old");
    let turn_sha = storage
        .blob_store()
        .put(b"kept by a turn")
        .await
        .expect("put turn blob");
    let free_sha = storage
        .blob_store()
        .put(b"no references at all")
        .await
        .expect("put free");
    for sha in [&null_sha, &old_sha, &free_sha] {
        backdate_blob_mtime(
            &storage.blob_store().path_for(sha).expect("blob path"),
            Duration::from_secs(60 * 60),
        );
    }

    storage
        .insert_attachment(
            "m-keep",
            Some("m-thread"),
            &keep_sha,
            "keep.png",
            "image/png",
            21,
            base,
        )
        .await
        .expect("keep");
    storage
        .insert_attachment(
            "m-null",
            None,
            &null_sha,
            "orphan.png",
            "image/png",
            26,
            base,
        )
        .await
        .expect("null");
    storage
        .insert_attachment(
            "m-old-free",
            Some("m-thread"),
            &old_sha,
            "old.png",
            "image/png",
            31,
            old,
        )
        .await
        .expect("old free");
    storage
        .insert_attachment(
            "m-old-ref",
            Some("m-thread"),
            &keep_sha,
            "old-ref.png",
            "image/png",
            8,
            old,
        )
        .await
        .expect("old referenced");

    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
          assistant_blob_sha256, created_at) \
         VALUES ('m-turn', 'm-thread', 0, 'completed', 'codex', 'gpt-5', {}, {}, {base})",
            sql_text(r#"{"text":"see m-old-ref","attachments":["m-old-ref"]}"#),
            sql_text(&turn_sha),
        ))
        .await
        .expect("seed referencing turn");

    let report = storage.maintenance().await.expect("maintenance");
    assert_eq!(
        report.attachments_purged, 2,
        "null-thread and stale unreferenced rows only"
    );
    assert_eq!(
        report.blobs_purged, 3,
        "null, old-free and fully unreferenced blobs only"
    );

    assert!(storage.get_attachment("m-keep").await.unwrap().is_some());
    assert!(storage.get_attachment("m-old-ref").await.unwrap().is_some());
    assert!(storage.get_attachment("m-null").await.unwrap().is_none());
    assert!(
        storage
            .get_attachment("m-old-free")
            .await
            .unwrap()
            .is_none()
    );
    for sha in [&keep_sha, &turn_sha] {
        assert!(
            storage.blob_store().path_for(sha).expect("path").exists(),
            "referenced blob {sha} must remain"
        );
    }
    for sha in [&null_sha, &old_sha, &free_sha] {
        assert!(
            !storage.blob_store().path_for(sha).expect("path").exists(),
            "unreferenced blob {sha} must be deleted"
        );
    }
}

// REQ-008: a blob referenced only by a persisted tool call survives maintenance.
#[tokio::test]
async fn maintenance_keeps_blob_referenced_only_by_tool_calls_json() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "tc-project", "Tool Calls", base).await;
    insert_workspace_row(&storage, "tc-ws", "tc-project", base).await;
    insert_thread_row(
        &storage,
        "tc-thread",
        "tc-project",
        "tc-ws",
        "TC",
        "idle",
        base,
    )
    .await;

    let tool_sha = storage
        .blob_store()
        .put(b"oversized tool output")
        .await
        .expect("tool blob");
    let assistant_sha = storage
        .blob_store()
        .put(b"assistant answer")
        .await
        .expect("assistant blob");
    let unreferenced_sha = storage
        .blob_store()
        .put(b"nobody references this")
        .await
        .expect("unreferenced blob");
    backdate_blob_mtime(
        &storage
            .blob_store()
            .path_for(&unreferenced_sha)
            .expect("blob path"),
        Duration::from_secs(60 * 60),
    );
    let tool_calls = serde_json::to_string(&vec![ToolCallProgress {
        tool_call_id: "call-1".to_owned(),
        name: "grep".to_owned(),
        status: ToolCallStatus::Completed,
        output_preview: None,
        blob_sha256: Some(tool_sha.clone()),
        ..Default::default()
    }])
    .expect("tool calls json");

    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              assistant_blob_sha256, tool_calls_json, created_at) \
             VALUES ('tc-turn', 'tc-thread', 0, 'completed', 'codex', 'gpt-5', {}, {}, {}, {base})",
            sql_text(r#"{"text":"see tool output","attachments":[]}"#),
            sql_text(&assistant_sha),
            sql_text(&tool_calls),
        ))
        .await
        .expect("seed turn with tool blob");

    let report = storage.maintenance().await.expect("maintenance");
    assert_eq!(
        report.blobs_purged, 1,
        "only the truly unreferenced blob is purged"
    );
    for sha in [&tool_sha, &assistant_sha] {
        assert!(
            storage.blob_store().path_for(sha).expect("path").exists(),
            "referenced blob {sha} must survive"
        );
    }
    assert!(
        !storage
            .blob_store()
            .path_for(&unreferenced_sha)
            .expect("path")
            .exists(),
        "the unreferenced blob must be removed"
    );
}

// REQ-002 / AC-004
#[tokio::test]
async fn checkpoint_gc_prunes_only_old_low_rank_turns_and_stale_pre_rollbacks() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = braid_core::now_ms();
    let day = 86_400_000i64;
    insert_project_row(&storage, "gc-project", "GC", base).await;
    insert_workspace_row(&storage, "gc-ws", "gc-project", base).await;
    insert_thread_row(
        &storage,
        "gc-thread",
        "gc-project",
        "gc-ws",
        "GC",
        "idle",
        base,
    )
    .await;
    insert_thread_row(
        &storage,
        "gc-active",
        "gc-project",
        "gc-ws",
        "Active",
        "working",
        base,
    )
    .await;
    insert_turn_row(&storage, "gc-turn", "gc-thread", 0, "completed", base, None).await;
    insert_turn_row(
        &storage,
        "gc-active-turn",
        "gc-active",
        0,
        "running",
        base,
        None,
    )
    .await;

    for i in 1..=55i64 {
        let created = match i {
            1 => base - 9 * day,
            2 => base - 8 * day,
            3 => base - 8 * day + 1,
            4 => base - 1_000,
            5 => base - 500,
            _ => base + i,
        };
        seed_checkpoint(
            &storage,
            &format!("cp-t-{i:02}"),
            "gc-thread",
            "gc-turn",
            "turn",
            None,
            created,
        )
        .await;
    }
    seed_checkpoint(
        &storage,
        "cp-pb-old",
        "gc-thread",
        "gc-turn",
        "pre_rollback",
        Some(3),
        base,
    )
    .await;
    seed_checkpoint(
        &storage,
        "cp-pb-new",
        "gc-thread",
        "gc-turn",
        "pre_rollback",
        Some(3),
        base,
    )
    .await;
    seed_checkpoint(
        &storage,
        "cp-active-old",
        "gc-active",
        "gc-active-turn",
        "turn",
        None,
        base - 9 * day,
    )
    .await;
    storage
        .execute_write("UPDATE proj_turns SET checkpoint_id = 'cp-t-01' WHERE turn_id = 'gc-turn'")
        .await
        .expect("link checkpoint");

    let mut pruned = storage
        .prune_checkpoints(50, 7)
        .await
        .expect("gc checkpoints");
    pruned.sort();
    assert_eq!(
        pruned,
        vec![
            "cp-pb-old".to_string(),
            "cp-t-01".to_string(),
            "cp-t-02".to_string(),
            "cp-t-03".to_string()
        ],
        "only rank > 50 AND age >= 7d turns plus the stale pre_rollback are pruned"
    );
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM checkpoints WHERE thread_id = 'gc-thread' AND kind = 'turn'"
            )
            .await
            .expect("remaining turns"),
        52
    );
    assert_eq!(
        storage.read_scalar_i64("SELECT COUNT(*) FROM checkpoints WHERE thread_id = 'gc-thread' AND kind = 'pre_rollback'").await.expect("remaining pre-rollback"),
        1,
        "the latest pre_rollback by rowid must be retained"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM checkpoints WHERE thread_id = 'gc-active'")
            .await
            .expect("active thread checkpoints"),
        1,
        "a thread with an active turn must be skipped"
    );
    assert_eq!(
        storage
            .get_turn("gc-turn")
            .await
            .unwrap()
            .unwrap()
            .checkpoint_id,
        None,
        "pruning must null the referencing turn's checkpoint_id"
    );
}

// REQ-006 / AC-002: direct project lookup returns the exact stored row and an absent id returns None.
#[tokio::test]
async fn get_project_returns_the_stored_row_or_none() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "lookup-project", "Lookup", base).await;
    insert_project_row(&storage, "other-project", "Other", base + 10).await;

    let found = storage
        .get_project("lookup-project")
        .await
        .expect("get project")
        .expect("stored project must be returned");
    assert_eq!(found.project_id, "lookup-project");
    assert_eq!(found.name, "Lookup");
    assert_eq!(found.root_path, "/repos/lookup-project");
    assert_eq!(found.default_branch, "main");
    assert_eq!(found.created_at, base);
    assert_eq!(found.updated_at, base);

    assert!(
        storage
            .get_project("missing-project")
            .await
            .expect("missing project lookup")
            .is_none(),
        "an unknown project id must return None"
    );
}

// REQ-006 / AC-002: workspace-scoped thread ids are exact, stable and never leak a sibling workspace.
#[tokio::test]
async fn list_thread_ids_by_workspace_is_exact_and_stable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "bridge-project", "Bridge", base).await;
    insert_workspace_row(&storage, "bridge-ws-a", "bridge-project", base).await;
    insert_workspace_row(&storage, "bridge-ws-b", "bridge-project", base).await;
    insert_workspace_row(&storage, "bridge-ws-empty", "bridge-project", base).await;

    insert_thread_row(
        &storage,
        "bridge-thread-z",
        "bridge-project",
        "bridge-ws-a",
        "Z",
        "idle",
        base + 1,
    )
    .await;
    insert_thread_row(
        &storage,
        "bridge-thread-a",
        "bridge-project",
        "bridge-ws-a",
        "A",
        "working",
        base + 3,
    )
    .await;
    insert_thread_row(
        &storage,
        "bridge-thread-other",
        "bridge-project",
        "bridge-ws-b",
        "Other",
        "idle",
        base + 2,
    )
    .await;

    let ids = storage
        .list_thread_ids_by_workspace("bridge-ws-a")
        .await
        .expect("list workspace thread ids");
    let expected: Vec<String> = storage
        .list_threads("bridge-project")
        .await
        .expect("list project threads")
        .into_iter()
        .filter(|thread| thread.workspace_id == "bridge-ws-a")
        .map(|thread| thread.thread_id)
        .collect();
    assert_eq!(
        ids, expected,
        "ids and order must match the durable thread list"
    );
    assert_eq!(
        ids,
        vec!["bridge-thread-a".to_string(), "bridge-thread-z".to_string()],
        "exactly the two bound ids are returned"
    );
    assert_eq!(
        storage
            .list_thread_ids_by_workspace("bridge-ws-a")
            .await
            .expect("repeat list"),
        ids,
        "ordering must be deterministic across calls"
    );
    assert_eq!(
        storage
            .list_thread_ids_by_workspace("bridge-ws-b")
            .await
            .expect("sibling workspace"),
        vec!["bridge-thread-other".to_string()],
        "a sibling workspace's threads must not leak"
    );
    assert!(
        storage
            .list_thread_ids_by_workspace("bridge-ws-empty")
            .await
            .expect("empty workspace")
            .is_empty(),
        "a workspace without threads returns an empty list"
    );
}

// REQ-009 / AC-018: shared redaction and bounded diagnostics export.
use braid_core::diagnostics;
use braid_core::redaction::redact;
use braid_protocol::host::{HostDescriptor, HostKind};
use braid_protocol::http::DiagnosticsBundle;

#[test]
fn redaction_masks_credentials_and_preserves_wire_identifiers() {
    let hex_secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let opaque_secret = "AbCdEf0123456789AbCdEf0123456789AbCdEf01";
    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let input = format!(
        "opaque {opaque_secret}\n\
         token={hex_secret}\n\
         Authorization: Bearer {opaque_secret}\n\
         Cookie: braid_session={hex_secret}\n\
         Basic {opaque_secret}\n\
         auth.{opaque_secret}\n\
         server password {opaque_secret}\n\
         wire {uuid} braid.v1\n\
         final line\n"
    );

    let redacted = redact(&input);
    assert!(redacted.contains("[redacted]"), "secrets are masked");
    assert!(!redacted.contains(hex_secret), "64-hex token is masked");
    assert!(
        !redacted.contains(opaque_secret),
        "base64url token is masked"
    );
    for label in [
        "Authorization: Bearer",
        "Cookie: braid_session=",
        "Basic",
        "auth.",
        "server password",
    ] {
        assert!(redacted.contains(label), "label {label} survives redaction");
    }
    assert!(redacted.contains(uuid), "standard UUID stays readable");
    assert!(redacted.contains("braid.v1"), "subprotocol stays readable");
    assert_eq!(
        redacted.lines().count(),
        input.lines().count(),
        "line breaks survive redaction"
    );
    assert!(redacted.lines().any(|line| line == "final line"));
}

#[tokio::test]
async fn diagnostics_collect_returns_bounded_redacted_bundle() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config_secret = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let bearer_secret = "AbCdEf0123456789AbCdEf0123456789AbCdEf01";
    let log_hex_secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let marker = "DIAGNOSTICS_TAIL_MARKER_9F2C71";

    std::fs::write(
        dir.path().join("config.toml"),
        format!("display_name = \"Brave {config_secret}\"\n"),
    )
    .expect("write config");
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs).expect("create logs dir");
    let log = format!(
        "{filler}Authorization: Bearer {bearer_secret}\ntoken={log_hex_secret}\n{marker}\n",
        filler = "filler filler filler\n".repeat(30_000)
    );
    assert!(log.len() > 512 * 1024, "log fixture exceeds 512 KiB");
    std::fs::write(logs.join("braid.log.2026-01-01"), log).expect("write log");

    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "diag-project", "Diagnostics", base).await;
    insert_workspace_row(&storage, "diag-ws", "diag-project", base).await;
    insert_thread_row(
        &storage,
        "diag-thread",
        "diag-project",
        "diag-ws",
        "Diagnostics",
        "idle",
        base,
    )
    .await;
    insert_turn_row(
        &storage,
        "diag-turn",
        "diag-thread",
        0,
        "completed",
        base,
        None,
    )
    .await;
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES ('diag-approval', 'diag-thread', 'diag-turn', 'tool', 'pending', '{{}}', {base})"
        ))
        .await
        .expect("insert pending approval");
    let service = TokenService::new(storage.clone());
    let _issued = service
        .issue_device_token("diagnostics-device")
        .await
        .expect("issue device token");

    let host = HostDescriptor {
        host_id: "diagnostics-host".to_string(),
        display_name: "Diagnostics Host".to_string(),
        kind: HostKind::RemoteHeadless,
        ..HostDescriptor::default()
    };
    let started_at_ms = now_ms() - 5_000;
    let bundle: DiagnosticsBundle =
        diagnostics::collect(dir.path(), host.clone(), &storage, started_at_ms)
            .await
            .expect("collect diagnostics");

    assert_eq!(bundle.host, host, "supplied descriptor is echoed");
    assert!(bundle.config_toml.contains("[redacted]"));
    assert!(!bundle.config_toml.contains(config_secret));
    assert!(bundle.log_tail.len() <= 256 * 1024, "log tail is bounded");
    assert!(bundle.log_tail.contains(marker), "tail end is retained");
    assert!(
        bundle.log_tail.contains("[redacted]"),
        "tail is re-redacted"
    );
    assert!(!bundle.log_tail.contains(log_hex_secret));
    assert!(!bundle.log_tail.contains(bearer_secret));
    assert!(bundle.runtime.thread_count >= 1);
    assert!(bundle.runtime.turn_count >= 1);
    assert!(bundle.runtime.pending_approval_count >= 1);
    assert!(bundle.runtime.device_token_count >= 1);
    assert!(bundle.runtime.uptime_ms >= 5_000);
    assert!(bundle.runtime.uptime_ms < 60_000);
    assert!(bundle.generated_at > 0);
}

#[tokio::test]
async fn diagnostics_collect_succeeds_without_config_or_log_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let started_at_ms = now_ms();
    let bundle: DiagnosticsBundle = diagnostics::collect(
        dir.path(),
        HostDescriptor::default(),
        &storage,
        started_at_ms,
    )
    .await
    .expect("collect diagnostics without config or logs");
    assert!(bundle.config_toml.is_empty());
    assert!(bundle.log_tail.is_empty());
    assert!(bundle.generated_at > 0);
}

// REQ-012 / AC-021: behavior coverage for the comprehensive shared redaction policy.
const REDACTION_MARKER: &str = "[redacted]";

fn assert_secret_masked(output: &str, secret: &str) {
    assert!(!output.contains(secret), "secret {secret} leaked: {output}");
    assert!(
        output.to_ascii_lowercase().contains(REDACTION_MARKER),
        "expected a redaction marker in: {output}"
    );
}

#[test]
fn redaction_masks_compact_and_spaced_json_credentials() {
    let cases = [
        ("token", "j-c-token-11", "j-s-token-12"),
        ("Authorization", "j-c-auth-13", "j-s-auth-14"),
        ("COOKIE", "j-c-cookie-15", "j-s-cookie-16"),
        ("password", "j-c-pass-17", "j-s-pass-18"),
        ("Pairing_Code", "j-c-pair-19", "j-s-pair-20"),
        ("SECRET", "j-c-secret-21", "j-s-secret-22"),
        ("api_key", "j-c-api-23", "j-s-api-24"),
        ("X-API-KEY", "j-c-xapi-25", "j-s-xapi-26"),
        ("access_token", "j-c-access-27", "j-s-access-28"),
        ("Refresh_Token", "j-c-refresh-29", "j-s-refresh-30"),
    ];
    let mut input = String::new();
    for (key, compact, spaced) in cases {
        input.push_str(&format!("{{\"{key}\":\"{compact}\"}}\n"));
        input.push_str(&format!("{{\"{key}\": \"{spaced}\"}}\n"));
    }

    let output = redact(&input);
    for (_, compact, spaced) in cases {
        assert_secret_masked(&output, compact);
        assert_secret_masked(&output, spaced);
    }
}

#[test]
fn redaction_masks_toml_credential_assignments() {
    let cases = [
        ("password", "t-dq-pass-31", "t-sq-pass-32"),
        ("token", "t-dq-token-33", "t-sq-token-34"),
        ("api_key", "t-dq-api-35", "t-sq-api-36"),
        ("pairing_code", "t-dq-pair-37", "t-sq-pair-38"),
        ("ToKeN", "t-dq-mixed-39", "t-sq-mixed-40"),
    ];
    let mut input = String::new();
    for (key, double_quoted, single_quoted) in cases {
        input.push_str(&format!("{key} = \"{double_quoted}\"\n"));
        input.push_str(&format!("{key} = '{single_quoted}'\n"));
    }

    let output = redact(&input);
    for (_, double_quoted, single_quoted) in cases {
        assert_secret_masked(&output, double_quoted);
        assert_secret_masked(&output, single_quoted);
    }
}

#[test]
fn redaction_masks_url_userinfo_and_query_credentials() {
    let userinfo = "url-userinfo-pass-41";
    let token = "url-query-token-42";
    let password = "url-query-password-43";
    let pairing_code = "0123456789abcdef0123";
    let refresh_token = "url-query-refresh-44";
    let input = format!(
        "fetch https://admin:{userinfo}@peer.example/v1?token={token}&password={password}&pairing_code={pairing_code}&refresh_token={refresh_token}\n"
    );

    let output = redact(&input);
    for secret in [userinfo, token, password, pairing_code, refresh_token] {
        assert_secret_masked(&output, secret);
    }
}

#[test]
fn redaction_masks_pairing_code_keys_and_labels() {
    let cases = [
        ("pairing_code=aaaabbbbccccddddeeee", "aaaabbbbccccddddeeee"),
        ("Pairing-Code: ffff0000111122223333", "ffff0000111122223333"),
        ("pairing code\t1234abcd5678ef901234", "1234abcd5678ef901234"),
    ];
    let input = cases
        .iter()
        .map(|(line, _)| format!("{line}\n"))
        .collect::<String>();

    let output = redact(&input);
    for (_, code) in cases {
        assert_secret_masked(&output, code);
    }
}

#[test]
fn redaction_masks_tab_cookie_and_env_credentials() {
    let tab_secret = "tab-bearer-45";
    let cookie_secret = "multi-cookie-46";
    let set_cookie_secret = "multi-set-cookie-47";
    let braid_token = "env-braid-token-48";
    let anthropic_key = "sk-ant-env-49";
    let openai_key = "env-openai-key-50";
    let input = format!(
        "Authorization:\tBearer {tab_secret}\n\
         Cookie: theme=dark; tracking={cookie_secret}\n\
         Set-Cookie: first=one; second={set_cookie_secret}\n\
         BRAID_AUTH_TOKEN={braid_token}\n\
         ANTHROPIC_API_KEY={anthropic_key}\n\
         OPENAI_API_KEY={openai_key}\n"
    );

    let output = redact(&input);
    for secret in [
        tab_secret,
        cookie_secret,
        set_cookie_secret,
        braid_token,
        anthropic_key,
        openai_key,
    ] {
        assert_secret_masked(&output, secret);
    }
}

#[test]
fn redaction_keeps_legacy_masks_and_wire_identifiers() {
    let hex_secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let opaque_secret = "AbCdEf0123456789AbCdEf0123456789AbCdEf01";
    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let input = format!(
        "token={hex_secret}\n\
         opaque {opaque_secret}\n\
         Authorization: Bearer bearer-short-51\n\
         Basic basic-short-52\n\
         server password server-pass-53\n\
         password=equal-pass-54\n\
         auth.auth-subprotocol-55\n\
         wire {uuid} braid.v1\n"
    );

    let output = redact(&input);
    for secret in [
        hex_secret,
        opaque_secret,
        "bearer-short-51",
        "basic-short-52",
        "server-pass-53",
        "equal-pass-54",
        "auth-subprotocol-55",
    ] {
        assert_secret_masked(&output, secret);
    }
    for label in [
        "token=",
        "Authorization: Bearer",
        "Basic",
        "server password",
        "password=",
        "auth.",
        uuid,
        "braid.v1",
    ] {
        assert!(output.contains(label), "label {label} must stay readable");
    }
}

// REQ-012 / AC-021: a scheme after a spaced assignment keeps the scheme readable while the
// credential it introduces is masked, matching the preserved `Authorization: Bearer <token>` rule.
#[test]
fn redaction_masks_the_value_after_a_scheme_inside_a_spaced_assignment() {
    let spaced_scheme = redact("token = Bearer sk-live-abc123\n");
    assert!(
        !spaced_scheme.contains("sk-live-abc123"),
        "credential after a scheme in a spaced assignment leaked: {spaced_scheme}"
    );
    assert!(
        spaced_scheme.contains("Bearer"),
        "the scheme word must stay readable: {spaced_scheme}"
    );

    let label_value = redact("= password: label-hunter2\n");
    assert_secret_masked(&label_value, "label-hunter2");

    let toml_value = redact("password = \"hunter2\"\n");
    assert_secret_masked(&toml_value, "hunter2");

    let json_value = redact("\"token\": \"sekret\"\n");
    assert_secret_masked(&json_value, "sekret");

    let bearer_header = redact("Authorization: Bearer abcdef\n");
    assert!(
        bearer_header.contains("Bearer"),
        "the Authorization scheme word must stay readable: {bearer_header}"
    );
    assert_secret_masked(&bearer_header, "abcdef");
}

// REQ-006 / AC-006: the bounded cross-project read orders by update time, keeps each row's own
// project id and returns at most the requested number of rows without clamping the limit itself.
#[tokio::test]
async fn list_recent_threads_orders_across_projects_and_respects_limit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();

    insert_project_row(&storage, "recent-a", "Recent A", base).await;
    insert_project_row(&storage, "recent-b", "Recent B", base).await;
    insert_project_row(&storage, "recent-c", "Recent C", base).await;
    insert_workspace_row(&storage, "recent-ws-a", "recent-a", base).await;
    insert_workspace_row(&storage, "recent-ws-b", "recent-b", base).await;
    insert_workspace_row(&storage, "recent-ws-c", "recent-c", base).await;

    // Rows interleave across projects; the newest row does not belong to the first project.
    insert_thread_row(
        &storage,
        "t-a1",
        "recent-a",
        "recent-ws-a",
        "A1",
        "idle",
        base + 10,
    )
    .await;
    insert_thread_row(
        &storage,
        "t-b1",
        "recent-b",
        "recent-ws-b",
        "B1",
        "idle",
        base + 20,
    )
    .await;
    insert_thread_row(
        &storage,
        "t-c1",
        "recent-c",
        "recent-ws-c",
        "C1",
        "idle",
        base + 30,
    )
    .await;
    insert_thread_row(
        &storage,
        "t-a2",
        "recent-a",
        "recent-ws-a",
        "A2",
        "working",
        base + 40,
    )
    .await;
    insert_thread_row(
        &storage,
        "t-b2",
        "recent-b",
        "recent-ws-b",
        "B2",
        "idle",
        base + 50,
    )
    .await;

    let two = storage
        .list_recent_threads(2)
        .await
        .expect("list recent threads");
    assert_eq!(
        two.iter().map(|t| t.thread_id.as_str()).collect::<Vec<_>>(),
        vec!["t-b2", "t-a2"],
        "the two newest threads come first across every project"
    );
    assert_eq!(
        two.iter()
            .map(|t| t.project_id.as_str())
            .collect::<Vec<_>>(),
        vec!["recent-b", "recent-a"],
        "each returned row keeps its own project id"
    );

    let all = storage
        .list_recent_threads(99)
        .await
        .expect("list recent threads with a limit above the row count");
    assert_eq!(all.len(), 5, "a larger limit returns all seeded rows");
    assert_eq!(
        all.iter().map(|t| t.thread_id.as_str()).collect::<Vec<_>>(),
        vec!["t-b2", "t-a2", "t-c1", "t-b1", "t-a1"],
        "a larger limit returns every row in the same newest-first order"
    );
}

// Hidden "No Project" space: additive migration columns.
#[tokio::test]
async fn migration_adds_defaulted_hidden_project_and_nullable_archived_thread_columns() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let project_columns = columns_of(&storage, "proj_projects").await;
    assert!(
        project_columns.iter().any(|name| name == "hidden"),
        "proj_projects must expose a hidden column"
    );
    let thread_columns = columns_of(&storage, "proj_threads").await;
    assert!(
        thread_columns.iter().any(|name| name == "archived_at"),
        "proj_threads must expose an archived_at column"
    );
    assert!(
        thread_columns.iter().any(|name| name == "completed_at"),
        "proj_threads must expose a completed_at column"
    );
    let completed_notnull = storage
        .read_string_column(
            "SELECT \"notnull\" FROM pragma_table_info('proj_threads') WHERE name = 'completed_at'",
        )
        .await
        .expect("completed_at notnull metadata");
    assert_eq!(
        completed_notnull,
        vec!["0"],
        "completed_at must be nullable for pre-existing rows"
    );

    // The new column is defaulted: an ordinary registration stays visible.
    let visible = storage
        .create_project("Visible", "/tmp/braid-visible", "main")
        .await
        .expect("ordinary project");
    let hidden = storage
        .read_scalar_i64(&format!(
            "SELECT hidden FROM proj_projects WHERE project_id = {}",
            sql_text(&visible.project_id)
        ))
        .await
        .expect("default hidden flag");
    assert_eq!(hidden, 0, "an ordinary project must not be hidden");
}

#[tokio::test]
async fn ensure_no_project_space_uses_the_loose_root_and_stays_out_of_listings() {
    let root = tempfile::tempdir().expect("temp root");
    let data_dir = root.path().join("db");
    let storage = open_storage(&data_dir).await;

    assert!(
        storage
            .get_no_project_space()
            .await
            .expect("get before ensure")
            .is_none(),
        "no hidden space exists until it is ensured"
    );

    let first = storage
        .ensure_no_project_space()
        .await
        .expect("first ensure");
    assert_eq!(
        first.project_id, NO_PROJECT_ID,
        "the hidden id must be stable"
    );
    assert_eq!(first.name, "No Project");
    let loose = data_dir
        .join("loose")
        .canonicalize()
        .expect("canonical loose root");
    assert!(
        loose.is_dir(),
        "the hidden root must be a created directory"
    );
    assert_eq!(
        first.root_path,
        loose.to_string_lossy(),
        "the hidden root must be the data directory's loose folder"
    );
    let workspaces = storage
        .list_workspaces(NO_PROJECT_ID)
        .await
        .expect("hidden workspaces");
    assert_eq!(workspaces.len(), 1, "exactly one main workspace");
    assert_eq!(workspaces[0].worktree_path, first.root_path);

    let fetched = storage
        .get_no_project_space()
        .await
        .expect("get after ensure")
        .expect("hidden space exists");
    assert_eq!(fetched.project_id, NO_PROJECT_ID);

    let second = storage
        .ensure_no_project_space()
        .await
        .expect("second ensure");
    assert_eq!(second, first, "ensure must be idempotent");
    let projects = storage.list_projects().await.expect("list projects");
    assert!(
        projects
            .iter()
            .all(|project| project.project_id != NO_PROJECT_ID),
        "list_projects must exclude the hidden space"
    );
    assert_eq!(
        storage
            .get_project(NO_PROJECT_ID)
            .await
            .expect("get hidden project")
            .expect("hidden project is directly readable")
            .project_id,
        NO_PROJECT_ID
    );
    assert!(
        storage
            .list_threads(NO_PROJECT_ID)
            .await
            .expect("hidden threads")
            .is_empty(),
        "a fresh hidden space has no threads"
    );
}

#[tokio::test]
async fn ensure_no_project_space_reroots_an_existing_hidden_space_without_moving_workspaces() {
    let root = tempfile::tempdir().expect("temp root");
    let data_dir = root.path().join("db");
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home directory");
    let canonical_home = home.canonicalize().expect("canonical home");
    let storage = open_storage(&data_dir).await;

    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at, auto_worktree, \
              hidden) VALUES ({}, 'No Project', {}, 'main', 1, 1, 0, 1)",
            sql_text(NO_PROJECT_ID),
            sql_text(&canonical_home.to_string_lossy()),
        ))
        .await
        .expect("insert legacy hidden project");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, \
              updated_at) VALUES ('ws-legacy', {}, 'main', 'active', 'main', {}, 1, 1)",
            sql_text(NO_PROJECT_ID),
            sql_text(&canonical_home.to_string_lossy()),
        ))
        .await
        .expect("insert legacy workspace");
    insert_thread_row(
        &storage,
        "t-legacy",
        NO_PROJECT_ID,
        "ws-legacy",
        "Legacy",
        "idle",
        1,
    )
    .await;

    let space = storage
        .ensure_no_project_space()
        .await
        .expect("reroot legacy hidden space");
    let loose = data_dir
        .join("loose")
        .canonicalize()
        .expect("canonical loose root");
    assert_eq!(
        space.root_path,
        loose.to_string_lossy(),
        "the hidden project must move to the loose root"
    );

    let workspaces = storage
        .list_workspaces(NO_PROJECT_ID)
        .await
        .expect("hidden workspaces");
    assert_eq!(
        workspaces.len(),
        1,
        "rerooting must not create or remove a workspace"
    );
    assert_eq!(
        workspaces[0].worktree_path,
        canonical_home.to_string_lossy(),
        "the legacy workspace must keep its original checkout"
    );
    let legacy = storage
        .get_thread("t-legacy")
        .await
        .expect("legacy thread")
        .expect("legacy thread exists");
    assert_eq!(
        legacy.workspace_id, "ws-legacy",
        "the legacy thread must keep its workspace"
    );

    let second = storage
        .ensure_no_project_space()
        .await
        .expect("second ensure");
    assert_eq!(second, space, "ensure must be idempotent");
}

#[tokio::test]
async fn ensure_no_project_space_rejects_a_registered_loose_root() {
    let root = tempfile::tempdir().expect("temp root");
    let data_dir = root.path().join("db");
    std::fs::create_dir_all(data_dir.join("loose")).expect("loose directory");
    let loose = data_dir
        .join("loose")
        .canonicalize()
        .expect("canonical loose root");
    let storage = open_storage(&data_dir).await;
    storage
        .create_project("Loose", loose.to_str().expect("utf8 loose"), "main")
        .await
        .expect("register loose as a normal project");

    let conflict = storage
        .ensure_no_project_space()
        .await
        .expect_err("the loose root is already registered");
    assert!(
        matches!(&conflict, CoreError::InvalidState(_)),
        "a root conflict must be InvalidState: {conflict}"
    );
    assert!(
        storage
            .get_no_project_space()
            .await
            .expect("get after failure")
            .is_none(),
        "a failed ensure must not leave a hidden project behind"
    );
}

// Thread lifecycle: archive/unarchive/delete are new public storage APIs.
#[tokio::test]
async fn archive_and_unarchive_thread_update_archived_at_and_exclude_listings() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "p-archive", "Archive", base).await;
    insert_workspace_row(&storage, "ws-archive", "p-archive", base).await;
    insert_thread_row(
        &storage,
        "t-archive",
        "p-archive",
        "ws-archive",
        "Archive me",
        "idle",
        base,
    )
    .await;
    insert_thread_row(
        &storage,
        "t-plain",
        "p-archive",
        "ws-archive",
        "Plain",
        "idle",
        base + 1,
    )
    .await;

    let archived = storage
        .archive_thread("t-archive")
        .await
        .expect("archive_thread must exist");
    assert!(
        archived.archived_at.is_some(),
        "archive must set archived_at"
    );
    assert!(
        archived.updated_at >= base,
        "archive must refresh updated_at"
    );

    let project_ids: Vec<String> = storage
        .list_threads("p-archive")
        .await
        .expect("list_threads")
        .into_iter()
        .map(|t| t.thread_id)
        .collect();
    assert_eq!(
        project_ids,
        vec!["t-plain".to_string()],
        "list_threads must exclude archived threads"
    );
    let recent_ids: Vec<String> = storage
        .list_recent_threads(20)
        .await
        .expect("list_recent_threads")
        .into_iter()
        .map(|t| t.thread_id)
        .collect();
    assert!(
        !recent_ids.contains(&"t-archive".to_string()),
        "list_recent_threads must exclude archived threads"
    );
    let archived_list = storage
        .list_archived_threads()
        .await
        .expect("list_archived_threads");
    assert_eq!(archived_list.len(), 1);
    assert_eq!(archived_list[0].thread_id, "t-archive");
    let direct = storage
        .get_thread("t-archive")
        .await
        .expect("get_thread")
        .expect("archived thread remains readable directly");
    assert!(direct.archived_at.is_some());
    assert_eq!(direct.thread_id, "t-archive");

    let unarchived = storage
        .unarchive_thread("t-archive")
        .await
        .expect("unarchive_thread must exist");
    assert!(
        unarchived.archived_at.is_none(),
        "unarchive must clear archived_at"
    );
    let project_ids: Vec<String> = storage
        .list_threads("p-archive")
        .await
        .expect("list_threads after unarchive")
        .into_iter()
        .map(|t| t.thread_id)
        .collect();
    assert!(
        project_ids.contains(&"t-archive".to_string()),
        "unarchived thread must reappear in list_threads"
    );
    assert!(
        storage
            .list_archived_threads()
            .await
            .expect("list_archived_threads")
            .into_iter()
            .all(|t| t.thread_id != "t-archive"),
        "unarchived thread must leave the archive list"
    );
}

#[tokio::test]
async fn delete_thread_removes_thread_turns_queue_and_approvals_but_keeps_project_state() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "p-del", "Delete", base).await;
    insert_workspace_row(&storage, "ws-del", "p-del", base).await;
    insert_thread_row(&storage, "t-del", "p-del", "ws-del", "Delete", "idle", base).await;
    insert_turn_row(&storage, "turn-del", "t-del", 0, "completed", base, None).await;
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at, queue_position) \
             VALUES ({}, {}, 1, 'queued', 'codex', 'gpt-5', '{}', {base}, 1)",
            sql_text("turn-q"), sql_text("t-del"), r#"{"text":"q","attachments":[]}"#
        ))
        .await
        .expect("insert queued turn");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES ({}, {}, {}, 'tool', 'pending', '{{}}', {base})",
            sql_text("ap-del"), sql_text("t-del"), sql_text("turn-del")
        ))
        .await
        .expect("insert approval");

    storage
        .delete_thread("t-del")
        .await
        .expect("delete_thread must exist");

    assert!(
        storage
            .get_thread("t-del")
            .await
            .expect("get_thread")
            .is_none(),
        "deleted thread row must be gone"
    );
    assert!(
        storage
            .list_turns("t-del")
            .await
            .expect("list_turns")
            .is_empty(),
        "deleted thread turns must be gone"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_approvals WHERE thread_id = 't-del'")
            .await
            .expect("approval count"),
        0,
        "thread approvals must be removed"
    );
    assert!(
        storage
            .get_project("p-del")
            .await
            .expect("get_project")
            .is_some(),
        "project files/workspace ownership must remain untouched"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_workspaces WHERE project_id = 'p-del'")
            .await
            .expect("workspace count"),
        1,
        "workspace rows must remain untouched"
    );
}

// REQ-009 / AC-016: deleting a project removes only Braid rows and never the checkout on disk.
#[tokio::test]
async fn delete_project_removes_only_braid_rows_and_preserves_project_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let root = dir.path().join("project-root");
    std::fs::create_dir_all(&root).expect("project root");
    let kept = root.join("keep.txt");
    std::fs::write(&kept, "operator file\n").expect("write project file");
    let root_text = root.to_string_lossy().into_owned();
    let base = now_ms();

    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ({}, {}, {}, 'main', {base}, {base})",
            sql_text("p-delete"),
            sql_text("Delete me"),
            sql_text(&root_text)
        ))
        .await
        .expect("insert project");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES ({}, {}, 'main', 'active', 'main', {}, {base}, {base})",
            sql_text("ws-delete-main"),
            sql_text("p-delete"),
            sql_text(&root_text)
        ))
        .await
        .expect("insert main workspace");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES ({}, {}, 'worktree', 'active', 'braid/work', {}, {base}, {base})",
            sql_text("ws-delete-worktree"),
            sql_text("p-delete"),
            sql_text(&dir.path().join("worktree").to_string_lossy())
        ))
        .await
        .expect("insert worktree workspace");
    insert_thread_row(
        &storage,
        "t-delete-a",
        "p-delete",
        "ws-delete-main",
        "Delete A",
        "idle",
        base,
    )
    .await;
    insert_thread_row(
        &storage,
        "t-delete-b",
        "p-delete",
        "ws-delete-worktree",
        "Delete B",
        "idle",
        base,
    )
    .await;
    for (turn, status, queue) in [
        ("turn-delete-done", "completed", "NULL"),
        ("turn-delete-queued", "queued", "0"),
    ] {
        storage
            .execute_write(&format!(
                "INSERT INTO proj_turns (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at, queue_position) \
                 VALUES ({}, {}, 0, {}, 'codex', 'gpt-5', '{{}}', {base}, {queue})",
                sql_text(turn),
                sql_text("t-delete-a"),
                sql_text(status)
            ))
            .await
            .expect("insert turn");
    }
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES ({}, {}, {}, 'tool', 'pending', '{{}}', {base})",
            sql_text("ap-delete"),
            sql_text("t-delete-a"),
            sql_text("turn-delete-done")
        ))
        .await
        .expect("insert tool approval");
    let action = ActionApprovalRecord {
        approval_id: "action-delete".to_owned(),
        project_id: "p-delete".to_owned(),
        workspace_id: "ws-delete-main".to_owned(),
        thread_id: Some("t-delete-a".to_owned()),
        action_id: "fmt".to_owned(),
        canonical_commands_json: "[]".to_owned(),
        command_sha256: "a".repeat(64),
        status: ActionApprovalStatus::Pending,
        outcome: None,
        created_at: base,
        resolved_at: None,
    };
    storage
        .insert_action_approval(&action)
        .await
        .expect("insert action approval");
    seed_checkpoint(
        &storage,
        "cp-delete",
        "t-delete-a",
        "turn-delete-done",
        "turn",
        None,
        base,
    )
    .await;
    let sha = storage
        .blob_store()
        .put(b"delete-project attachment")
        .await
        .expect("put attachment blob");
    storage
        .insert_attachment(
            "at-delete",
            Some("t-delete-a"),
            &sha,
            "note.txt",
            "text/plain",
            25,
            base,
        )
        .await
        .expect("insert attachment");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_pull_requests (pr_id, thread_id, number, url, state, base_branch, head_branch, synced_at) \
             VALUES ({}, {}, 1, {}, 'open', 'main', 'braid/work', {base})",
            sql_text("pr-delete"),
            sql_text("t-delete-a"),
            sql_text("https://example.invalid/pr/1")
        ))
        .await
        .expect("insert pull request");
    insert_project_row(&storage, "p-keep", "Keep", base).await;
    insert_workspace_row(&storage, "ws-keep", "p-keep", base).await;
    insert_thread_row(
        &storage, "t-keep", "p-keep", "ws-keep", "Keep", "idle", base,
    )
    .await;

    storage
        .delete_project("p-delete")
        .await
        .expect("delete_project must remove only the target project");

    for (table, column, id) in [
        ("proj_projects", "project_id", "p-delete"),
        ("proj_workspaces", "project_id", "p-delete"),
        ("proj_threads", "project_id", "p-delete"),
        ("proj_approvals", "thread_id", "t-delete-a"),
        ("proj_action_approvals", "project_id", "p-delete"),
        ("checkpoints", "thread_id", "t-delete-a"),
        ("attachments", "thread_id", "t-delete-a"),
        ("proj_pull_requests", "thread_id", "t-delete-a"),
    ] {
        assert_eq!(
            storage
                .read_scalar_i64(&format!(
                    "SELECT COUNT(*) FROM {table} WHERE {column} = {}",
                    sql_text(id)
                ))
                .await
                .expect("count deleted rows"),
            0,
            "{table} rows for {id} must be removed"
        );
    }
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM proj_turns WHERE thread_id IN ('t-delete-a','t-delete-b')"
            )
            .await
            .expect("deleted project turn count"),
        0,
        "completed and queued turns must be removed"
    );
    assert_eq!(
        storage
            .get_project("p-keep")
            .await
            .expect("get kept project")
            .map(|project| project.project_id),
        Some("p-keep".to_owned()),
        "another project must remain"
    );
    assert_eq!(
        storage
            .get_thread("t-keep")
            .await
            .expect("get kept thread")
            .map(|thread| thread.thread_id),
        Some("t-keep".to_owned()),
        "another project's thread must remain"
    );
    assert_eq!(
        std::fs::read_to_string(&kept).expect("project file must survive"),
        "operator file\n",
        "deleting Braid rows must never delete files in the project root"
    );
}

// REQ-001/AC-001: a persisted legacy tool_calls_json row with only the original fields decodes
// with the new evidence fields absent, and survives a read/write round trip without error.
#[tokio::test]
async fn legacy_tool_calls_json_still_decodes_and_reserializes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "legacy-tool-project", "Legacy tools", base).await;
    insert_workspace_row(&storage, "legacy-tool-ws", "legacy-tool-project", base).await;
    insert_thread_row(
        &storage,
        "legacy-tool-thread",
        "legacy-tool-project",
        "legacy-tool-ws",
        "Legacy tool thread",
        "idle",
        base,
    )
    .await;
    let legacy_json = r#"[{
        "tool_call_id": "tc-old",
        "name": "Bash",
        "status": "completed",
        "output_preview": "ok",
        "blob_sha256": "abc"
    }]"#;
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              tool_calls_json, created_at) \
             VALUES ('legacy-tool-turn', 'legacy-tool-thread', 0, 'completed', 'codex', 'gpt-5', \
             {}, {}, {base})",
            sql_text(r#"{"text":"legacy","attachments":[]}"#),
            sql_text(legacy_json),
        ))
        .await
        .expect("seed legacy turn");

    let decoded = storage
        .get_turn("legacy-tool-turn")
        .await
        .expect("get turn")
        .expect("turn must exist");
    assert_eq!(decoded.tool_calls.len(), 1);
    let call = &decoded.tool_calls[0];
    assert_eq!(call.tool_call_id, "tc-old");
    assert_eq!(call.name, "Bash");
    assert_eq!(call.category, None);
    assert_eq!(call.title, None);
    assert_eq!(call.input, None);
    assert_eq!(call.input_truncated, None);
    assert_eq!(call.exit_code, None);
    assert_eq!(call.metadata, None);

    let round_trip = serde_json::to_string(&decoded.tool_calls).expect("reserialize");
    let parsed: Vec<ToolCallProgress> =
        serde_json::from_str(&round_trip).expect("enriched struct must re-decode its own output");
    assert_eq!(parsed, decoded.tool_calls);
}

// REQ-001/AC-002: typed evidence round-trips through the persisted turn row.
#[tokio::test]
async fn enriched_tool_calls_persist_with_metadata_and_exit_code() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    insert_project_row(&storage, "evidence-project", "Evidence", base).await;
    insert_workspace_row(&storage, "evidence-ws", "evidence-project", base).await;
    insert_thread_row(
        &storage,
        "evidence-thread",
        "evidence-project",
        "evidence-ws",
        "Evidence thread",
        "idle",
        base,
    )
    .await;

    let calls = vec![
        ToolCallProgress {
            tool_call_id: "tc-cmd".to_owned(),
            name: "shell".to_owned(),
            status: ToolCallStatus::Completed,
            output_preview: Some("failed".to_owned()),
            blob_sha256: None,
            category: Some(ToolCallCategory::Command),
            title: Some("run cargo test".to_owned()),
            input: Some("cargo test".to_owned()),
            input_truncated: Some(false),
            started_at: Some(1_700_000_000_000),
            finished_at: Some(1_700_000_000_500),
            exit_code: Some(1),
            metadata: None,
        },
        ToolCallProgress {
            tool_call_id: "tc-web".to_owned(),
            name: "web_search".to_owned(),
            status: ToolCallStatus::Completed,
            output_preview: None,
            blob_sha256: None,
            category: Some(ToolCallCategory::WebSearch),
            title: Some("search braid".to_owned()),
            input: Some(r#"{"query":"braid"}"#.to_owned()),
            input_truncated: Some(false),
            started_at: Some(1_700_000_001_000),
            finished_at: Some(1_700_000_001_300),
            exit_code: None,
            metadata: Some(ToolCallMetadata {
                files: vec![ToolFileChange {
                    path: "src/lib.rs".to_owned(),
                    additions: None,
                    deletions: None,
                    diff: None,
                    is_new: None,
                    edit_count: None,
                }],
                search: Some(ToolSearchMetadata {
                    pattern: "braid".to_owned(),
                    matches: vec!["src/lib.rs".to_owned()],
                }),
                web: Some(ToolWebMetadata {
                    query: Some("braid".to_owned()),
                    url: None,
                    results: vec![ToolWebResult {
                        title: "Braid".to_owned(),
                        url: "https://example.test".to_owned(),
                        snippet: None,
                    }],
                    content: None,
                }),
                ..Default::default()
            }),
        },
    ];
    let tool_calls_json = serde_json::to_string(&calls).expect("tool calls json");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              tool_calls_json, created_at) \
             VALUES ('evidence-turn', 'evidence-thread', 0, 'completed', 'codex', 'gpt-5', \
             {}, {}, {base})",
            sql_text(r#"{"text":"done","attachments":[]}"#),
            sql_text(&tool_calls_json),
        ))
        .await
        .expect("seed enriched turn");

    let fetched = storage
        .get_turn("evidence-turn")
        .await
        .expect("get turn")
        .expect("turn must exist");
    assert_eq!(fetched.tool_calls.len(), 2);
    assert_eq!(fetched.tool_calls, calls);
    assert_eq!(
        fetched.tool_calls[0].category,
        Some(ToolCallCategory::Command)
    );
    assert_eq!(fetched.tool_calls[0].exit_code, Some(1));
    assert_eq!(fetched.tool_calls[0].started_at, Some(1_700_000_000_000));
    let web = &fetched.tool_calls[1];
    assert_eq!(web.category, Some(ToolCallCategory::WebSearch));
    let metadata = web.metadata.as_ref().expect("web metadata");
    assert_eq!(metadata.files[0].path, "src/lib.rs");
    assert_eq!(metadata.search.as_ref().expect("search").pattern, "braid");
    assert_eq!(
        metadata.web.as_ref().expect("web").results[0].url,
        "https://example.test"
    );
}

// REQ-015 / REQ-024: the child-approval link is nullable, and a row written before the migration
// keeps decoding with that link unset.
#[tokio::test]
async fn migration_adds_nullable_child_approval_link_and_legacy_row_stays_readable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let approval_columns = columns_of(&storage, "proj_approvals").await;
    assert!(
        approval_columns.iter().any(|name| name == "subagent_id"),
        "proj_approvals must carry a nullable subagent link: {approval_columns:?}"
    );

    let created = now_ms();
    insert_project_row(&storage, "project-subagent-link", "Subagent link", created).await;
    insert_workspace_row(
        &storage,
        "ws-subagent-link",
        "project-subagent-link",
        created,
    )
    .await;
    insert_thread_row(
        &storage,
        "thread-subagent-link",
        "project-subagent-link",
        "ws-subagent-link",
        "Legacy approval",
        "idle",
        created,
    )
    .await;
    insert_turn_row(
        &storage,
        "turn-subagent-link",
        "thread-subagent-link",
        0,
        "completed",
        created,
        None,
    )
    .await;
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES ('ap-legacy-link', 'thread-subagent-link', 'turn-subagent-link', \
             'tool', 'pending', '{{}}', {created})"
        ))
        .await
        .expect("a pre-change approval row must stay insertable");

    let fetched = storage
        .get_approval("ap-legacy-link")
        .await
        .expect("get legacy approval")
        .expect("legacy approval must survive the migration");
    assert_eq!(fetched.approval_id, "ap-legacy-link");
    assert_eq!(fetched.thread_id, "thread-subagent-link");
    let value = serde_json::to_value(&fetched).expect("legacy approval serializes");
    assert!(
        value
            .get("subagent_id")
            .is_none_or(serde_json::Value::is_null),
        "an unlinked approval must not invent a child: {value}"
    );
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM proj_approvals WHERE approval_id = 'ap-legacy-link' \
                 AND subagent_id IS NULL"
            )
            .await
            .expect("nullable link count"),
        1,
        "a legacy approval must read as unlinked"
    );
}

/// REQ-022 / REQ-024: the fork migration is additive and defaulted, so a thread row written by an
/// older build reads back with no fork source and stays insertable.
#[tokio::test]
async fn migration_adds_defaulted_thread_fork_link_and_legacy_row_stays_readable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let thread_columns = columns_of(&storage, "proj_threads").await;
    assert!(
        thread_columns
            .iter()
            .any(|name| name == "forked_from_thread_id"),
        "proj_threads must carry a nullable fork source link: {thread_columns:?}"
    );
    assert!(
        thread_columns
            .iter()
            .any(|name| name == "context_usage_json"),
        "proj_threads must carry nullable context occupancy: {thread_columns:?}"
    );

    let created = now_ms();
    insert_project_row(&storage, "project-fork-link", "Fork link", created).await;
    insert_workspace_row(&storage, "ws-fork-link", "project-fork-link", created).await;
    insert_thread_row(
        &storage,
        "thread-fork-legacy",
        "project-fork-link",
        "ws-fork-link",
        "Legacy thread",
        "idle",
        created,
    )
    .await;

    let fetched = storage
        .get_thread("thread-fork-legacy")
        .await
        .expect("get legacy thread")
        .expect("legacy thread must survive the migration");
    let value = serde_json::to_value(&fetched).expect("legacy thread serializes");
    assert!(
        value
            .get("forked_from_thread_id")
            .is_some_and(serde_json::Value::is_null),
        "an ordinary thread must report no fork source: {value}"
    );
    assert_eq!(
        fetched.context_usage, None,
        "a legacy thread must read back with no context occupancy"
    );
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM proj_threads WHERE thread_id = 'thread-fork-legacy' \
                 AND forked_from_thread_id IS NULL"
            )
            .await
            .expect("defaulted fork link count"),
        1,
        "a legacy thread must read as unlinked"
    );
}

#[tokio::test]
async fn migration_0043_renames_agent_team_storage_and_adds_v5_columns() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let tables = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN \
             ('agent_team_role_profiles', 'proj_agent_team_runs', 'agent_team_agent_profiles', \
              'proj_agent_team_workers', 'proj_agent_team_worker_turns', \
              'proj_agent_team_playbook_runs', 'proj_thread_artifacts') ORDER BY name",
        )
        .await
        .expect("agent team table list");
    for removed in ["agent_team_role_profiles", "proj_agent_team_runs"] {
        assert!(
            !tables.iter().any(|name| name == removed),
            "{removed} must be renamed away by migration 0043"
        );
    }
    for added in [
        "agent_team_agent_profiles",
        "proj_agent_team_workers",
        "proj_agent_team_worker_turns",
        "proj_agent_team_playbook_runs",
        "proj_thread_artifacts",
    ] {
        assert!(
            tables.iter().any(|name| name == added),
            "{added} must exist after migration 0043"
        );
    }

    let profile_key = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('agent_team_agent_profiles') WHERE pk = 1",
        )
        .await
        .expect("agent profile primary key");
    assert_eq!(profile_key, vec!["agent_id".to_owned()]);

    let profile_columns = columns_of(&storage, "agent_team_agent_profiles").await;
    for column in ["agent_id", "can_delegate", "max_child_depth"] {
        assert!(
            profile_columns.iter().any(|name| name == column),
            "agent profile column {column} missing"
        );
    }

    let worker_columns = columns_of(&storage, "proj_agent_team_workers").await;
    for column in [
        "worker_id",
        "short_id",
        "agent_id",
        "parent_worker_id",
        "total_usage_json",
        "routing_note",
        "verification_results_json",
        "tool_execution_json",
        "playbook_run_id",
        "turn_count",
        "consumed_by_wait",
    ] {
        assert!(
            worker_columns.iter().any(|name| name == column),
            "worker column {column} missing"
        );
    }
    for removed in ["run_id", "role_id", "parent_run_id"] {
        assert!(
            !worker_columns.iter().any(|name| name == removed),
            "worker column {removed} must be renamed away"
        );
    }

    let item_columns = columns_of(&storage, "proj_agent_team_items").await;
    assert!(item_columns.iter().any(|name| name == "worker_id"));
    assert!(!item_columns.iter().any(|name| name == "run_id"));

    let approval_columns = columns_of(&storage, "proj_approvals").await;
    assert!(
        approval_columns
            .iter()
            .any(|name| name == "agent_team_worker_id")
    );
    assert!(approval_columns.iter().any(|name| name == "worker_turn_id"));
    assert!(
        !approval_columns
            .iter()
            .any(|name| name == "agent_team_run_id")
    );

    let turn_columns = columns_of(&storage, "proj_turns").await;
    assert!(turn_columns.iter().any(|name| name == "wake_source"));
    let thread_columns = columns_of(&storage, "proj_threads").await;
    assert!(
        thread_columns
            .iter()
            .any(|name| name == "context_usage_json")
    );
}

fn quoted_toml_path(path: &Path) -> String {
    format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\"))
}

fn projects_config(home: &Path, extra: &str) -> PathBuf {
    write_config(home, extra);
    isolated_config_path(home)
}

#[test]
fn configured_projects_directory_outside_data_dir_is_kept() {
    let home = tempfile::tempdir().expect("isolated home");
    let data_dir = home.path().join(".braid");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    let chosen = home.path().join("custom-projects");
    std::fs::create_dir_all(&chosen).expect("create configured projects directory");
    let canonical_chosen = std::fs::canonicalize(&chosen).expect("canonical configured directory");

    let path = projects_config(
        home.path(),
        &format!("projects_directory = {}\n", quoted_toml_path(&chosen)),
    );
    let config = HostConfig::load_from(&path).expect("a valid configured directory must load");
    assert_eq!(config.projects_directory.as_ref(), Some(&canonical_chosen));
}

#[test]
fn unsafe_projects_directories_fail_closed() {
    for case in ["relative", "root", "data_dir", "data_dir_child"] {
        let home = tempfile::tempdir().expect("isolated home");
        let data_dir = home.path().join(".braid");
        std::fs::create_dir_all(&data_dir).expect("create data dir");
        let inside_data = data_dir.join("nested");
        std::fs::create_dir_all(&inside_data).expect("create data-dir child");
        let extra = match case {
            "relative" => "projects_directory = \"relative/projects\"\n".to_owned(),
            "root" => "projects_directory = \"/\"\n".to_owned(),
            "data_dir" => format!("projects_directory = {}\n", quoted_toml_path(&data_dir)),
            "data_dir_child" => {
                format!("projects_directory = {}\n", quoted_toml_path(&inside_data))
            }
            other => panic!("unknown case {other}"),
        };
        let path = projects_config(home.path(), &extra);
        HostConfig::load_from(&path)
            .err()
            .unwrap_or_else(|| panic!("{case} must fail closed"));
    }
}

#[tokio::test]
async fn migration_0023_drops_retired_sandbox_tables() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let tables = storage
        .read_string_column("SELECT name FROM sqlite_master WHERE type='table'")
        .await
        .expect("table list");
    for removed in [
        "proj_session_path_grants",
        "proj_session_isolation_state",
        "proj_sandbox_violations",
        "host_access_scope_defaults",
        "ssh_sign_requests",
        "ssh_known_hosts",
        "ssh_keys",
        "ssh_agent_settings",
    ] {
        assert!(
            !tables.iter().any(|name| name == removed),
            "{removed} must be dropped by the removal migration"
        );
    }
}
