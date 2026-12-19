//! Coverage for the built-in SSH agent: wrapped key storage, policy evaluation, the agent wire
//! protocol, host-key trust, approvals, the host switch and the runtime RPC surface.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::ports::{ProviderRegistry, SecretError, SecretStore};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, SecretStoreRef};
use braid_core::ssh_agent::{
    self, SignContext, SignEvaluation, SshAgentHub, encode_request_identities, encode_session_bind,
    encode_sign_request, evaluate_sign_policy, normalize_policy,
};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::domain::{
    InteractionMode, PermissionMode, ServerEvent, SshAgentState, SshKeyPolicy, SshSignDecision,
    SshSignReason,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, ThreadCreateParams,
};
use signature::Verifier;
use sqlx::Row;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

#[derive(Default)]
struct MockSecretStore {
    values: Mutex<HashMap<String, String>>,
}

#[async_trait]
impl SecretStore for MockSecretStore {
    async fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self
            .values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(key)
            .cloned())
    }

    async fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(key);
        Ok(())
    }
}

fn short_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("braid-sa-")
        .tempdir_in("/private/tmp")
        .expect("short tempdir")
}

fn storage_config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(storage_config(dir))
        .await
        .expect("storage should open")
}

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

async fn submit(handle: &RuntimeHandle, command_id: &str, command: Command) -> CommandResponse {
    handle
        .submit(envelope(command_id, command))
        .await
        .expect("command should answer")
}

async fn ssh_state(
    handle: &RuntimeHandle,
    command_id: &str,
) -> Result<SshAgentState, CommandResponse> {
    let response = submit(handle, command_id, Command::SshAgentStateGet).await;
    if matches!(
        response.status,
        CommandStatus::Accepted | CommandStatus::AlreadyAccepted
    ) {
        Ok(serde_json::from_value(response.data).expect("ssh agent state DTO"))
    } else {
        Err(response)
    }
}

async fn spawn_runtime(data_dir: &Path, secrets: Arc<MockSecretStore>) -> (Storage, RuntimeHandle) {
    let storage = open_storage(data_dir).await;
    let provider = Arc::new(MockProvider::new(
        "codex",
        ProviderCapabilities {
            supports_session_fork: true,
            ..Default::default()
        },
    ));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let config = RuntimeConfig {
        data_dir: data_dir.to_path_buf(),
        outbox_poll_interval: Duration::from_millis(20),
        maintenance_interval: Duration::from_millis(50),
        secret_store: Some(SecretStoreRef(secrets)),
        ..RuntimeConfig::default()
    };
    let handle = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(data_dir.join("blobs")),
        config,
    )
    .await
    .expect("runtime should spawn");
    (storage, handle)
}

async fn create_signing_thread(storage: &Storage, handle: &RuntimeHandle, root: &Path) -> String {
    std::fs::create_dir_all(root).expect("project root");
    let project = storage
        .create_project("Ssh Agent", &root.to_string_lossy(), "main")
        .await
        .expect("project should be created");
    let response = submit(
        handle,
        "thread-create",
        Command::ThreadCreate(ThreadCreateParams {
            project_id: project.project_id.clone(),
            title: "Agent".to_owned(),
            provider: "codex".to_owned(),
            model: "model-a".to_owned(),
            reasoning_effort: None,
            permission_mode: PermissionMode::Supervised,
            interaction_mode: InteractionMode::Normal,
            workspace_mode: None,
            worktree_base_branch: None,
        }),
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let response = submit(
        handle,
        "isolation-enable",
        Command::ThreadIsolationUpdate {
            thread_id: thread_id.clone(),
            isolation_mode: None,
            ssh_agent_access: None,
            capabilities: Some(vec![braid_protocol::domain::SessionCapability::Signing]),
        },
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    thread_id
}

async fn send_frame(stream: &mut UnixStream, payload: &[u8]) {
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(payload);
    stream.write_all(&frame).await.expect("write frame");
    stream.flush().await.expect("flush frame");
}

async fn recv_frame(stream: &mut UnixStream) -> Vec<u8> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).await.expect("read length");
    let size = u32::from_be_bytes(len) as usize;
    let mut payload = vec![0u8; size];
    stream.read_exact(&mut payload).await.expect("read payload");
    payload
}

fn parse_string<'a>(data: &'a [u8], offset: &mut usize) -> &'a [u8] {
    let len = u32::from_be_bytes(data[*offset..*offset + 4].try_into().unwrap()) as usize;
    *offset += 4;
    let slice = &data[*offset..*offset + len];
    *offset += len;
    slice
}

async fn wait_for_pending(
    handle: &RuntimeHandle,
    timeout_budget: Duration,
) -> braid_protocol::domain::SshSignRequest {
    let started = tokio::time::Instant::now();
    loop {
        let state = ssh_state(handle, &format!("state-{}", uuid::Uuid::now_v7()))
            .await
            .expect("state");
        if let Some(request) = state.pending_sign_requests.first() {
            return request.clone();
        }
        assert!(
            started.elapsed() < timeout_budget,
            "timed out waiting for a pending sign request"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn policy_evaluation_enforces_restrictions_and_auto_approval() {
    let base = SignContext {
        thread_id: "t1".to_owned(),
        repo_path: Some("/repo".to_owned()),
        host_fingerprint: Some("SHA256:host".to_owned()),
        host_label: Some("github.com".to_owned()),
        host_known: true,
    };
    let mut policy = SshKeyPolicy {
        auto_approve: true,
        ..Default::default()
    };
    assert_eq!(
        evaluate_sign_policy(&policy, &base, 0, 100),
        SignEvaluation::Allowed
    );
    let unknown = SignContext {
        host_known: false,
        ..base.clone()
    };
    assert_eq!(
        evaluate_sign_policy(&policy, &unknown, 0, 100),
        SignEvaluation::NeedsApproval(SshSignReason::UnknownHostKey)
    );

    let ask = SshKeyPolicy::default();
    assert_eq!(
        evaluate_sign_policy(&ask, &base, 0, 100),
        SignEvaluation::NeedsApproval(SshSignReason::PolicyRequiresApproval)
    );

    policy.expires_at = Some(100);
    assert!(matches!(
        evaluate_sign_policy(&policy, &base, 0, 100),
        SignEvaluation::Denied(_)
    ));
    policy.expires_at = None;
    policy.max_uses = Some(2);
    assert!(matches!(
        evaluate_sign_policy(&policy, &base, 2, 100),
        SignEvaluation::Denied(_)
    ));
    policy.max_uses = None;
    policy.allowed_thread_ids = vec!["other".to_owned()];
    assert!(matches!(
        evaluate_sign_policy(&policy, &base, 0, 100),
        SignEvaluation::Denied(_)
    ));
    policy.allowed_thread_ids = vec!["t1".to_owned()];
    policy.allowed_repos = vec!["/other".to_owned()];
    assert!(matches!(
        evaluate_sign_policy(&policy, &base, 0, 100),
        SignEvaluation::Denied(_)
    ));
    policy.allowed_repos = vec!["/repo".to_owned()];
    policy.allowed_hosts = vec!["gitlab.com".to_owned()];
    assert!(matches!(
        evaluate_sign_policy(&policy, &base, 0, 100),
        SignEvaluation::Denied(_)
    ));
    policy.allowed_hosts = vec!["github.com".to_owned()];
    assert_eq!(
        evaluate_sign_policy(&policy, &base, 0, 100),
        SignEvaluation::Allowed
    );
}

#[test]
fn policy_normalization_trims_and_rejects_zero_uses() {
    let normalized = normalize_policy(SshKeyPolicy {
        auto_approve: false,
        allowed_thread_ids: vec![" t1 ".to_owned(), "t1".to_owned(), "".to_owned()],
        allowed_repos: vec!["/repo/".to_owned()],
        allowed_hosts: vec!["github.com".to_owned(), " github.com ".to_owned()],
        expires_at: None,
        max_uses: Some(3),
    })
    .expect("valid policy");
    assert_eq!(normalized.allowed_thread_ids, vec!["t1".to_owned()]);
    assert_eq!(normalized.allowed_repos, vec!["/repo".to_owned()]);
    assert_eq!(normalized.allowed_hosts, vec!["github.com".to_owned()]);
    assert!(
        normalize_policy(SshKeyPolicy {
            max_uses: Some(0),
            ..Default::default()
        })
        .is_err()
    );
}

#[tokio::test]
async fn runtime_rpc_wraps_keys_signs_after_approval_and_respects_switch() {
    let dir = short_tempdir();
    let secrets = Arc::new(MockSecretStore::default());
    let (storage, handle) = spawn_runtime(dir.path(), Arc::clone(&secrets)).await;

    let denied = ssh_state(&handle, "state-disabled-host")
        .await
        .unwrap_or_default();
    assert!(!denied.settings.enabled);

    let response = submit(
        &handle,
        "host-switch-on",
        Command::SshAgentSettingsUpdate {
            enabled: true,
            expected_revision: 0,
        },
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let state: SshAgentState = serde_json::from_value(response.data).unwrap();
    assert!(state.settings.enabled);
    assert_eq!(state.settings.revision, 1);

    let stale = submit(
        &handle,
        "host-switch-stale",
        Command::SshAgentSettingsUpdate {
            enabled: false,
            expected_revision: 0,
        },
    )
    .await;
    assert_eq!(stale.status, CommandStatus::Rejected);
    assert_eq!(
        stale.error.as_ref().map(|error| error.code),
        Some(ErrorCode::Conflict)
    );

    let generated = submit(
        &handle,
        "key-generate",
        Command::SshKeyGenerate {
            label: "Work key".to_owned(),
            comment: "work@braid".to_owned(),
        },
    )
    .await;
    assert_eq!(generated.status, CommandStatus::Accepted, "{generated:?}");
    let state: SshAgentState = serde_json::from_value(generated.data).unwrap();
    let key = state.keys.first().cloned().expect("generated key");
    assert_eq!(key.label, "Work key");
    assert_eq!(key.algorithm, "ssh-ed25519");
    assert!(key.public_key.starts_with("ssh-ed25519 "));
    assert!(key.fingerprint.starts_with("SHA256:"));

    let mut transaction = storage.begin_write().await.unwrap();
    let wrapped: String = sqlx::query("SELECT wrapped_private_key FROM ssh_keys WHERE key_id = ?")
        .bind(&key.key_id)
        .fetch_one(&mut *transaction)
        .await
        .unwrap()
        .try_get("wrapped_private_key")
        .unwrap();
    transaction.commit().await.unwrap();
    assert!(!wrapped.contains("OPENSSH PRIVATE KEY"));
    assert!(!wrapped.contains("PRIVATE KEY"));
    assert!(
        secrets
            .get(ssh_agent::MASTER_KEY_SECRET)
            .await
            .unwrap()
            .is_some(),
        "the master key must live in the secret store"
    );

    let thread_id = create_signing_thread(&storage, &handle, &dir.path().join("repo")).await;
    let hub = handle.ssh_agent().expect("hub configured");
    let socket = hub.ensure_session_socket(&thread_id).await.expect("socket");
    let mut stream = UnixStream::connect(&socket).await.expect("connect");

    send_frame(&mut stream, &encode_request_identities()).await;
    let identities = recv_frame(&mut stream).await;
    assert_eq!(identities[0], 12);
    let count = u32::from_be_bytes(identities[1..5].try_into().unwrap());
    assert_eq!(count, 1);
    let mut offset = 5;
    let key_blob = parse_string(&identities, &mut offset).to_vec();
    let comment = parse_string(&identities, &mut offset);
    assert_eq!(comment, b"work@braid");

    let signing_data = b"braid signing probe";
    send_frame(&mut stream, &encode_sign_request(&key_blob, signing_data)).await;
    let request = wait_for_pending(&handle, Duration::from_secs(3)).await;
    assert_eq!(request.key_id, key.key_id);
    assert_eq!(request.thread_id, thread_id);
    assert_eq!(request.reason, SshSignReason::PolicyRequiresApproval);

    let resolved = submit(
        &handle,
        "approve-once",
        Command::SshSignRespond {
            request_id: request.request_id.clone(),
            decision: SshSignDecision::ApproveOnce,
        },
    )
    .await;
    assert_eq!(resolved.status, CommandStatus::Accepted, "{resolved:?}");
    let response = recv_frame(&mut stream).await;
    assert_eq!(response[0], 14, "expected SSH_AGENT_SIGN_RESPONSE");
    let mut offset = 1;
    let signature_blob = parse_string(&response, &mut offset);
    let mut sig_offset = 0;
    let algorithm = parse_string(signature_blob, &mut sig_offset);
    assert_eq!(algorithm, b"ssh-ed25519");
    let signature_bytes = parse_string(signature_blob, &mut sig_offset);
    let public = ssh_key::PublicKey::from_openssh(&key.public_key).unwrap();
    let signature =
        ssh_key::Signature::new(ssh_key::Algorithm::Ed25519, signature_bytes).expect("signature");
    Verifier::verify(&public, signing_data, &signature)
        .expect("signature must verify against the managed public key");

    let state = ssh_state(&handle, "state-after-sign").await.unwrap();
    assert_eq!(state.keys[0].use_count, 1);

    // Denying a request fails the signing call without advancing the use count.
    send_frame(&mut stream, &encode_sign_request(&key_blob, b"deny me")).await;
    let request = wait_for_pending(&handle, Duration::from_secs(3)).await;
    let denied = submit(
        &handle,
        "deny-once",
        Command::SshSignRespond {
            request_id: request.request_id,
            decision: SshSignDecision::Deny,
        },
    )
    .await;
    assert_eq!(denied.status, CommandStatus::Accepted, "{denied:?}");
    let response = recv_frame(&mut stream).await;
    assert_eq!(response[0], 5, "denial must answer SSH_AGENT_FAILURE");
    let state = ssh_state(&handle, "state-after-deny").await.unwrap();
    assert_eq!(state.keys[0].use_count, 1);

    // Revoking the session's signing capability takes effect immediately.
    let revoked = submit(
        &handle,
        "isolation-revoke",
        Command::ThreadIsolationUpdate {
            thread_id: thread_id.clone(),
            isolation_mode: None,
            ssh_agent_access: None,
            capabilities: Some(vec![]),
        },
    )
    .await;
    assert_eq!(revoked.status, CommandStatus::Accepted, "{revoked:?}");
    send_frame(&mut stream, &encode_request_identities()).await;
    let response = recv_frame(&mut stream).await;
    assert_eq!(response[0], 5, "revoked capability must fail identities");
}

#[tokio::test]
async fn identity_requests_and_unknown_host_keys_require_confirmation() {
    let dir = short_tempdir();
    let secrets = Arc::new(MockSecretStore::default());
    let (storage, handle) = spawn_runtime(dir.path(), Arc::clone(&secrets)).await;
    submit(
        &handle,
        "host-on",
        Command::SshAgentSettingsUpdate {
            enabled: true,
            expected_revision: 0,
        },
    )
    .await;
    let generated = submit(
        &handle,
        "key-gen",
        Command::SshKeyGenerate {
            label: "Auto key".to_owned(),
            comment: String::new(),
        },
    )
    .await;
    let state: SshAgentState = serde_json::from_value(generated.data).unwrap();
    let key = state.keys[0].clone();
    let updated = submit(
        &handle,
        "auto-policy",
        Command::SshKeyUpdate {
            key_id: key.key_id.clone(),
            label: None,
            policy: Some(SshKeyPolicy {
                auto_approve: true,
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(updated.status, CommandStatus::Accepted, "{updated:?}");
    let thread_id = create_signing_thread(&storage, &handle, &dir.path().join("repo")).await;
    let hub = handle.ssh_agent().expect("hub");
    let socket = hub.ensure_session_socket(&thread_id).await.expect("socket");
    let mut stream = UnixStream::connect(&socket).await.expect("connect");

    send_frame(&mut stream, &encode_request_identities()).await;
    let identities = recv_frame(&mut stream).await;
    assert_eq!(identities[0], 12);
    let mut offset = 5;
    let key_blob = parse_string(&identities, &mut offset).to_vec();

    // Build a host public key blob for session-bind.
    let host_seed = [7u8; 32];
    let host_pair = ssh_key::private::Ed25519Keypair::from_seed(&host_seed);
    let host_private =
        ssh_key::PrivateKey::new(ssh_key::private::KeypairData::Ed25519(host_pair), "host")
            .unwrap();
    let host_public = host_private.public_key();
    let host_key_blob = host_public.to_bytes().unwrap();
    let host_fingerprint = host_public
        .fingerprint(ssh_key::HashAlg::Sha256)
        .to_string();

    send_frame(
        &mut stream,
        &encode_session_bind(&host_key_blob, b"session", b"signature", false),
    )
    .await;
    assert_eq!(recv_frame(&mut stream).await[0], 6);

    // Even an auto-approved key asks once for an unknown host key.
    send_frame(
        &mut stream,
        &encode_sign_request(&key_blob, b"unknown host"),
    )
    .await;
    let request = wait_for_pending(&handle, Duration::from_secs(3)).await;
    assert_eq!(request.reason, SshSignReason::UnknownHostKey);
    let host_fingerprint_seen = request.host_fingerprint.clone().unwrap();
    assert_eq!(host_fingerprint_seen, host_fingerprint);
    let approved = submit(
        &handle,
        "trust-host-always",
        Command::SshSignRespond {
            request_id: request.request_id,
            decision: SshSignDecision::ApproveAlways,
        },
    )
    .await;
    assert_eq!(approved.status, CommandStatus::Accepted, "{approved:?}");
    assert_eq!(recv_frame(&mut stream).await[0], 14);
    let state = ssh_state(&handle, "state-known").await.unwrap();
    assert!(
        state
            .known_hosts
            .iter()
            .any(|known| known.fingerprint == host_fingerprint),
        "approve-always must remember the host fingerprint"
    );

    // The same host key on a fresh connection no longer prompts.
    let mut second = UnixStream::connect(&socket).await.expect("second connect");
    send_frame(
        &mut second,
        &encode_session_bind(&host_key_blob, b"session-2", b"signature", false),
    )
    .await;
    assert_eq!(recv_frame(&mut second).await[0], 6);
    send_frame(&mut second, &encode_sign_request(&key_blob, b"known host")).await;
    let response = timeout(Duration::from_secs(2), recv_frame(&mut second))
        .await
        .expect("auto-approved signing must not wait on an operator");
    assert_eq!(response[0], 14);

    // Agent forwarding is outside this feature's scope and is refused.
    let mut forwarding = UnixStream::connect(&socket).await.expect("third connect");
    send_frame(
        &mut forwarding,
        &encode_session_bind(&host_key_blob, b"session-3", b"signature", true),
    )
    .await;
    assert_eq!(recv_frame(&mut forwarding).await[0], 6);
    send_frame(
        &mut forwarding,
        &encode_sign_request(&key_blob, b"forwarded"),
    )
    .await;
    assert_eq!(recv_frame(&mut forwarding).await[0], 5);

    // The host switch off fails closed even on an open connection.
    let off = submit(
        &handle,
        "host-off",
        Command::SshAgentSettingsUpdate {
            enabled: false,
            expected_revision: 1,
        },
    )
    .await;
    assert_eq!(off.status, CommandStatus::Accepted);
    send_frame(&mut stream, &encode_request_identities()).await;
    assert_eq!(recv_frame(&mut stream).await[0], 5);
}

#[tokio::test]
async fn imported_key_and_wrong_master_key_behaviour() {
    let dir = short_tempdir();
    let secrets = Arc::new(MockSecretStore::default());
    let (storage, handle) = spawn_runtime(dir.path(), Arc::clone(&secrets)).await;
    let seed = [9u8; 32];
    let pair = ssh_key::private::Ed25519Keypair::from_seed(&seed);
    let private = ssh_key::PrivateKey::new(
        ssh_key::private::KeypairData::Ed25519(pair),
        "imported@test",
    )
    .unwrap();
    let pem = private
        .to_openssh(ssh_key::LineEnding::LF)
        .unwrap()
        .to_string();
    let imported = submit(
        &handle,
        "key-import",
        Command::SshKeyImport {
            label: "Imported".to_owned(),
            private_key: pem.clone(),
            passphrase: None,
        },
    )
    .await;
    assert_eq!(imported.status, CommandStatus::Accepted, "{imported:?}");
    let duplicate = submit(
        &handle,
        "key-import-dup",
        Command::SshKeyImport {
            label: "Again".to_owned(),
            private_key: pem.clone(),
            passphrase: None,
        },
    )
    .await;
    assert_eq!(duplicate.status, CommandStatus::Rejected);
    assert_eq!(
        duplicate.error.as_ref().map(|error| error.code),
        Some(ErrorCode::ValidationFailed)
    );

    let invalid = submit(
        &handle,
        "key-import-garbage",
        Command::SshKeyImport {
            label: "Bad".to_owned(),
            private_key: "not a key".to_owned(),
            passphrase: None,
        },
    )
    .await;
    assert_eq!(invalid.status, CommandStatus::Rejected);

    let state: SshAgentState = serde_json::from_value(imported.data).unwrap();
    let key = state.keys[0].clone();
    assert_eq!(key.comment, "imported@test");
    assert!(key.public_key.starts_with("ssh-ed25519 "));

    // Tampering with the keychain master key makes every signing request fail closed.
    submit(
        &handle,
        "settings-on",
        Command::SshAgentSettingsUpdate {
            enabled: true,
            expected_revision: 0,
        },
    )
    .await;
    submit(
        &handle,
        "auto-approve",
        Command::SshKeyUpdate {
            key_id: key.key_id.clone(),
            label: None,
            policy: Some(SshKeyPolicy {
                auto_approve: true,
                ..Default::default()
            }),
        },
    )
    .await;
    let thread_id = create_signing_thread(&storage, &handle, &dir.path().join("repo")).await;
    let hub = handle.ssh_agent().expect("hub");
    let socket = hub.ensure_session_socket(&thread_id).await.expect("socket");
    let mut stream = UnixStream::connect(&socket).await.expect("connect");
    send_frame(&mut stream, &encode_request_identities()).await;
    let identities = recv_frame(&mut stream).await;
    let mut offset = 5;
    let key_blob = parse_string(&identities, &mut offset).to_vec();

    secrets
        .set(ssh_agent::MASTER_KEY_SECRET, &"00".repeat(32))
        .await
        .unwrap();
    send_frame(&mut stream, &encode_sign_request(&key_blob, b"tampered")).await;
    let response = timeout(Duration::from_secs(2), recv_frame(&mut stream))
        .await
        .expect("tampered key must fail without waiting");
    assert_eq!(response[0], 5);
}

#[tokio::test]
async fn hub_cancels_stale_pending_requests_at_startup() {
    let dir = short_tempdir();
    let storage = open_storage(dir.path()).await;
    let mut transaction = storage.begin_write().await.unwrap();
    sqlx::query(
        "INSERT INTO ssh_sign_requests (request_id, thread_id, key_id, key_label, fingerprint, \
         algorithm, reason, repo_path, data_sha256, status, created_at) \
         VALUES ('stale', 't1', 'k1', 'old', 'SHA256:x', 'ssh-ed25519', 'policy_requires_approval', \
         NULL, 'abc', 'pending', 1)",
    )
    .execute(&mut *transaction)
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    let hub = SshAgentHub::new(
        storage.clone(),
        Arc::new(MockSecretStore::default()),
        Arc::new(braid_core::runtime::EventBus::with_capacity(16)),
        dir.path().to_path_buf(),
        Some("host".to_owned()),
    );
    let cancelled = hub.cancel_stale_requests().await.unwrap();
    assert_eq!(cancelled, 1);
    let mut transaction = storage.begin_write().await.unwrap();
    let pending = ssh_agent::list_pending_sign_requests(&mut transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    assert!(pending.is_empty());
}

#[tokio::test]
async fn ssh_event_decodes_and_is_a_host_summary_event() {
    let request = braid_protocol::domain::SshSignRequest {
        request_id: "r1".to_owned(),
        thread_id: "t1".to_owned(),
        key_id: "k1".to_owned(),
        key_label: "Key".to_owned(),
        fingerprint: "SHA256:x".to_owned(),
        algorithm: "ssh-ed25519".to_owned(),
        reason: SshSignReason::UnknownHostKey,
        host_fingerprint: Some("SHA256:h".to_owned()),
        host_label: None,
        repo_path: Some("/repo".to_owned()),
        data_sha256: "abc".to_owned(),
        created_at: 1,
    };
    let event = ServerEvent::SshSignRequested {
        request: request.clone(),
    };
    let value = serde_json::to_value(&event).unwrap();
    let decoded: ServerEvent = serde_json::from_value(value).unwrap();
    assert_eq!(decoded, event);

    let dir = short_tempdir();
    let storage = open_storage(dir.path()).await;
    let bus = braid_core::runtime::EventBus::with_capacity(16);
    let mut global = bus.open_global_subscription(&storage).await.unwrap();
    bus.broadcast(braid_protocol::rpc::EventEnvelope {
        seq: 0,
        stream_id: "host:local".to_owned(),
        event: event.clone(),
    });
    let envelope = timeout(Duration::from_secs(1), global.rx.recv())
        .await
        .expect("summary frame")
        .expect("frame");
    assert_eq!(envelope.event, event);
    assert!(global.should_deliver(&envelope));
    let _ = CoreError::NotFound;
}
