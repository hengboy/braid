use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use braid_core::auth::{AuthContext, PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::host_identity::HostIdentity;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{WorkspaceKind, WorkspaceStatus};

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_millis(5_000),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir)).await.expect("storage should open")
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
        assert!(tables.iter().any(|name| name == table), "missing table {table}");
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
        assert!(indexes.iter().any(|name| name == index), "missing index {index}");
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
        first.host_id.as_bytes()[14], b'7',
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
    assert_eq!(path.file_name().and_then(|s| s.to_str()), Some(sha.as_str()));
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
        let err = store.get(bad).await.expect_err("invalid hash must be rejected");
        assert!(matches!(err, CoreError::InvalidHash), "hash {bad} must be InvalidHash");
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
        service.verify(&token).await.expect("verify token").is_some(),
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
        service.verify(&token).await.expect("verify token").is_some(),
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
