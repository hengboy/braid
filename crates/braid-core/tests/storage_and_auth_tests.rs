use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use braid_core::auth::{AuthContext, AuthTokenInfo, PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::config::HostConfig;
use braid_core::error::CoreError;
use braid_core::host_identity::HostIdentity;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{
    InteractionMode, PermissionMode, ThreadStatus, ToolCallProgress, ToolCallStatus, TurnStatus,
    WorkspaceKind, WorkspaceStatus,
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
        },
        ToolCallProgress {
            tool_call_id: "call-test".to_string(),
            name: "run_tests".to_string(),
            status: ToolCallStatus::Completed,
            output_preview: None,
            blob_sha256: Some("d".repeat(64)),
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
    assert_eq!(applied, 2, "both additive migrations must be recorded once");
    let versions = second
        .read_string_column("SELECT version FROM _sqlx_migrations ORDER BY version")
        .await
        .expect("migration versions");
    assert_eq!(versions, vec!["1".to_string(), "2".to_string()]);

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
    assert_eq!(loaded.idle_process_reap_secs, 300);

    assert_eq!(defaults.display_name, None);
    assert!(defaults.allowed_origins.is_empty());
    assert_eq!(defaults.outbox_poll_interval_ms, 1000);
    assert_eq!(defaults.maintenance_interval_secs, 300);
    assert_eq!(defaults.watchdog_streaming_timeout_secs, 120);
    assert_eq!(defaults.watchdog_reasoning_timeout_secs, 300);
    assert_eq!(defaults.watchdog_tool_timeout_secs, 600);
    assert_eq!(defaults.idle_process_reap_secs, 300);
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
            .err()
            .expect("invalid config must fail closed");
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
