//! Device tokens and one-time pairing codes for remote host access.
//!
//! Tokens are generated from 256 bits of randomness and encoded as lowercase hex so they satisfy
//! the RFC 6455 subprotocol `token` character set. Only the SHA-256 digest of a device token is
//! persisted, so a database leak does not reveal a usable credential; the ephemeral local token is
//! compared in constant time and never written to disk.
//!
//! Pairing codes live in a small JSON file shared by every process that serves the same host.
//! Each mutation runs under an exclusive advisory lock and replaces the file by an atomic rename,
//! which makes one-time burns safe between a standalone pairing command and a running server.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::error::CoreError;
use crate::storage::Storage;

/// Random bytes behind a device token, giving 256 bits of entropy.
const TOKEN_BYTES: usize = 32;
/// Random bytes behind a pairing code; ten bytes are short enough to type but still unguessable.
const PAIRING_CODE_BYTES: usize = 10;
/// Lifetime of a pairing code in milliseconds.
const PAIRING_TTL_MS: i64 = 300_000;
/// On-disk schema version of the pairing file.
const PAIRING_FILE_VERSION: u32 = 1;
/// Failed attempts allowed from one address before a cooldown starts.
const RATE_LIMIT_THRESHOLD: u32 = 5;
/// First cooldown length in milliseconds; each later failure doubles it.
const RATE_LIMIT_BASE_MS: i64 = 30_000;
/// Upper bound of a cooldown in milliseconds.
const RATE_LIMIT_MAX_MS: i64 = 900_000;
/// Device name reported for the ephemeral local token.
const LOCAL_DEVICE_NAME: &str = "local";
/// Minimum interval in milliseconds between `last_used_at` writes for one token.
///
/// The write is a best-effort usage timestamp, not part of the authorization decision, so skipping
/// a refresh inside this window cannot weaken revocation: a revoked row is filtered out by the
/// lookup itself.
const LAST_USED_THROTTLE_MS: i64 = 60_000;

/// Identity resolved from a verified token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthContext {
    /// Row id of a persisted device token; `None` for the ephemeral local token.
    pub token_id: Option<String>,
    /// Device that presented the token.
    pub device_name: String,
}

/// Public metadata of a persisted device token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthTokenInfo {
    /// Primary key of the `auth_tokens` row.
    pub token_id: String,
    /// Human-readable name supplied when the token was issued.
    pub device_name: String,
    /// Issue time in epoch milliseconds.
    pub created_at: i64,
    /// Last successful verification, if the token has been used.
    pub last_used_at: Option<i64>,
    /// Revocation time, if the token is no longer valid.
    pub revoked_at: Option<i64>,
}

/// Issues and verifies device tokens against the host database.
///
/// The service optionally holds an ephemeral token supplied out of band, for example through an
/// environment variable. That token is compared in constant time and is never persisted.
#[derive(Clone)]
pub struct TokenService {
    storage: Storage,
    memory_token: Option<String>,
}

impl TokenService {
    /// Create a service backed by `storage` with no ephemeral token.
    pub fn new(storage: Storage) -> Self {
        Self {
            storage,
            memory_token: None,
        }
    }

    /// Create a service that also accepts `token` as an ephemeral local credential.
    pub fn with_memory_token(storage: Storage, token: &str) -> Self {
        Self {
            storage,
            memory_token: Some(token.to_string()),
        }
    }

    /// Generate a fresh 256-bit token encoded as 64 lowercase hex characters.
    pub fn generate_token() -> String {
        let mut bytes = [0u8; TOKEN_BYTES];
        rand::rng().fill_bytes(&mut bytes);
        hex::encode(bytes)
    }

    /// Issue a persisted device token and return its plaintext once together with its metadata.
    pub async fn issue_device_token(
        &self,
        device_name: &str,
    ) -> Result<(String, AuthTokenInfo), CoreError> {
        let token = Self::generate_token();
        let token_hash = sha256_hex(&token);
        let token_id = Uuid::now_v7().to_string();
        let created_at = crate::now_ms();

        sqlx::query(
            "INSERT INTO auth_tokens \
             (token_id, device_name, token_hash, scopes_json, created_at, last_used_at, revoked_at) \
             VALUES (?, ?, ?, ?, ?, NULL, NULL)",
        )
        .bind(&token_id)
        .bind(device_name)
        .bind(&token_hash)
        .bind(r#"["*"]"#)
        .bind(created_at)
        .execute(self.storage.write_pool())
        .await?;

        Ok((
            token,
            AuthTokenInfo {
                token_id,
                device_name: device_name.to_string(),
                created_at,
                last_used_at: None,
                revoked_at: None,
            },
        ))
    }

    /// Resolve the identity behind `token`, or `None` when it is unknown or revoked.
    ///
    /// An ephemeral token is compared with a constant-time equality check. Any other value is
    /// hashed and matched against a non-revoked `auth_tokens` row on the shared read pool, so an
    /// invalid token never touches the single writer. A successful match refreshes `last_used_at`
    /// only when the stored value is missing or older than [`LAST_USED_THROTTLE_MS`].
    pub async fn verify(&self, token: &str) -> Result<Option<AuthContext>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }

        if let Some(memory) = &self.memory_token
            && bool::from(memory.as_bytes().ct_eq(token.as_bytes()))
        {
            return Ok(Some(AuthContext {
                token_id: None,
                device_name: LOCAL_DEVICE_NAME.to_string(),
            }));
        }

        let token_hash = sha256_hex(token);
        let row = sqlx::query(
            "SELECT token_id, device_name, last_used_at FROM auth_tokens \
             WHERE token_hash = ? AND revoked_at IS NULL",
        )
        .bind(&token_hash)
        .fetch_optional(self.storage.read_pool())
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let token_id: String = row.try_get("token_id")?;
        let device_name: String = row.try_get("device_name")?;
        let last_used_at: Option<i64> = row.try_get("last_used_at")?;
        let now = crate::now_ms();

        let refresh_due = match last_used_at {
            Some(last) => now.saturating_sub(last) >= LAST_USED_THROTTLE_MS,
            None => true,
        };
        if refresh_due {
            let update = sqlx::query("UPDATE auth_tokens SET last_used_at = ? WHERE token_id = ?")
                .bind(now)
                .bind(&token_id)
                .execute(self.storage.write_pool())
                .await;
            if let Err(error) = update {
                tracing::warn!(
                    token_id = %token_id,
                    error = %error,
                    "failed to refresh device token last_used_at"
                );
            }
        }

        Ok(Some(AuthContext {
            token_id: Some(token_id),
            device_name,
        }))
    }

    /// List every persisted device token, including revoked ones, oldest first.
    pub async fn list_tokens(&self) -> Result<Vec<AuthTokenInfo>, CoreError> {
        let rows = sqlx::query(
            "SELECT token_id, device_name, created_at, last_used_at, revoked_at \
             FROM auth_tokens ORDER BY created_at, token_id",
        )
        .fetch_all(self.storage.read_pool())
        .await?;

        let mut tokens = Vec::with_capacity(rows.len());
        for row in &rows {
            tokens.push(AuthTokenInfo {
                token_id: row.try_get("token_id")?,
                device_name: row.try_get("device_name")?,
                created_at: row.try_get("created_at")?,
                last_used_at: row.try_get("last_used_at")?,
                revoked_at: row.try_get("revoked_at")?,
            });
        }
        Ok(tokens)
    }

    /// Mark the persisted token `token_id` as revoked.
    ///
    /// Returns [`CoreError::NotFound`] when no row carries that id.
    pub async fn revoke(&self, token_id: &str) -> Result<(), CoreError> {
        let result = sqlx::query("UPDATE auth_tokens SET revoked_at = ? WHERE token_id = ?")
            .bind(crate::now_ms())
            .bind(token_id)
            .execute(self.storage.write_pool())
            .await?;

        if result.rows_affected() == 0 {
            return Err(CoreError::NotFound);
        }
        Ok(())
    }
}

/// One-time pairing codes persisted in a lock-protected JSON file.
#[derive(Clone, Debug)]
pub struct PairingStore {
    path: PathBuf,
    lock_path: PathBuf,
}

impl PairingStore {
    /// Create a store backed by the pairing file at `path` and its sibling lock file.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut lock_name = path.as_os_str().to_os_string();
        lock_name.push(".lock");
        Self {
            path,
            lock_path: PathBuf::from(lock_name),
        }
    }

    /// Create and store a new pairing code valid for five minutes from `now_ms`.
    ///
    /// Only the code digest reaches the file. Expired codes are pruned in the same locked rewrite.
    pub fn mint(&self, now_ms: i64) -> Result<String, CoreError> {
        let _lock = self.acquire_lock()?;
        let mut state = self.load()?;
        state.codes.retain(|code| code.expires_at > now_ms);

        let mut bytes = [0u8; PAIRING_CODE_BYTES];
        rand::rng().fill_bytes(&mut bytes);
        let code = hex::encode(bytes);
        state.codes.push(CodeRecord {
            code_hash: sha256_hex(&code),
            created_at: now_ms,
            expires_at: now_ms.saturating_add(PAIRING_TTL_MS),
        });
        self.save(&state)?;
        Ok(code)
    }

    /// Burn `code` and issue a device token for `device_name`.
    pub async fn redeem(
        &self,
        code: &str,
        now_ms: i64,
        device_name: &str,
        tokens: &TokenService,
    ) -> Result<(String, AuthTokenInfo), CoreError> {
        self.finish_redemption(self.redeem_locked(code, now_ms, None)?, device_name, tokens)
            .await
    }

    /// Burn `code` on behalf of `ip`, enforcing that address's failure cooldown.
    pub async fn redeem_from_ip(
        &self,
        code: &str,
        now_ms: i64,
        ip: &str,
        device_name: &str,
        tokens: &TokenService,
    ) -> Result<(String, AuthTokenInfo), CoreError> {
        self.finish_redemption(
            self.redeem_locked(code, now_ms, Some(ip))?,
            device_name,
            tokens,
        )
        .await
    }

    async fn finish_redemption(
        &self,
        outcome: Redemption,
        device_name: &str,
        tokens: &TokenService,
    ) -> Result<(String, AuthTokenInfo), CoreError> {
        match outcome {
            Redemption::Granted => tokens.issue_device_token(device_name).await,
            Redemption::Rejected => Err(CoreError::Unauthorized(
                "pairing code is unknown, expired or already used".to_string(),
            )),
        }
    }

    /// Consume or reject `code` under the file lock, leaving any token issuance to the caller.
    ///
    /// The burn is written and synced before this returns, so a token is only ever issued after
    /// the code can no longer be redeemed by another process.
    fn redeem_locked(
        &self,
        code: &str,
        now_ms: i64,
        ip: Option<&str>,
    ) -> Result<Redemption, CoreError> {
        let _lock = self.acquire_lock()?;
        let mut state = self.load()?;

        if let Some(address) = ip {
            let blocked = state
                .failures
                .iter()
                .find(|failure| failure.ip == address)
                .is_some_and(|failure| failure.blocked_until > now_ms);
            if blocked {
                return Err(CoreError::RateLimited(
                    "pairing attempts are cooling down".to_string(),
                ));
            }
        }

        let code_hash = sha256_hex(code);
        let matched = state
            .codes
            .iter()
            .position(|record| record.expires_at > now_ms && record.code_hash == code_hash);

        if let Some(index) = matched {
            state.codes.remove(index);
            state.codes.retain(|record| record.expires_at > now_ms);
            if let Some(address) = ip {
                state.failures.retain(|failure| failure.ip != address);
            }
            self.save(&state)?;
            return Ok(Redemption::Granted);
        }

        if let Some(address) = ip {
            if let Some(failure) = state
                .failures
                .iter_mut()
                .find(|failure| failure.ip == address)
            {
                failure.consecutive = failure.consecutive.saturating_add(1);
                failure.blocked_until = cooldown_until(failure.consecutive, now_ms);
            } else {
                state.failures.push(FailureRecord {
                    ip: address.to_string(),
                    consecutive: 1,
                    blocked_until: 0,
                });
            }
            state.codes.retain(|record| record.expires_at > now_ms);
            self.save(&state)?;
        }

        Ok(Redemption::Rejected)
    }

    fn acquire_lock(&self) -> Result<std::fs::File, CoreError> {
        if let Some(parent) = self.lock_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&self.lock_path)?;
        fs2::FileExt::lock_exclusive(&file)?;
        Ok(file)
    }

    fn load(&self) -> Result<PairingFile, CoreError> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(PairingFile::default())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Replace the pairing file with `state` through a synced temp file and an atomic rename.
    fn save(&self, state: &PairingFile) -> Result<(), CoreError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("pairing_codes.json");
        let temp = self
            .path
            .with_file_name(format!(".{file_name}.tmp-{}", Uuid::now_v7()));
        let bytes = serde_json::to_vec(state)?;

        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let write_result = (|| -> std::io::Result<()> {
            let mut file = options.open(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temp, &self.path)?;
            Ok(())
        })();

        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&temp);
            return Err(error.into());
        }

        if let Some(parent) = self.path.parent()
            && let Ok(directory) = std::fs::File::open(parent)
        {
            let _ = directory.sync_all();
        }
        Ok(())
    }
}

/// Whether a locked redemption burned a code or rejected the attempt.
enum Redemption {
    Granted,
    Rejected,
}

/// On-disk pairing document; contains code digests only, never a plaintext code.
#[derive(Debug, Serialize, Deserialize)]
struct PairingFile {
    version: u32,
    codes: Vec<CodeRecord>,
    failures: Vec<FailureRecord>,
}

impl Default for PairingFile {
    fn default() -> Self {
        Self {
            version: PAIRING_FILE_VERSION,
            codes: Vec::new(),
            failures: Vec::new(),
        }
    }
}

/// A pending one-time pairing code.
#[derive(Debug, Serialize, Deserialize)]
struct CodeRecord {
    code_hash: String,
    created_at: i64,
    expires_at: i64,
}

/// Consecutive failed attempts and cooldown of one client address.
#[derive(Debug, Serialize, Deserialize)]
struct FailureRecord {
    ip: String,
    consecutive: u32,
    blocked_until: i64,
}

/// Cooldown expiry after `consecutive` failures, doubling past the threshold and capped.
fn cooldown_until(consecutive: u32, now_ms: i64) -> i64 {
    if consecutive < RATE_LIMIT_THRESHOLD {
        return 0;
    }
    let exponent = (consecutive - RATE_LIMIT_THRESHOLD).min(5);
    let delay = RATE_LIMIT_BASE_MS
        .saturating_mul(1i64 << exponent)
        .min(RATE_LIMIT_MAX_MS);
    now_ms.saturating_add(delay)
}

/// Lowercase hex SHA-256 digest of `value`.
fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
