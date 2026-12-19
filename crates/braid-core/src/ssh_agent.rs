//! Built-in SSH agent: wrapped key storage, signing policies and the agent wire server.
//!
//! Private keys are imported or generated into the host, wrapped with an authenticated cipher
//! under a random master key kept in the OS keychain, and never written to disk in plaintext.
//! Sessions receive only a per-thread Unix socket: the agent reads `sign` requests, enforces the
//! key policy and host-key trust registry, and waits for an operator decision when policy asks.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use signature::Signer;
use sqlx::{Row, Sqlite, Transaction};
use ssh_key::private::{Ed25519Keypair, KeypairData};
use ssh_key::{Algorithm, HashAlg, PrivateKey, PublicKey};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use braid_protocol::domain::{
    ServerEvent, SshAgentSettings, SshAgentState, SshKeyPolicy, SshKeySummary, SshKnownHostSummary,
    SshSignDecision, SshSignReason, SshSignRequest,
};
use braid_protocol::rpc::EventEnvelope;

use crate::error::CoreError;
use crate::ports::SecretStore;
use crate::runtime::event_bus::EventBus;
use crate::storage::Storage;

/// Key under which the host stores the SSH agent master key in the secret backend.
pub const MASTER_KEY_SECRET: &str = "ssh_agent_master_key";

/// Largest single agent frame accepted from a session.
const MAX_AGENT_FRAME: usize = 256 * 1024;

/// How long one signing request may wait for an operator decision before it fails closed.
pub const SIGN_APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// SSH agent wire message identifiers (RFC draft-ietf-sshm-ssh-agent).
const SSH_AGENT_FAILURE: u8 = 5;
const SSH_AGENT_SUCCESS: u8 = 6;
const SSH_AGENTC_REQUEST_IDENTITIES: u8 = 11;
const SSH_AGENT_IDENTITIES_ANSWER: u8 = 12;
const SSH_AGENTC_SIGN_REQUEST: u8 = 13;
const SSH_AGENT_SIGN_RESPONSE: u8 = 14;
const SSH_AGENTC_EXTENSION: u8 = 27;

const SESSION_BIND_EXTENSION: &str = "session-bind@openssh.com";

/// Serialized envelope of one wrapped private key.
#[derive(Debug, Serialize, Deserialize)]
struct WrappedPrivateKey {
    v: u8,
    nonce: String,
    ciphertext: String,
}

/// One trusted host-key observation from a `session-bind` extension.
#[derive(Debug, Clone)]
struct HostKeyBinding {
    fingerprint: String,
    host_key: Vec<u8>,
    is_forwarding: bool,
}

/// Signing context derived from the connection, thread and workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignContext {
    pub thread_id: String,
    pub repo_path: Option<String>,
    pub host_fingerprint: Option<String>,
    pub host_label: Option<String>,
    pub host_known: bool,
}

/// Result of evaluating a key policy against one signing request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignEvaluation {
    Allowed,
    NeedsApproval(SshSignReason),
    Denied(String),
}

fn secret_error(error: crate::ports::SecretError) -> CoreError {
    match error {
        crate::ports::SecretError::Denied(message) => CoreError::Unauthorized(message),
        other => CoreError::InvalidState(format!("ssh agent secret backend: {other}")),
    }
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::InvalidInput(message.into())
}

fn validate_label(label: &str) -> Result<String, CoreError> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Err(invalid("ssh key label must not be empty"));
    }
    if trimmed.chars().count() > 80 {
        return Err(invalid("ssh key label must be at most 80 characters"));
    }
    Ok(trimmed.to_owned())
}

fn normalize_comment(comment: &str, fallback: &str) -> String {
    let trimmed = comment.trim();
    let chosen = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    chosen.chars().take(200).collect()
}

/// Trim, de-duplicate and validate one key policy document.
pub fn normalize_policy(mut policy: SshKeyPolicy) -> Result<SshKeyPolicy, CoreError> {
    fn normalize_list(values: Vec<String>) -> Vec<String> {
        let mut out: Vec<String> = values
            .into_iter()
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty())
            .collect();
        out.sort();
        out.dedup();
        out
    }
    policy.allowed_thread_ids = normalize_list(policy.allowed_thread_ids);
    policy.allowed_repos = normalize_list(policy.allowed_repos);
    policy.allowed_hosts = normalize_list(policy.allowed_hosts);
    if policy.max_uses == Some(0) {
        return Err(invalid("ssh key max_uses must be at least 1"));
    }
    Ok(policy)
}

/// Evaluate one key policy for a signing request.
///
/// Restrictions in `allowed_*`, expiry and use count are hard denials. A known host is required
/// before a key can sign; an unknown host key always asks the operator. A policy with
/// `auto_approve` signs directly only once every restriction passes and the host is known.
pub fn evaluate_sign_policy(
    policy: &SshKeyPolicy,
    context: &SignContext,
    use_count: u64,
    now: i64,
) -> SignEvaluation {
    if let Some(expires_at) = policy.expires_at
        && now >= expires_at
    {
        return SignEvaluation::Denied("ssh key has expired".to_owned());
    }
    if let Some(max_uses) = policy.max_uses
        && use_count >= u64::from(max_uses)
    {
        return SignEvaluation::Denied("ssh key reached its use limit".to_owned());
    }
    if !policy.allowed_thread_ids.is_empty()
        && !policy
            .allowed_thread_ids
            .iter()
            .any(|allowed| allowed == &context.thread_id)
    {
        return SignEvaluation::Denied("ssh key is not allowed for this session".to_owned());
    }
    if !policy.allowed_repos.is_empty() {
        let repo = context
            .repo_path
            .as_deref()
            .map(|path| path.trim_end_matches('/'));
        let allowed = repo.is_some_and(|repo| {
            policy
                .allowed_repos
                .iter()
                .any(|candidate| candidate == repo)
        });
        if !allowed {
            return SignEvaluation::Denied("ssh key is not allowed for this repository".to_owned());
        }
    }
    if !policy.allowed_hosts.is_empty() {
        let allowed = context.host_label.as_deref().is_some_and(|host| {
            policy
                .allowed_hosts
                .iter()
                .any(|candidate| candidate == host)
        });
        if !allowed {
            return SignEvaluation::Denied("ssh key is not allowed for this host".to_owned());
        }
    }
    if !context.host_known {
        return SignEvaluation::NeedsApproval(SshSignReason::UnknownHostKey);
    }
    if policy.auto_approve {
        SignEvaluation::Allowed
    } else {
        SignEvaluation::NeedsApproval(SshSignReason::PolicyRequiresApproval)
    }
}

fn encode_master_key(bytes: &[u8; 32]) -> String {
    hex::encode(bytes)
}

fn decode_master_key(text: &str) -> Result<Zeroizing<[u8; 32]>, CoreError> {
    let bytes =
        Zeroizing::new(hex::decode(text.trim()).map_err(|_| {
            CoreError::InvalidState("ssh agent master key is malformed".to_owned())
        })?);
    let array: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
        CoreError::InvalidState("ssh agent master key has the wrong length".to_owned())
    })?;
    Ok(Zeroizing::new(array))
}

async fn load_or_create_master_key(
    secrets: &dyn SecretStore,
) -> Result<Zeroizing<[u8; 32]>, CoreError> {
    if let Some(existing) = secrets.get(MASTER_KEY_SECRET).await.map_err(secret_error)? {
        return decode_master_key(&existing);
    }
    let mut bytes = Zeroizing::new([0u8; 32]);
    rand::rng().fill_bytes(bytes.as_mut());
    secrets
        .set(MASTER_KEY_SECRET, &encode_master_key(&bytes))
        .await
        .map_err(secret_error)?;
    Ok(bytes)
}

async fn load_master_key(secrets: &dyn SecretStore) -> Result<Zeroizing<[u8; 32]>, CoreError> {
    let existing = secrets
        .get(MASTER_KEY_SECRET)
        .await
        .map_err(secret_error)?
        .ok_or_else(|| {
            CoreError::InvalidState(
                "ssh agent master key is missing from the secret store".to_owned(),
            )
        })?;
    decode_master_key(&existing)
}

/// Wrap one plaintext private-key document for a specific key identifier.
async fn wrap_private_key(
    secrets: &dyn SecretStore,
    key_id: &str,
    plaintext: &[u8],
) -> Result<String, CoreError> {
    let master = load_or_create_master_key(secrets).await?;
    let cipher = XChaCha20Poly1305::new(&Key::from(*master));
    let mut nonce_bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut nonce_bytes);
    let nonce = XNonce::from(nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: key_id.as_bytes(),
            },
        )
        .map_err(|_| CoreError::InvalidState("ssh key encryption failed".to_owned()))?;
    serde_json::to_string(&WrappedPrivateKey {
        v: 1,
        nonce: base64::engine::general_purpose::STANDARD.encode(nonce_bytes),
        ciphertext: base64::engine::general_purpose::STANDARD.encode(ciphertext),
    })
    .map_err(CoreError::from)
}

async fn unwrap_private_key(
    secrets: &dyn SecretStore,
    key_id: &str,
    wrapped: &str,
) -> Result<Zeroizing<Vec<u8>>, CoreError> {
    let parsed: WrappedPrivateKey = serde_json::from_str(wrapped)
        .map_err(|_| CoreError::InvalidState("stored wrapped ssh key is malformed".to_owned()))?;
    if parsed.v != 1 {
        return Err(CoreError::InvalidState(
            "stored wrapped ssh key uses an unsupported version".to_owned(),
        ));
    }
    let nonce_bytes = base64::engine::general_purpose::STANDARD
        .decode(parsed.nonce)
        .map_err(|_| {
            CoreError::InvalidState("stored wrapped ssh key nonce is malformed".to_owned())
        })?;
    if nonce_bytes.len() != 24 {
        return Err(CoreError::InvalidState(
            "stored wrapped ssh key nonce has the wrong length".to_owned(),
        ));
    }
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(parsed.ciphertext)
        .map_err(|_| CoreError::InvalidState("stored wrapped ssh key is malformed".to_owned()))?;
    let master = load_master_key(secrets).await?;
    let cipher = XChaCha20Poly1305::new(&Key::from(*master));
    let nonce = XNonce::from(<[u8; 24]>::try_from(nonce_bytes.as_slice()).map_err(|_| {
        CoreError::InvalidState("stored wrapped ssh key nonce is malformed".to_owned())
    })?);
    let plaintext = cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &ciphertext,
                aad: key_id.as_bytes(),
            },
        )
        .map_err(|_| CoreError::InvalidState("stored ssh key could not be decrypted".to_owned()))?;
    Ok(Zeroizing::new(plaintext))
}

/// Parse an imported OpenSSH private key, decrypting it when a passphrase was supplied.
pub fn parse_imported_private_key(
    private_key: &str,
    passphrase: Option<&str>,
) -> Result<PrivateKey, CoreError> {
    let key = PrivateKey::from_openssh(private_key.trim())
        .map_err(|error| invalid(format!("invalid OpenSSH private key: {error}")))?;
    let key = if key.is_encrypted() {
        let Some(passphrase) = passphrase.filter(|value| !value.is_empty()) else {
            return Err(invalid("an encrypted private key requires a passphrase"));
        };
        key.decrypt(passphrase.as_bytes())
            .map_err(|_| invalid("private key passphrase was rejected"))?
    } else {
        key
    };
    if key.algorithm() != Algorithm::Ed25519 {
        return Err(invalid(
            "only Ed25519 private keys are supported by the built-in SSH agent",
        ));
    }
    Ok(key)
}

fn key_algorithm(private: &PrivateKey) -> String {
    private.algorithm().as_str().to_owned()
}

fn key_to_projection(private: &PrivateKey) -> Result<(String, String, String), CoreError> {
    let public = private.public_key();
    let openssh = public.to_openssh().map_err(|error| {
        CoreError::InvalidState(format!("ssh public key encoding failed: {error}"))
    })?;
    let fingerprint = public.fingerprint(HashAlg::Sha256).to_string();
    Ok((key_algorithm(private), openssh, fingerprint))
}

fn key_blob_for_summary(summary: &SshKeySummary) -> Option<Vec<u8>> {
    PublicKey::from_openssh(&summary.public_key)
        .ok()
        .and_then(|key| key.to_bytes().ok())
}

fn summary_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<SshKeySummary, CoreError> {
    let policy_json: String = row.try_get("policy_json")?;
    let policy: SshKeyPolicy = serde_json::from_str(&policy_json).unwrap_or_default();
    Ok(SshKeySummary {
        key_id: row.try_get("key_id")?,
        label: row.try_get("label")?,
        algorithm: row.try_get("algorithm")?,
        public_key: row.try_get("public_key")?,
        fingerprint: row.try_get("fingerprint")?,
        comment: row.try_get("comment")?,
        policy,
        use_count: row.try_get::<i64, _>("use_count")?.max(0) as u64,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Load the host SSH agent settings, defaulting to disabled at revision zero.
pub async fn load_settings(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<SshAgentSettings, CoreError> {
    let row = sqlx::query("SELECT enabled, revision FROM ssh_agent_settings WHERE id = 1")
        .fetch_optional(&mut **transaction)
        .await?;
    Ok(row
        .map(|row| -> Result<SshAgentSettings, sqlx::Error> {
            Ok(SshAgentSettings {
                enabled: row.try_get::<i64, _>("enabled")? != 0,
                revision: row.try_get::<i64, _>("revision")?.max(0) as u64,
            })
        })
        .transpose()?
        .unwrap_or_default())
}

/// Toggle the SSH agent switch with optimistic revision checking.
pub async fn update_settings(
    transaction: &mut Transaction<'_, Sqlite>,
    enabled: bool,
    expected_revision: u64,
    now: i64,
) -> Result<SshAgentSettings, CoreError> {
    let current = load_settings(transaction).await?;
    if expected_revision != current.revision {
        return Err(CoreError::InvalidState(format!(
            "conflict: ssh agent settings revision {expected_revision} is stale, current is {}",
            current.revision
        )));
    }
    let revision = current.revision + 1;
    sqlx::query(
        "INSERT INTO ssh_agent_settings (id, enabled, revision, updated_at) VALUES (1, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET enabled = excluded.enabled, revision = excluded.revision, \
         updated_at = excluded.updated_at",
    )
    .bind(i64::from(enabled))
    .bind(revision as i64)
    .bind(now)
    .execute(&mut **transaction)
    .await?;
    Ok(SshAgentSettings { enabled, revision })
}

/// Whether the host-level SSH agent switch is currently enabled.
pub async fn is_enabled(storage: &Storage) -> Result<bool, CoreError> {
    let mut transaction = storage.begin_write().await?;
    let settings = load_settings(&mut transaction).await?;
    transaction.commit().await?;
    Ok(settings.enabled)
}

/// List every managed key without exposing wrapped private material.
pub async fn list_keys(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<SshKeySummary>, CoreError> {
    let rows = sqlx::query(
        "SELECT key_id, label, algorithm, public_key, fingerprint, comment, policy_json, \
         use_count, created_at, updated_at FROM ssh_keys ORDER BY created_at ASC, key_id ASC",
    )
    .fetch_all(&mut **transaction)
    .await?;
    rows.iter().map(summary_from_row).collect()
}

async fn insert_key_row(
    transaction: &mut Transaction<'_, Sqlite>,
    secrets: &dyn SecretStore,
    label: &str,
    comment: &str,
    private: &PrivateKey,
    now: i64,
) -> Result<SshKeySummary, CoreError> {
    let (algorithm, public_key, fingerprint) = key_to_projection(private)?;
    let duplicate = sqlx::query("SELECT 1 FROM ssh_keys WHERE fingerprint = ?")
        .bind(&fingerprint)
        .fetch_optional(&mut **transaction)
        .await?;
    if duplicate.is_some() {
        return Err(invalid("this ssh key is already managed"));
    }
    let key_id = format!("sshkey_{}", uuid::Uuid::now_v7());
    let plaintext = private
        .to_bytes()
        .map_err(|error| CoreError::InvalidState(format!("ssh key encoding failed: {error}")))?;
    let wrapped = wrap_private_key(secrets, &key_id, &plaintext).await?;
    let policy = serde_json::to_string(&SshKeyPolicy::default())?;
    sqlx::query(
        "INSERT INTO ssh_keys (key_id, label, algorithm, public_key, fingerprint, comment, \
         wrapped_private_key, policy_json, use_count, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
    )
    .bind(&key_id)
    .bind(label)
    .bind(&algorithm)
    .bind(&public_key)
    .bind(&fingerprint)
    .bind(comment)
    .bind(wrapped)
    .bind(&policy)
    .bind(now)
    .bind(now)
    .execute(&mut **transaction)
    .await?;
    Ok(SshKeySummary {
        key_id,
        label: label.to_owned(),
        algorithm,
        public_key,
        fingerprint,
        comment: comment.to_owned(),
        policy: SshKeyPolicy::default(),
        use_count: 0,
        created_at: now,
        updated_at: now,
    })
}

/// Generate one wrapped Ed25519 key and persist it.
pub async fn generate_key(
    transaction: &mut Transaction<'_, Sqlite>,
    secrets: &dyn SecretStore,
    label: &str,
    comment: &str,
    now: i64,
) -> Result<SshKeySummary, CoreError> {
    let label = validate_label(label)?;
    let comment = normalize_comment(comment, &label);
    let mut seed = Zeroizing::new([0u8; 32]);
    rand::rng().fill_bytes(seed.as_mut());
    let pair = Ed25519Keypair::from_seed(&seed);
    let private = PrivateKey::new(KeypairData::Ed25519(pair), comment.clone())
        .map_err(|error| invalid(format!("could not construct ssh key: {error}")))?;
    insert_key_row(transaction, secrets, &label, &comment, &private, now).await
}

/// Import an OpenSSH private key into the wrapped key store.
pub async fn import_key(
    transaction: &mut Transaction<'_, Sqlite>,
    secrets: &dyn SecretStore,
    label: &str,
    private_key: &str,
    passphrase: Option<&str>,
    now: i64,
) -> Result<SshKeySummary, CoreError> {
    let label = validate_label(label)?;
    let private = parse_imported_private_key(private_key, passphrase)?;
    let comment = normalize_comment(private.comment().as_ref(), &label);
    insert_key_row(transaction, secrets, &label, &comment, &private, now).await
}

/// Change one key's label and/or policy.
pub async fn update_key(
    transaction: &mut Transaction<'_, Sqlite>,
    key_id: &str,
    label: Option<&str>,
    policy: Option<SshKeyPolicy>,
    now: i64,
) -> Result<SshKeySummary, CoreError> {
    let row = sqlx::query(
        "SELECT key_id, label, algorithm, public_key, fingerprint, comment, policy_json, \
         use_count, created_at, updated_at FROM ssh_keys WHERE key_id = ?",
    )
    .bind(key_id)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(CoreError::NotFound)?;
    let mut summary = summary_from_row(&row)?;
    if let Some(label) = label {
        summary.label = validate_label(label)?;
    }
    if let Some(policy) = policy {
        summary.policy = normalize_policy(policy)?;
    }
    let policy_json = serde_json::to_string(&summary.policy)?;
    let changed = sqlx::query(
        "UPDATE ssh_keys SET label = ?, policy_json = ?, updated_at = ? WHERE key_id = ?",
    )
    .bind(&summary.label)
    .bind(&policy_json)
    .bind(now)
    .bind(key_id)
    .execute(&mut **transaction)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(CoreError::NotFound);
    }
    summary.updated_at = now;
    Ok(summary)
}

/// Remove one managed key.
pub async fn delete_key(
    transaction: &mut Transaction<'_, Sqlite>,
    key_id: &str,
) -> Result<(), CoreError> {
    let changed = sqlx::query("DELETE FROM ssh_keys WHERE key_id = ?")
        .bind(key_id)
        .execute(&mut **transaction)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(CoreError::NotFound);
    }
    Ok(())
}

fn known_host_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<SshKnownHostSummary, CoreError> {
    Ok(SshKnownHostSummary {
        fingerprint: row.try_get("fingerprint")?,
        host: row.try_get("host")?,
        algorithm: row.try_get("algorithm")?,
        public_key: row.try_get("public_key")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// List every trusted host-key fingerprint.
pub async fn list_known_hosts(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<SshKnownHostSummary>, CoreError> {
    let rows = sqlx::query(
        "SELECT fingerprint, host, algorithm, public_key, created_at, updated_at \
         FROM ssh_known_hosts ORDER BY created_at ASC, fingerprint ASC",
    )
    .fetch_all(&mut **transaction)
    .await?;
    rows.iter().map(known_host_from_row).collect()
}

async fn insert_known_host(
    transaction: &mut Transaction<'_, Sqlite>,
    host: Option<&str>,
    public_key: &PublicKey,
    now: i64,
) -> Result<SshKnownHostSummary, CoreError> {
    let openssh = public_key
        .to_openssh()
        .map_err(|error| invalid(format!("invalid host public key: {error}")))?;
    let fingerprint = public_key.fingerprint(HashAlg::Sha256).to_string();
    let algorithm = public_key.algorithm().as_str().to_owned();
    sqlx::query(
        "INSERT INTO ssh_known_hosts (fingerprint, host, algorithm, public_key, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(fingerprint) DO UPDATE SET host = excluded.host, \
         algorithm = excluded.algorithm, public_key = excluded.public_key, updated_at = excluded.updated_at",
    )
    .bind(&fingerprint)
    .bind(host)
    .bind(&algorithm)
    .bind(&openssh)
    .bind(now)
    .bind(now)
    .execute(&mut **transaction)
    .await?;
    let created_at = sqlx::query("SELECT created_at FROM ssh_known_hosts WHERE fingerprint = ?")
        .bind(&fingerprint)
        .fetch_one(&mut **transaction)
        .await?
        .try_get("created_at")?;
    Ok(SshKnownHostSummary {
        fingerprint,
        host: host.map(ToOwned::to_owned),
        algorithm,
        public_key: openssh,
        created_at,
        updated_at: now,
    })
}

/// Trust one host public key under an optional host label.
pub async fn upsert_known_host(
    transaction: &mut Transaction<'_, Sqlite>,
    host: &str,
    public_key: &str,
    now: i64,
) -> Result<SshKnownHostSummary, CoreError> {
    let host = host.trim();
    if host.chars().count() > 255 {
        return Err(invalid("host label must be at most 255 characters"));
    }
    let public_key = PublicKey::from_openssh(public_key.trim())
        .map_err(|error| invalid(format!("invalid ssh host public key: {error}")))?;
    insert_known_host(
        transaction,
        (!host.is_empty()).then_some(host),
        &public_key,
        now,
    )
    .await
}

/// Forget one trusted host-key fingerprint.
pub async fn delete_known_host(
    transaction: &mut Transaction<'_, Sqlite>,
    fingerprint: &str,
) -> Result<(), CoreError> {
    let changed = sqlx::query("DELETE FROM ssh_known_hosts WHERE fingerprint = ?")
        .bind(fingerprint)
        .execute(&mut **transaction)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(CoreError::NotFound);
    }
    Ok(())
}

fn sign_request_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<SshSignRequest, CoreError> {
    let reason_raw: String = row.try_get("reason")?;
    let reason = match reason_raw.as_str() {
        "unknown_host_key" => SshSignReason::UnknownHostKey,
        _ => SshSignReason::PolicyRequiresApproval,
    };
    Ok(SshSignRequest {
        request_id: row.try_get("request_id")?,
        thread_id: row.try_get("thread_id")?,
        key_id: row.try_get("key_id")?,
        key_label: row.try_get("key_label")?,
        fingerprint: row.try_get("fingerprint")?,
        algorithm: row.try_get("algorithm")?,
        reason,
        host_fingerprint: row.try_get("host_fingerprint")?,
        host_label: row.try_get("host_label")?,
        repo_path: row.try_get("repo_path")?,
        data_sha256: row.try_get("data_sha256")?,
        created_at: row.try_get("created_at")?,
    })
}

/// List sign requests still awaiting a decision.
pub async fn list_pending_sign_requests(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<SshSignRequest>, CoreError> {
    let rows = sqlx::query(
        "SELECT request_id, thread_id, key_id, key_label, fingerprint, algorithm, reason, \
         host_fingerprint, host_label, repo_path, data_sha256, created_at \
         FROM ssh_sign_requests WHERE status = 'pending' ORDER BY created_at ASC, request_id ASC",
    )
    .fetch_all(&mut **transaction)
    .await?;
    rows.iter().map(sign_request_from_row).collect()
}

/// Cancel pending sign requests left over from a previous process.
pub async fn cancel_stale_sign_requests(
    transaction: &mut Transaction<'_, Sqlite>,
    now: i64,
) -> Result<u64, CoreError> {
    let changed = sqlx::query(
        "UPDATE ssh_sign_requests SET status = 'cancelled', decision = 'deny', resolved_at = ? \
         WHERE status = 'pending'",
    )
    .bind(now)
    .execute(&mut **transaction)
    .await?
    .rows_affected();
    Ok(changed)
}

/// Resolve one pending sign request in the caller's transaction.
pub async fn resolve_sign_request(
    transaction: &mut Transaction<'_, Sqlite>,
    request_id: &str,
    decision: SshSignDecision,
    now: i64,
) -> Result<SshSignRequest, CoreError> {
    let row = sqlx::query(
        "SELECT request_id, thread_id, key_id, key_label, fingerprint, algorithm, reason, \
         host_fingerprint, host_label, repo_path, data_sha256, created_at, status \
         FROM ssh_sign_requests WHERE request_id = ?",
    )
    .bind(request_id)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(CoreError::NotFound)?;
    let status: String = row.try_get("status")?;
    if status != "pending" {
        return Err(CoreError::InvalidState(
            "ssh signing request is no longer pending".to_owned(),
        ));
    }
    sqlx::query(
        "UPDATE ssh_sign_requests SET status = ?, decision = ?, resolved_at = ? WHERE request_id = ?",
    )
    .bind(decision.as_str())
    .bind(decision.as_str())
    .bind(now)
    .bind(request_id)
    .execute(&mut **transaction)
    .await?;
    sign_request_from_row(&row)
}

/// Snapshot of the SSH agent settings, keys, known hosts and pending sign requests.
pub async fn load_state(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<SshAgentState, CoreError> {
    Ok(SshAgentState {
        settings: load_settings(transaction).await?,
        keys: list_keys(transaction).await?,
        known_hosts: list_known_hosts(transaction).await?,
        pending_sign_requests: list_pending_sign_requests(transaction).await?,
    })
}

async fn thread_repo_path(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Option<String>, CoreError> {
    let row = sqlx::query(
        "SELECT w.worktree_path FROM proj_threads t \
         JOIN proj_workspaces w ON w.workspace_id = t.workspace_id \
         WHERE t.thread_id = ?",
    )
    .bind(thread_id)
    .fetch_optional(&mut **transaction)
    .await?;
    match row {
        Some(row) => Ok(Some(row.try_get("worktree_path")?)),
        None => Ok(None),
    }
}

async fn thread_has_signing_capability(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<bool, CoreError> {
    let scope = crate::isolation::load_access_scope(transaction, thread_id).await?;
    Ok(scope.ssh_agent_access
        || scope.capabilities.iter().any(|capability| {
            matches!(
                capability,
                braid_protocol::domain::SessionCapability::Signing
                    | braid_protocol::domain::SessionCapability::SshAgent
            )
        }))
}

async fn known_host_label(
    transaction: &mut Transaction<'_, Sqlite>,
    fingerprint: &str,
) -> Result<Option<Option<String>>, CoreError> {
    let row = sqlx::query("SELECT host FROM ssh_known_hosts WHERE fingerprint = ?")
        .bind(fingerprint)
        .fetch_optional(&mut **transaction)
        .await?;
    Ok(row.map(|row| row.try_get::<Option<String>, _>("host").ok().flatten()))
}

/// Shared runtime state of the built-in SSH agent.
///
/// The hub owns the per-session socket listeners, the waiting sign requests and the broadcast of
/// host-scoped sign events. Storage functions above stay transaction-compatible so the serial
/// orchestrator actor and the socket handler share one source of truth.
pub struct SshAgentHub {
    storage: Storage,
    secrets: Arc<dyn SecretStore>,
    bus: Arc<EventBus>,
    data_dir: PathBuf,
    host_id: String,
    waiters: Mutex<HashMap<String, oneshot::Sender<SshSignDecision>>>,
    #[cfg(unix)]
    listeners: tokio::sync::Mutex<HashMap<String, PathBuf>>,
    approval_timeout: Duration,
}

impl fmt::Debug for SshAgentHub {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SshAgentHub")
            .field("data_dir", &self.data_dir)
            .field("host_id", &self.host_id)
            .finish_non_exhaustive()
    }
}

impl SshAgentHub {
    /// Build the hub over one host storage, secret backend and event bus.
    pub fn new(
        storage: Storage,
        secrets: Arc<dyn SecretStore>,
        bus: Arc<EventBus>,
        data_dir: PathBuf,
        host_id: Option<String>,
    ) -> Self {
        Self {
            storage,
            secrets,
            bus,
            data_dir,
            host_id: host_id.unwrap_or_else(|| "local".to_owned()),
            waiters: Mutex::new(HashMap::new()),
            #[cfg(unix)]
            listeners: tokio::sync::Mutex::new(HashMap::new()),
            approval_timeout: SIGN_APPROVAL_TIMEOUT,
        }
    }

    /// Secret backend used to wrap and unwrap managed keys.
    pub fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    /// Host data directory holding the session runtime sockets.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Per-session agent socket path that the sandbox compiles into `SSH_AUTH_SOCK`.
    pub fn socket_path(&self, thread_id: &str) -> PathBuf {
        self.data_dir
            .join(crate::isolation::SESSION_RUNTIME_DIR)
            .join(thread_id)
            .join("ssh")
            .join("agent.sock")
    }

    fn broadcast(&self, event: ServerEvent) {
        self.bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: format!("host:{}", self.host_id),
            event,
        });
    }

    /// Cancel sign requests persisted by a previous process before the host starts serving.
    pub async fn cancel_stale_requests(&self) -> Result<u64, CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let cancelled = cancel_stale_sign_requests(&mut transaction, crate::now_ms()).await?;
        transaction.commit().await?;
        Ok(cancelled)
    }

    /// Bind the session's Unix socket once and start accepting agent connections.
    #[cfg(unix)]
    pub async fn ensure_session_socket(
        self: &Arc<Self>,
        thread_id: &str,
    ) -> Result<PathBuf, CoreError> {
        let mut listeners = self.listeners.lock().await;
        if let Some(path) = listeners.get(thread_id) {
            if path.exists() {
                return Ok(path.clone());
            }
            listeners.remove(thread_id);
        }
        let path = self.socket_path(thread_id);
        if let Some(parent) = path.parent() {
            create_private_dir(parent)?;
        }
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        let hub = Arc::clone(self);
        let owned_thread = thread_id.to_owned();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let connection_hub = Arc::clone(&hub);
                        let connection_thread = owned_thread.clone();
                        tokio::spawn(async move {
                            connection_hub
                                .handle_connection(&connection_thread, stream)
                                .await;
                        });
                    }
                    Err(error) => {
                        tracing::debug!(%error, "ssh agent socket accept failed");
                        break;
                    }
                }
            }
        });
        listeners.insert(thread_id.to_owned(), path.clone());
        Ok(path)
    }

    /// Bind the session's Unix socket once and start accepting agent connections.
    #[cfg(not(unix))]
    pub async fn ensure_session_socket(
        self: &Arc<Self>,
        _thread_id: &str,
    ) -> Result<PathBuf, CoreError> {
        Err(CoreError::InvalidState(
            "the built-in SSH agent requires Unix domain sockets".to_owned(),
        ))
    }

    /// Wake the socket handler waiting on one resolved sign request.
    pub fn wake_waiter(&self, request_id: &str, decision: SshSignDecision) {
        let sender = self
            .waiters
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(request_id);
        if let Some(sender) = sender {
            let _ = sender.send(decision);
        }
    }

    #[cfg(unix)]
    async fn handle_connection(self: Arc<Self>, thread_id: &str, mut stream: UnixStream) {
        let mut binding: Option<HostKeyBinding> = None;
        loop {
            let frame = match read_frame(&mut stream).await {
                Ok(Some(frame)) => frame,
                Ok(None) | Err(_) => break,
            };
            let response = self
                .process_frame(thread_id, &mut binding, &frame)
                .await
                .unwrap_or_else(failure_frame);
            if write_frame(&mut stream, &response).await.is_err() {
                break;
            }
        }
    }

    async fn process_frame(
        self: &Arc<Self>,
        thread_id: &str,
        binding: &mut Option<HostKeyBinding>,
        frame: &[u8],
    ) -> Option<Vec<u8>> {
        let (&kind, body) = frame.split_first()?;
        match kind {
            SSH_AGENTC_REQUEST_IDENTITIES => Some(self.list_identities(thread_id).await),
            SSH_AGENTC_SIGN_REQUEST => Some(self.handle_sign(thread_id, binding, body).await),
            SSH_AGENTC_EXTENSION => Some(handle_extension(binding, body)),
            _ => Some(failure_frame()),
        }
    }

    async fn list_identities(&self, thread_id: &str) -> Vec<u8> {
        let Ok(enabled) = is_enabled(&self.storage).await else {
            return failure_frame();
        };
        if !enabled {
            return failure_frame();
        }
        let lookup = async {
            let mut transaction = self.storage.begin_write().await?;
            if !thread_has_signing_capability(&mut transaction, thread_id).await? {
                return Err(CoreError::Unauthorized(
                    "session does not hold the signing capability".to_owned(),
                ));
            }
            let keys = list_keys(&mut transaction).await?;
            transaction.commit().await?;
            Ok(keys)
        }
        .await;
        let Ok(keys) = lookup else {
            return failure_frame();
        };
        let now = crate::now_ms();
        let mut body = vec![SSH_AGENT_IDENTITIES_ANSWER];
        let usable: Vec<SshKeySummary> = keys
            .into_iter()
            .filter(|key| {
                if let Some(expires_at) = key.policy.expires_at
                    && now >= expires_at
                {
                    return false;
                }
                if let Some(max_uses) = key.policy.max_uses
                    && key.use_count >= u64::from(max_uses)
                {
                    return false;
                }
                key.policy.allowed_thread_ids.is_empty()
                    || key
                        .policy
                        .allowed_thread_ids
                        .iter()
                        .any(|id| id == thread_id)
            })
            .collect();
        write_u32(&mut body, usable.len() as u32);
        for key in usable {
            let Some(blob) = key_blob_for_summary(&key) else {
                continue;
            };
            write_string(&mut body, &blob);
            let comment = if key.comment.trim().is_empty() {
                key.label.as_bytes()
            } else {
                key.comment.as_bytes()
            };
            write_string(&mut body, comment);
        }
        body
    }

    async fn handle_sign(
        self: &Arc<Self>,
        thread_id: &str,
        binding: &mut Option<HostKeyBinding>,
        body: &[u8],
    ) -> Vec<u8> {
        let mut reader = WireReader::new(body);
        let Some(key_blob) = reader.read_string() else {
            return failure_frame();
        };
        let Some(data) = reader.read_string() else {
            return failure_frame();
        };
        let _flags = reader.read_u32().unwrap_or(0);
        if binding.as_ref().is_some_and(|value| value.is_forwarding) {
            return failure_frame();
        }
        match self
            .authorize_and_sign(thread_id, binding, key_blob, data)
            .await
        {
            Ok(signature_blob) => {
                let mut response = vec![SSH_AGENT_SIGN_RESPONSE];
                write_string(&mut response, &signature_blob);
                response
            }
            Err(()) => failure_frame(),
        }
    }

    async fn authorize_and_sign(
        self: &Arc<Self>,
        thread_id: &str,
        binding: &Option<HostKeyBinding>,
        key_blob: &[u8],
        data: &[u8],
    ) -> Result<Vec<u8>, ()> {
        let mut transaction = self.storage.begin_write().await.map_err(|_| ())?;
        let settings = load_settings(&mut transaction).await.map_err(|_| ())?;
        if !settings.enabled {
            return Err(());
        }
        if !thread_has_signing_capability(&mut transaction, thread_id)
            .await
            .map_err(|_| ())?
        {
            return Err(());
        }
        let repo_path = thread_repo_path(&mut transaction, thread_id)
            .await
            .map_err(|_| ())?;
        let keys = list_keys(&mut transaction).await.map_err(|_| ())?;
        let Some(key) = keys
            .into_iter()
            .find(|key| key_blob_for_summary(key).as_deref() == Some(key_blob))
        else {
            return Err(());
        };
        let now = crate::now_ms();
        let (host_fingerprint, host_label, host_known) = match binding {
            Some(binding) => {
                let known = known_host_label(&mut transaction, &binding.fingerprint)
                    .await
                    .map_err(|_| ())?;
                match known {
                    Some(label) => (Some(binding.fingerprint.clone()), label, true),
                    None => (Some(binding.fingerprint.clone()), None, false),
                }
            }
            None => (None, None, true),
        };
        let context = SignContext {
            thread_id: thread_id.to_owned(),
            repo_path: repo_path.clone(),
            host_fingerprint: host_fingerprint.clone(),
            host_label: host_label.clone(),
            host_known,
        };
        let evaluation = evaluate_sign_policy(&key.policy, &context, key.use_count, now);
        drop(transaction);
        let decision = match evaluation {
            SignEvaluation::Allowed => SshSignDecision::ApproveOnce,
            SignEvaluation::Denied(_) => return Err(()),
            SignEvaluation::NeedsApproval(reason) => {
                self.request_approval(&key, &context, reason, repo_path, data, now)
                    .await?
            }
        };
        if decision == SshSignDecision::Deny {
            return Err(());
        }
        if decision == SshSignDecision::ApproveAlways {
            if let Some(fingerprint) = host_fingerprint.as_deref()
                && !host_known
            {
                let hostkey_blob = binding
                    .as_ref()
                    .map(|binding| binding.host_key.as_slice())
                    .unwrap_or_default();
                if let Ok(public_key) = PublicKey::from_bytes(hostkey_blob) {
                    let mut update = self.storage.begin_write().await.map_err(|_| ())?;
                    insert_known_host(&mut update, None, &public_key, now)
                        .await
                        .map_err(|_| ())?;
                    update.commit().await.map_err(|_| ())?;
                } else {
                    let _ = fingerprint;
                }
            }
            self.mark_key_auto_approved(&key.key_id, thread_id, host_label.as_deref(), now)
                .await
                .map_err(|_| ())?;
        }
        let mut transaction = self.storage.begin_write().await.map_err(|_| ())?;
        let row = sqlx::query("SELECT wrapped_private_key FROM ssh_keys WHERE key_id = ?")
            .bind(&key.key_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| ())?
            .ok_or(())?;
        let wrapped: String = row.try_get("wrapped_private_key").map_err(|_| ())?;
        drop(transaction);
        let plaintext = unwrap_private_key(self.secrets.as_ref(), &key.key_id, &wrapped)
            .await
            .map_err(|_| ())?;
        let private = PrivateKey::from_bytes(&plaintext).map_err(|_| ())?;
        let signature: ssh_key::Signature = private.try_sign(data).map_err(|_| ())?;
        let mut signature_blob = Vec::new();
        write_string(
            &mut signature_blob,
            signature.algorithm().as_str().as_bytes(),
        );
        write_string(&mut signature_blob, signature.as_bytes());
        let mut update = self.storage.begin_write().await.map_err(|_| ())?;
        sqlx::query(
            "UPDATE ssh_keys SET use_count = use_count + 1, updated_at = ? WHERE key_id = ?",
        )
        .bind(now)
        .bind(&key.key_id)
        .execute(&mut *update)
        .await
        .map_err(|_| ())?;
        update.commit().await.map_err(|_| ())?;
        Ok(signature_blob)
    }

    async fn mark_key_auto_approved(
        &self,
        key_id: &str,
        thread_id: &str,
        host_label: Option<&str>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let row = sqlx::query(
            "SELECT key_id, label, algorithm, public_key, fingerprint, comment, policy_json, \
             use_count, created_at, updated_at FROM ssh_keys WHERE key_id = ?",
        )
        .bind(key_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(CoreError::NotFound)?;
        let mut summary = summary_from_row(&row)?;
        summary.policy.auto_approve = true;
        if !summary.policy.allowed_thread_ids.is_empty()
            && !summary
                .policy
                .allowed_thread_ids
                .iter()
                .any(|allowed| allowed == thread_id)
        {
            summary.policy.allowed_thread_ids.push(thread_id.to_owned());
        }
        if let Some(host) = host_label
            && !summary.policy.allowed_hosts.is_empty()
            && !summary
                .policy
                .allowed_hosts
                .iter()
                .any(|allowed| allowed == host)
        {
            summary.policy.allowed_hosts.push(host.to_owned());
        }
        let policy = normalize_policy(summary.policy)?;
        let policy_json = serde_json::to_string(&policy)?;
        sqlx::query("UPDATE ssh_keys SET policy_json = ?, updated_at = ? WHERE key_id = ?")
            .bind(policy_json)
            .bind(now)
            .bind(key_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn request_approval(
        self: &Arc<Self>,
        key: &SshKeySummary,
        context: &SignContext,
        reason: SshSignReason,
        repo_path: Option<String>,
        data: &[u8],
        now: i64,
    ) -> Result<SshSignDecision, ()> {
        let request_id = format!("sshsign_{}", uuid::Uuid::now_v7());
        let digest = hex::encode(Sha256::digest(data));
        let request = SshSignRequest {
            request_id: request_id.clone(),
            thread_id: context.thread_id.clone(),
            key_id: key.key_id.clone(),
            key_label: key.label.clone(),
            fingerprint: key.fingerprint.clone(),
            algorithm: key.algorithm.clone(),
            reason,
            host_fingerprint: context.host_fingerprint.clone(),
            host_label: context.host_label.clone(),
            repo_path,
            data_sha256: digest,
            created_at: now,
        };
        let (sender, receiver) = oneshot::channel();
        {
            let mut transaction = self.storage.begin_write().await.map_err(|_| ())?;
            sqlx::query(
                "INSERT INTO ssh_sign_requests (request_id, thread_id, key_id, key_label, \
                 fingerprint, algorithm, reason, host_fingerprint, host_label, repo_path, \
                 data_sha256, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?)",
            )
            .bind(&request.request_id)
            .bind(&request.thread_id)
            .bind(&request.key_id)
            .bind(&request.key_label)
            .bind(&request.fingerprint)
            .bind(&request.algorithm)
            .bind(request.reason.as_str())
            .bind(&request.host_fingerprint)
            .bind(&request.host_label)
            .bind(&request.repo_path)
            .bind(&request.data_sha256)
            .bind(now)
            .execute(&mut *transaction)
            .await
            .map_err(|_| ())?;
            transaction.commit().await.map_err(|_| ())?;
        }
        self.waiters
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(request_id.clone(), sender);
        self.broadcast(ServerEvent::SshSignRequested {
            request: request.clone(),
        });
        match tokio::time::timeout(self.approval_timeout, receiver).await {
            Ok(Ok(decision)) => {
                if decision == SshSignDecision::ApproveOnce {
                    // The request row was already resolved by the responding command.
                }
                Ok(decision)
            }
            _ => {
                self.waiters
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&request_id);
                if let Ok(mut transaction) = self.storage.begin_write().await
                    && resolve_sign_request(
                        &mut transaction,
                        &request_id,
                        SshSignDecision::Deny,
                        crate::now_ms(),
                    )
                    .await
                    .is_ok()
                {
                    let _ = transaction.commit().await;
                    self.broadcast(ServerEvent::SshSignResolved {
                        request_id,
                        decision: SshSignDecision::Deny,
                    });
                }
                Err(())
            }
        }
    }
}

fn create_private_dir(path: &Path) -> Result<(), CoreError> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn handle_extension(binding: &mut Option<HostKeyBinding>, body: &[u8]) -> Vec<u8> {
    let mut reader = WireReader::new(body);
    let Some(name) = reader.read_string() else {
        return failure_frame();
    };
    if name != SESSION_BIND_EXTENSION.as_bytes() {
        return failure_frame();
    }
    let Some(host_key) = reader.read_string() else {
        return failure_frame();
    };
    let Some(_session_identifier) = reader.read_string() else {
        return failure_frame();
    };
    let Some(_signature) = reader.read_string() else {
        return failure_frame();
    };
    let is_forwarding = reader.read_u8().unwrap_or(0) != 0;
    let Ok(public) = PublicKey::from_bytes(host_key) else {
        return failure_frame();
    };
    *binding = Some(HostKeyBinding {
        fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        host_key: host_key.to_vec(),
        is_forwarding,
    });
    vec![SSH_AGENT_SUCCESS]
}

fn failure_frame() -> Vec<u8> {
    vec![SSH_AGENT_FAILURE]
}

#[cfg(unix)]
async fn read_frame(stream: &mut UnixStream) -> std::io::Result<Option<Vec<u8>>> {
    use tokio::io::AsyncReadExt;
    let mut length = [0u8; 4];
    match stream.read_exact(&mut length).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let size = u32::from_be_bytes(length) as usize;
    if size == 0 || size > MAX_AGENT_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "ssh agent frame exceeds the configured bound",
        ));
    }
    let mut payload = vec![0u8; size];
    stream.read_exact(&mut payload).await?;
    Ok(Some(payload))
}

#[cfg(unix)]
async fn write_frame(stream: &mut UnixStream, payload: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(payload);
    stream.write_all(&frame).await?;
    stream.flush().await
}

struct WireReader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> WireReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn read_u8(&mut self) -> Option<u8> {
        let value = *self.data.get(self.offset)?;
        self.offset += 1;
        Some(value)
    }

    fn read_u32(&mut self) -> Option<u32> {
        let slice = self.data.get(self.offset..self.offset + 4)?;
        self.offset += 4;
        Some(u32::from_be_bytes(slice.try_into().ok()?))
    }

    fn read_string(&mut self) -> Option<&'a [u8]> {
        let length = self.read_u32()? as usize;
        let slice = self.data.get(self.offset..self.offset + length)?;
        self.offset += length;
        Some(slice)
    }
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn write_string(out: &mut Vec<u8>, bytes: &[u8]) {
    write_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}

/// Encode one agent `SIGN_REQUEST` for tests and integration probes.
pub fn encode_sign_request(key_blob: &[u8], data: &[u8]) -> Vec<u8> {
    let mut body = vec![SSH_AGENTC_SIGN_REQUEST];
    write_string(&mut body, key_blob);
    write_string(&mut body, data);
    write_u32(&mut body, 0);
    body
}

/// Encode one agent `session-bind@openssh.com` extension frame for tests.
pub fn encode_session_bind(
    host_key: &[u8],
    session_identifier: &[u8],
    signature: &[u8],
    is_forwarding: bool,
) -> Vec<u8> {
    let mut body = vec![SSH_AGENTC_EXTENSION];
    write_string(&mut body, SESSION_BIND_EXTENSION.as_bytes());
    write_string(&mut body, host_key);
    write_string(&mut body, session_identifier);
    write_string(&mut body, signature);
    body.push(u8::from(is_forwarding));
    body
}

/// Encode one agent `REQUEST_IDENTITIES` frame.
pub fn encode_request_identities() -> Vec<u8> {
    vec![SSH_AGENTC_REQUEST_IDENTITIES]
}
