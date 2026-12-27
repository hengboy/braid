//! End-to-end coverage for the real assembly host bridge: a plugin sidecar reaches providers,
//! workspace context, Agent Team roles/policy and notifications through the real runtime and
//! SQLite storage.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, PluginRuntimeGate, PortError, ProviderAdapter,
    ProviderRegistry, WorktreeCheckout, WorktreeFinishOutcome, WorktreeFinishRequest,
    WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeReopenOutcome, WorktreeReopenRequest,
    WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_plugins::host_version;
use braid_plugins::{HostBridge, PluginService, PluginServiceConfig};
use braid_protocol::domain::{InteractionMode, PermissionMode, WorkspaceMode};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use braid_protocol::plugin::{
    PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind, PluginPanelActionRequest,
    PluginStatus,
};
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus, ThreadCreateParams};
use braid_server::assembly::{self, PluginServiceGate};
use serde_json::{Value, json};
use tempfile::TempDir;

const PLUGIN_KEY: &str = "braid.agent-team";
const PANEL_ID: &str = "bridge-panel";

const BRIDGE_SCRIPT: &str = r#"
const ACKS = [
  "providers:read",
  "workspace:read",
  "role:orchestrate",
  "settings:own",
  "storage:own",
  "notifications:show"
];
let buffer = "";
const pending = new Map();
let nextCallbackId = 1;
const notifications = [];
const seenHostIds = [];

function send(message) {
  process.stdout.write(JSON.stringify(message) + "\n");
}

function callHost(method, params) {
  return new Promise((resolve) => {
    const id = "s-" + (nextCallbackId++);
    pending.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params: params === undefined ? {} : params });
  });
}

async function runCall(call) {
  const reply = await callHost(call.method, call.params);
  if (reply && reply.error) {
    return { ok: false, error: reply.error };
  }
  return { ok: true, result: reply ? reply.result : null };
}

async function handlePanelAction(message) {
  const payload = (message.params && message.params.payload) || {};
  const calls = Array.isArray(payload.calls)
    ? payload.calls
    : payload.method
      ? [{ method: payload.method, params: payload.params }]
      : [];
  const results = [];
  for (const call of calls) {
    results.push(await runCall(call));
  }
  const summary = {
    pid: process.pid,
    notifications,
    seen_host_ids: seenHostIds,
    results,
  };
  if (results.length > 0 && results[0].ok) {
    summary.result = results[0].result;
  }
  const failed = results.find((entry) => !entry.ok);
  if (failed) {
    summary.error = failed.error;
  }
  send({
    jsonrpc: "2.0",
    id: message.id,
    result: { ok: true, message: JSON.stringify(summary), nodes: [] },
  });
}

function handleLine(line) {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.method && message.id !== undefined && message.id !== null) {
    seenHostIds.push(message.id);
    if (message.method === "activate") {
      send({ jsonrpc: "2.0", id: message.id, result: { ok: true, capabilities_ack: ACKS } });
    } else if (message.method === "panel.render") {
      send({ jsonrpc: "2.0", id: message.id, result: { title: "Bridge", nodes: [] } });
    } else if (message.method === "panel.action") {
      handlePanelAction(message);
    } else if (message.method === "deactivate") {
      send({ jsonrpc: "2.0", id: message.id, result: { ok: true } });
      setTimeout(() => process.exit(0), 10);
    } else {
      send({
        jsonrpc: "2.0",
        id: message.id,
        error: { code: -32601, message: "method_not_found" },
      });
    }
    return;
  }
  if (message.method) {
    notifications.push({ method: message.method, params: message.params });
    return;
  }
  if (message.id !== undefined && message.id !== null) {
    const resolver = pending.get(message.id);
    if (resolver) {
      pending.delete(message.id);
      resolver({ result: message.result, error: message.error });
    }
  }
}

process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index !== -1) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf("\n");
    if (line) handleLine(line);
  }
});
"#;

struct BridgeRegistry;

impl ProviderRegistry for BridgeRegistry {
    fn get(&self, _provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        None
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        vec![ProviderSummary {
            provider_id: "alpha".to_owned(),
            display_name: "Alpha Provider".to_owned(),
            version: Some("1.2.3".to_owned()),
            health: ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: None,
            },
            capabilities: ProviderCapabilities::default(),
            models: vec![ModelDescriptor {
                model_id: "model-a".to_owned(),
                display_name: "Model A".to_owned(),
                reasoning_efforts: vec!["low".to_owned(), "high".to_owned()],
                default_reasoning_effort: Some("high".to_owned()),
            }],
            catalog_is_authoritative: true,
        }]
    }
}

struct FakeGit;

#[async_trait]
impl GitWorkspacePort for FakeGit {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError> {
        Err(PortError::new(
            braid_protocol::error::ErrorCode::Internal,
            format!("unexpected worktree request for {}", request.workspace_id),
        ))
    }

    async fn remove_worktree(
        &self,
        _project_id: &str,
        _worktree_path: &Path,
        _force: bool,
    ) -> Result<(), PortError> {
        Ok(())
    }

    async fn reopen_worktree(
        &self,
        _request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, PortError> {
        Err(PortError::git_unavailable("not used"))
    }

    async fn ensure_worktree_locked(
        &self,
        _project_id: &str,
        _worktree_path: &Path,
        _reason: &str,
    ) -> Result<(), PortError> {
        Ok(())
    }

    async fn merge_worktree(
        &self,
        _request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        Err(PortError::git_unavailable("not used"))
    }

    async fn finish_worktree(
        &self,
        _request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError> {
        Err(PortError::git_unavailable("not used"))
    }

    async fn create_checkpoint(
        &self,
        request: CheckpointRequest,
    ) -> Result<CheckpointSnapshot, PortError> {
        Ok(CheckpointSnapshot {
            git_ref: format!(
                "refs/braid/checkpoints/{}/{}",
                request.thread_id, request.checkpoint_id
            ),
            commit_sha: "checkpoint-sha".to_owned(),
            skipped_files: Vec::new(),
        })
    }

    async fn restore_checkpoint(
        &self,
        _request: CheckpointRestoreRequest,
    ) -> Result<CheckpointRestoreOutcome, PortError> {
        Ok(CheckpointRestoreOutcome::default())
    }

    async fn delete_checkpoint(&self, _request: CheckpointDeletion) -> Result<(), PortError> {
        Ok(())
    }
}

fn bridge_manifest() -> Value {
    json!({
        "schema": "braid-plugin",
        "id": "agent-team",
        "publisher": "braid",
        "name": "Bridge Probe",
        "version": "1.0.0",
        "description": "Host bridge integration fixture",
        "execution": "sidecar",
        "engines": { "braid": format!(">={}", host_version()) },
        "main": "bin/bridge-sidecar.mjs",
        "capabilities": [
            "providers:read",
            "workspace:read",
            "role:orchestrate",
            "settings:own",
            "storage:own",
            "notifications:show"
        ],
        "contributes": {
            "panels": [{
                "id": PANEL_ID,
                "title": "Bridge",
                "ui": "components",
                "entry": "ui/panel.json"
            }],
            "settings": [],
            "composerMentions": [],
            "commands": [],
            "mcpServers": [],
            "roles": []
        }
    })
}

fn write_bridge_plugin(root: &Path) {
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::create_dir_all(root.join("ui")).unwrap();
    fs::write(
        root.join("braid-plugin.json"),
        serde_json::to_string_pretty(&bridge_manifest()).unwrap(),
    )
    .unwrap();
    fs::write(root.join("bin/bridge-sidecar.mjs"), BRIDGE_SCRIPT).unwrap();
    fs::write(root.join("ui/panel.json"), "{\"kind\":\"text\"}").unwrap();
}

async fn call_bridge(
    service: &PluginService,
    key: &str,
    panel_id: &str,
    method: &str,
    params: Value,
) -> Value {
    let action = tokio::time::timeout(
        Duration::from_secs(10),
        service.invoke_panel_action(
            key,
            panel_id,
            PluginPanelActionRequest {
                action_id: "bridge.call".into(),
                payload: Some(json!({
                    "calls": [{ "method": method, "params": params }]
                })),
                ..Default::default()
            },
        ),
    )
    .await
    .expect("bridge panel action timed out")
    .expect("bridge panel action failed");
    assert!(action.ok, "panel action response not ok: {action:?}");
    let summary: Value = serde_json::from_str(
        action
            .message
            .as_deref()
            .expect("bridge panel action message"),
    )
    .expect("bridge summary JSON");
    summary["results"][0].clone()
}

async fn call_method(service: &PluginService, method: &str, params: Value) -> Value {
    let first = call_bridge(service, PLUGIN_KEY, PANEL_ID, method, params).await;
    assert_eq!(first["ok"], json!(true), "{method} failed: {first}");
    first["result"].clone()
}

fn assert_no_credentials(value: &Value) {
    let text = value.to_string().to_ascii_lowercase();
    for forbidden in ["api_key", "apikey", "token", "secret", "password"] {
        assert!(
            !text.contains(forbidden),
            "host bridge result must not contain `{forbidden}`: {value}"
        );
    }
}

fn find_role<'a>(roles: &'a [Value], role_id: &str) -> &'a Value {
    roles
        .iter()
        .find(|role| role["role_id"] == json!(role_id))
        .unwrap_or_else(|| panic!("role `{role_id}` missing from {roles:?}"))
}

#[tokio::test]
async fn assembly_host_bridge_serves_plugins_through_real_runtime_and_storage() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.clone(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let blobs = BlobStore::new(data_dir.join("blobs"));

    // Late binding: the plugin service exists before the runtime spawns, with an empty runtime
    // slot; the slots are filled immediately after spawn.
    let slots = assembly::plugin_host_bridge(storage.clone(), None);
    let bridge: Arc<dyn HostBridge> = slots.bridge.clone();
    let plugin_service = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(Vec::new())
            .with_bootstrap_official(false)
            .with_host_bridge(bridge),
    )
    .await
    .expect("plugin service starts");

    let providers: Arc<dyn ProviderRegistry> = Arc::new(BridgeRegistry);
    let ports = RuntimePorts {
        git: Arc::new(FakeGit),
        ..RuntimePorts::default()
    };
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            data_dir: data_dir.clone(),
            trust_store_path: data_dir.join("trusted_actions.json"),
            outbox_poll_interval: Duration::from_millis(10),
            plugin_gate: Arc::new(PluginServiceGate::new(plugin_service.clone())),
            ..RuntimeConfig::default()
        },
        ports,
    )
    .await
    .expect("runtime spawns");
    let _ = slots.runtime.set(runtime.clone());
    let _ = slots.providers.set(providers.clone());

    let root = dir.path().join("repo");
    fs::create_dir_all(&root).expect("project root");
    let project = storage
        .create_project("Bridge Project", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project created");
    let created = runtime
        .submit(CommandEnvelope {
            command_id: "create-bridge-thread".into(),
            command: Command::ThreadCreate(ThreadCreateParams {
                project_id: project.project_id.clone(),
                title: "Bridge Thread".to_owned(),
                provider: "alpha".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: Some("high".to_owned()),
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Main),
                worktree_base_branch: None,
            }),
        })
        .await
        .expect("thread create answered");
    assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
    let thread_id = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();

    let source = dir.path().join("bridge-plugin-source");
    write_bridge_plugin(&source);
    let installed = plugin_service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::LocalPath,
                location: source.to_string_lossy().to_string(),
            },
            approve_access_growth: false,
        })
        .await
        .expect("bridge plugin installs");
    assert_eq!(
        installed.plugin.as_ref().map(|plugin| plugin.status),
        Some(PluginStatus::Active),
        "{installed:?}"
    );
    assert!(plugin_service.is_plugin_active(PLUGIN_KEY));

    // 1. host.providers.list exposes provider/model metadata and default reasoning effort with
    // no credentials anywhere in the payload.
    let providers_result = call_method(&plugin_service, "host.providers.list", json!({})).await;
    let listed = providers_result["providers"]
        .as_array()
        .expect("providers array");
    let alpha = listed
        .iter()
        .find(|provider| provider["provider_id"] == json!("alpha"))
        .expect("alpha provider listed");
    assert_eq!(alpha["display_name"], json!("Alpha Provider"));
    assert_eq!(alpha["health"], json!("ready"));
    let models = alpha["models"].as_array().expect("models array");
    let model = models
        .iter()
        .find(|model| model["model_id"] == json!("model-a"))
        .expect("model-a listed");
    assert_eq!(model["display_name"], json!("Model A"));
    assert_eq!(model["reasoning_efforts"], json!(["low", "high"]));
    assert_eq!(model["default_reasoning_effort"], json!("high"));
    assert_no_credentials(&providers_result);

    // 2. host.workspace.read_info returns project/thread/workspace context with no credentials.
    let workspace_result = call_method(
        &plugin_service,
        "host.workspace.read_info",
        json!({ "project_id": project.project_id, "thread_id": thread_id }),
    )
    .await;
    assert_eq!(workspace_result["project_id"], json!(project.project_id));
    assert_eq!(workspace_result["project_name"], json!("Bridge Project"));
    assert_eq!(workspace_result["default_branch"], json!("main"));
    assert_eq!(workspace_result["thread_id"], json!(thread_id));
    assert_eq!(workspace_result["thread_title"], json!("Bridge Thread"));
    assert_eq!(workspace_result["branch"], json!("main"));
    let working_directory = workspace_result["working_directory"]
        .as_str()
        .expect("working directory");
    assert_eq!(
        Path::new(working_directory).canonicalize().unwrap(),
        root.canonicalize().unwrap()
    );
    assert_no_credentials(&workspace_result);

    // 3. Agent Team roles route through the single authoritative runtime.
    let roles_result = call_method(&plugin_service, "host.agent_team.roles.list", json!({})).await;
    let roles = roles_result["roles"].as_array().expect("roles array");
    for expected in ["orchestrator", "scout", "implementer", "reviewer"] {
        let role = find_role(roles, expected);
        assert_eq!(
            role["system_prompt"],
            json!(""),
            "built-in role `{expected}` prompt must not be exposed"
        );
    }

    let upserted = call_method(
        &plugin_service,
        "host.agent_team.roles.upsert",
        json!({
            "input": {
                "role_id": "builder",
                "display_name": "Builder",
                "provider": "alpha",
                "model": "model-a",
                "system_prompt": "Build things carefully"
            }
        }),
    )
    .await;
    let builder = &upserted["role"];
    assert_eq!(builder["role_id"], json!("builder"));
    assert_eq!(builder["display_name"], json!("Builder"));
    assert_eq!(builder["provider"], json!("alpha"));
    assert_eq!(builder["model"], json!("model-a"));
    assert_eq!(builder["system_prompt"], json!("Build things carefully"));
    assert_eq!(builder["builtin"], json!(false));
    let records = storage
        .list_agent_team_role_profiles()
        .await
        .expect("role records");
    let builder_record = records
        .iter()
        .find(|record| record.role_id == "builder")
        .expect("builder persisted in storage");
    assert_eq!(builder_record.display_name.as_deref(), Some("Builder"));
    assert_eq!(
        builder_record.system_prompt.as_deref(),
        Some("Build things carefully")
    );

    // Custom role previews compose host guardrails with the draft prompt override.
    let preview = call_method(
        &plugin_service,
        "host.agent_team.roles.preview_prompt",
        json!({
            "role_id": "builder",
            "system_prompt_override": "Custom builder prompt"
        }),
    )
    .await;
    let host_guardrails = preview["host_guardrails"]
        .as_str()
        .expect("host_guardrails string");
    let composed_prompt = preview["composed_prompt"]
        .as_str()
        .expect("composed_prompt string");
    assert!(!host_guardrails.is_empty());
    assert_eq!(
        preview["effective_role_prompt"],
        json!("Custom builder prompt")
    );
    assert!(
        composed_prompt.contains("Custom builder prompt"),
        "{composed_prompt}"
    );
    assert!(
        composed_prompt.contains(host_guardrails),
        "composed prompt must embed the immutable host guardrails: {composed_prompt}"
    );

    // Built-in role preview is rejected.
    let builtin_preview = call_bridge(
        &plugin_service,
        PLUGIN_KEY,
        PANEL_ID,
        "host.agent_team.roles.preview_prompt",
        json!({ "role_id": "reviewer", "system_prompt_override": "Custom reviewer prompt" }),
    )
    .await;
    assert_eq!(builtin_preview["ok"], json!(false), "{builtin_preview}");
    assert!(
        builtin_preview["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("cannot be previewed"),
        "{builtin_preview}"
    );

    let deleted = call_method(
        &plugin_service,
        "host.agent_team.roles.delete",
        json!({ "role_id": "builder" }),
    )
    .await;
    assert_eq!(deleted["role_id"], json!("builder"));
    assert_eq!(deleted["deleted"], json!(true));
    let records = storage
        .list_agent_team_role_profiles()
        .await
        .expect("role records");
    assert!(
        !records.iter().any(|record| record.role_id == "builder"),
        "deleted custom role must be removed from storage"
    );
    let roles_result = call_method(&plugin_service, "host.agent_team.roles.list", json!({})).await;
    assert!(
        !roles_result["roles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|role| role["role_id"] == json!("builder"))
    );

    // Built-in prompt upsert is rejected and never persists; model overrides still save.
    let builtin_prompt_upsert = call_bridge(
        &plugin_service,
        PLUGIN_KEY,
        PANEL_ID,
        "host.agent_team.roles.upsert",
        json!({
            "input": {
                "role_id": "scout",
                "system_prompt": "Override scout prompt"
            }
        }),
    )
    .await;
    assert_eq!(
        builtin_prompt_upsert["ok"],
        json!(false),
        "{builtin_prompt_upsert}"
    );
    assert!(
        builtin_prompt_upsert["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("cannot be modified"),
        "{builtin_prompt_upsert}"
    );
    let records = storage
        .list_agent_team_role_profiles()
        .await
        .expect("role records");
    assert!(
        !records.iter().any(|record| record.role_id == "scout"),
        "rejected built-in prompt upsert must not persist"
    );

    let scout_override = call_method(
        &plugin_service,
        "host.agent_team.roles.upsert",
        json!({
            "input": {
                "role_id": "scout",
                "display_name": "Scout Override",
                "provider": "alpha",
                "model": "model-a",
                "prefer_heterogeneous": true
            }
        }),
    )
    .await;
    assert_eq!(scout_override["role"]["role_id"], json!("scout"));
    assert_eq!(scout_override["role"]["display_name"], json!("Scout"));
    assert_eq!(scout_override["role"]["model"], json!("model-a"));
    assert_eq!(scout_override["role"]["prefer_heterogeneous"], json!(true));
    assert_eq!(scout_override["role"]["builtin"], json!(true));
    assert_eq!(scout_override["role"]["system_prompt"], json!(""));
    let reset = call_method(
        &plugin_service,
        "host.agent_team.roles.reset",
        json!({ "role_id": "scout" }),
    )
    .await;
    let reset_scout = find_role(reset["roles"].as_array().expect("reset roles"), "scout");
    assert_eq!(reset_scout["display_name"], json!("Scout"));
    assert_eq!(reset_scout["system_prompt"], json!(""));
    let records = storage
        .list_agent_team_role_profiles()
        .await
        .expect("role records");
    assert!(
        !records.iter().any(|record| record.role_id == "scout"),
        "reset must clear the built-in override row"
    );
    let roles_result = call_method(&plugin_service, "host.agent_team.roles.list", json!({})).await;
    let scout = find_role(roles_result["roles"].as_array().unwrap(), "scout");
    assert_eq!(scout["display_name"], json!("Scout"));
    assert_eq!(scout["system_prompt"], json!(""));

    // 4. Agent Team policy get/update clamps host limits and persists globally.
    let policy_before = call_method(&plugin_service, "host.agent_team.policy.get", json!({})).await;
    assert!(
        policy_before.get("thread_id").is_none(),
        "global policy response must not include a thread id: {policy_before}"
    );
    let default_policy = &policy_before["policy"];
    assert_eq!(default_policy["max_concurrency"], json!(4));
    assert_eq!(default_policy["review_rounds_limit"], json!(2));
    assert_eq!(default_policy["auto_merge_if_clean"], json!(false));
    assert_eq!(default_policy["auto_feedback_to_lead"], json!(true));
    assert!(default_policy.get("review_rounds_used").is_none());

    let updated = call_method(
        &plugin_service,
        "host.agent_team.policy.update",
        json!({
            "max_concurrency": 99,
            "review_rounds_limit": 0,
            "auto_merge_if_clean": true,
            "auto_feedback_to_lead": false
        }),
    )
    .await;
    let updated_policy = &updated["policy"];
    assert_eq!(updated_policy["max_concurrency"], json!(16));
    assert_eq!(updated_policy["review_rounds_limit"], json!(1));
    assert_eq!(updated_policy["auto_merge_if_clean"], json!(true));
    assert_eq!(updated_policy["auto_feedback_to_lead"], json!(false));
    assert!(updated.get("thread_id").is_none());

    let policy_after = call_method(&plugin_service, "host.agent_team.policy.get", json!({})).await;
    assert_eq!(policy_after["policy"], *updated_policy);

    let persisted = storage
        .get_agent_team_policy()
        .await
        .expect("persisted policy");
    assert_eq!(persisted.max_concurrency, 16);
    assert_eq!(persisted.review_rounds_limit, 1);
    assert!(persisted.auto_merge_if_clean);
    assert!(!persisted.auto_feedback_to_lead);

    // 5. Notifications degrade cleanly without a host sink and are audited.
    let notification = call_method(
        &plugin_service,
        "host.notifications.show",
        json!({ "title": "Plugin notice", "body": "Hello from the bridge" }),
    )
    .await;
    assert_eq!(notification["degraded"], json!(true));
    assert_eq!(notification["delivered"], json!(false));
    assert_eq!(notification["reason"], json!("no_notification_bridge"));

    let audit = plugin_service.list_audit(300);
    let bridge_entries: Vec<_> = audit
        .entries
        .iter()
        .filter(|entry| {
            entry.plugin_key == PLUGIN_KEY
                && entry.action == "host_bridge"
                && entry.actor == "sidecar"
        })
        .collect();
    assert!(
        bridge_entries
            .iter()
            .any(|entry| entry.outcome == "ok"
                && entry.detail.contains("method host.providers.list")),
        "{bridge_entries:?}"
    );
    assert!(bridge_entries.iter().any(|entry| {
        entry.outcome == "degraded" && entry.detail.contains("method host.notifications.show")
    }));
    assert!(bridge_entries.iter().any(|entry| {
        entry.outcome == "ok"
            && entry
                .detail
                .contains("method host.agent_team.policy.update")
    }));

    // 6. A plugin without `settings:own` can read roles/policy but writes are capability-denied.
    let readonly_source = dir.path().join("readonly-bridge-plugin-source");
    fs::create_dir_all(readonly_source.join("bin")).expect("readonly bin dir");
    fs::create_dir_all(readonly_source.join("ui")).expect("readonly ui dir");
    let readonly_manifest = json!({
        "schema": "braid-plugin",
        "id": "readonly-probe",
        "publisher": "braid",
        "name": "Readonly Probe",
        "version": "1.0.0",
        "description": "Read-only host bridge fixture",
        "execution": "sidecar",
        "engines": { "braid": format!(">={}", host_version()) },
        "main": "bin/bridge-sidecar.mjs",
        "capabilities": [
            "providers:read",
            "workspace:read",
            "role:orchestrate",
            "storage:own",
            "notifications:show"
        ],
        "contributes": {
            "panels": [{
                "id": PANEL_ID,
                "title": "Bridge",
                "ui": "components",
                "entry": "ui/panel.json"
            }],
            "settings": [],
            "composerMentions": [],
            "commands": [],
            "mcpServers": [],
            "roles": []
        }
    });
    fs::write(
        readonly_source.join("braid-plugin.json"),
        serde_json::to_string_pretty(&readonly_manifest).unwrap(),
    )
    .unwrap();
    let readonly_script = BRIDGE_SCRIPT.replace("  \"settings:own\",\n", "");
    fs::write(
        readonly_source.join("bin/bridge-sidecar.mjs"),
        readonly_script,
    )
    .unwrap();
    fs::write(readonly_source.join("ui/panel.json"), "{\"kind\":\"text\"}").unwrap();
    let readonly_installed = plugin_service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::LocalPath,
                location: readonly_source.to_string_lossy().to_string(),
            },
            approve_access_growth: true,
        })
        .await
        .expect("readonly bridge plugin installs");
    assert_eq!(
        readonly_installed
            .plugin
            .as_ref()
            .map(|plugin| plugin.status),
        Some(PluginStatus::Active),
        "{readonly_installed:?}"
    );
    let readonly_key = "braid.readonly-probe";

    let readonly_roles = call_bridge(
        &plugin_service,
        readonly_key,
        PANEL_ID,
        "host.agent_team.roles.list",
        json!({}),
    )
    .await;
    assert_eq!(readonly_roles["ok"], json!(true), "{readonly_roles}");
    assert!(
        readonly_roles["result"]["roles"]
            .as_array()
            .is_some_and(|roles| roles.len() >= 4),
        "{readonly_roles}"
    );
    let readonly_policy = call_bridge(
        &plugin_service,
        readonly_key,
        PANEL_ID,
        "host.agent_team.policy.get",
        json!({}),
    )
    .await;
    assert_eq!(readonly_policy["ok"], json!(true), "{readonly_policy}");
    assert_eq!(
        readonly_policy["result"]["policy"]["max_concurrency"],
        json!(16)
    );

    let denied_calls = [
        (
            "host.agent_team.roles.upsert",
            json!({ "input": { "role_id": "denied-role" } }),
        ),
        ("host.agent_team.roles.reset", json!({ "role_id": "scout" })),
        (
            "host.agent_team.roles.delete",
            json!({ "role_id": "denied-role" }),
        ),
        (
            "host.agent_team.policy.update",
            json!({ "max_concurrency": 8 }),
        ),
    ];
    for (method, params) in denied_calls {
        let denied = call_bridge(&plugin_service, readonly_key, PANEL_ID, method, params).await;
        assert_eq!(denied["ok"], json!(false), "{method}: {denied}");
        assert_eq!(denied["error"]["code"], json!(-32003), "{method}: {denied}");
        assert_eq!(
            denied["error"]["message"],
            json!("capability_denied"),
            "{method}: {denied}"
        );
    }
    plugin_service
        .uninstall(readonly_key, true)
        .await
        .expect("readonly bridge plugin uninstalls");

    plugin_service
        .uninstall(PLUGIN_KEY, true)
        .await
        .expect("bridge plugin uninstalls");
    runtime.shutdown().await;
}

/// Sidecar whose `activate` handler reaches back into the host bridge: it lists providers and
/// Agent Team roles and only acknowledges activation when both callbacks succeed.
const ACTIVATE_BRIDGE_SCRIPT: &str = r#"
const ACKS = ["providers:read", "role:orchestrate"];
let buffer = "";
const pending = new Map();
let nextCallbackId = 1;

function send(message) {
  process.stdout.write(JSON.stringify(message) + "\n");
}

function callHost(method, params) {
  return new Promise((resolve) => {
    const id = "s-" + (nextCallbackId++);
    pending.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params: params === undefined ? {} : params });
  });
}

async function handleActivate(message) {
  const providersReply = await callHost("host.providers.list", {});
  if (!providersReply || providersReply.error) {
    send({
      jsonrpc: "2.0",
      id: message.id,
      result: {
        ok: false,
        message: "providers.list failed during activate: " + JSON.stringify(providersReply && providersReply.error),
      },
    });
    return;
  }
  const providers =
    providersReply.result && Array.isArray(providersReply.result.providers)
      ? providersReply.result.providers
      : [];
  if (providers.length === 0) {
    send({
      jsonrpc: "2.0",
      id: message.id,
      result: { ok: false, message: "providers.list returned no providers during activate" },
    });
    return;
  }
  const rolesReply = await callHost("host.agent_team.roles.list", {});
  if (!rolesReply || rolesReply.error) {
    send({
      jsonrpc: "2.0",
      id: message.id,
      result: {
        ok: false,
        message: "agent_team.roles.list failed during activate: " + JSON.stringify(rolesReply && rolesReply.error),
      },
    });
    return;
  }
  const roles =
    rolesReply.result && Array.isArray(rolesReply.result.roles) ? rolesReply.result.roles : [];
  if (roles.length === 0) {
    send({
      jsonrpc: "2.0",
      id: message.id,
      result: { ok: false, message: "agent_team.roles.list returned no roles during activate" },
    });
    return;
  }
  send({
    jsonrpc: "2.0",
    id: message.id,
    result: { ok: true, capabilities_ack: ACKS },
  });
}

function handleLine(line) {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.method && message.id !== undefined && message.id !== null) {
    if (message.method === "activate") {
      handleActivate(message);
    } else if (message.method === "deactivate") {
      send({ jsonrpc: "2.0", id: message.id, result: { ok: true } });
      setTimeout(() => process.exit(0), 10);
    } else {
      send({
        jsonrpc: "2.0",
        id: message.id,
        error: { code: -32601, message: "method_not_found" },
      });
    }
    return;
  }
  if (message.id !== undefined && message.id !== null) {
    const resolver = pending.get(message.id);
    if (resolver) {
      pending.delete(message.id);
      resolver({ result: message.result, error: message.error });
    }
  }
}

process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index !== -1) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf("\n");
    if (line) handleLine(line);
  }
});
"#;

#[tokio::test]
async fn startup_activate_reaches_ready_host_bridge_through_deferred_startup() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.clone(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let blobs = BlobStore::new(data_dir.join("blobs"));
    let providers: Arc<dyn ProviderRegistry> = Arc::new(BridgeRegistry);

    // Deferred startup ordering: fill providers, prepare the plugin service without starting
    // sidecars, spawn the runtime, fill the runtime slot, bind the gate and only then start.
    let slots = assembly::plugin_host_bridge(storage.clone(), None);
    let bridge: Arc<dyn HostBridge> = slots.bridge.clone();
    let _ = slots.providers.set(providers.clone());
    let plugin_service = PluginService::prepare(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(Vec::new())
            .with_bootstrap_official(false)
            .with_host_bridge(bridge),
    )
    .await
    .expect("plugin service prepares");
    let gate = Arc::new(PluginServiceGate::deferred());
    assert!(
        !gate.is_plugin_active(PLUGIN_KEY),
        "deferred gate must answer false before binding"
    );
    let ports = RuntimePorts {
        git: Arc::new(FakeGit),
        ..RuntimePorts::default()
    };
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            data_dir: data_dir.clone(),
            trust_store_path: data_dir.join("trusted_actions.json"),
            outbox_poll_interval: Duration::from_millis(10),
            plugin_gate: gate.clone(),
            ..RuntimeConfig::default()
        },
        ports,
    )
    .await
    .expect("runtime spawns");
    let _ = slots.runtime.set(runtime.clone());
    gate.bind(plugin_service.clone());
    plugin_service.start().await.expect("plugin service starts");
    assert!(!plugin_service.is_plugin_active(PLUGIN_KEY));

    let source = dir.path().join("activate-plugin-source");
    fs::create_dir_all(source.join("bin")).expect("sidecar bin dir");
    let manifest = json!({
        "schema": "braid-plugin",
        "id": "agent-team",
        "publisher": "braid",
        "name": "Activate Probe",
        "version": "1.0.0",
        "description": "Activation-time host bridge fixture",
        "execution": "sidecar",
        "engines": { "braid": format!(">={}", host_version()) },
        "main": "bin/activate-sidecar.mjs",
        "capabilities": ["providers:read", "role:orchestrate"],
        "contributes": {
            "panels": [],
            "settings": [],
            "composerMentions": [],
            "commands": [],
            "mcpServers": [],
            "roles": []
        }
    });
    fs::write(
        source.join("braid-plugin.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .expect("manifest written");
    fs::write(
        source.join("bin/activate-sidecar.mjs"),
        ACTIVATE_BRIDGE_SCRIPT,
    )
    .expect("sidecar script written");

    let installed = tokio::time::timeout(
        Duration::from_secs(15),
        plugin_service.install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::LocalPath,
                location: source.to_string_lossy().to_string(),
            },
            approve_access_growth: true,
        }),
    )
    .await
    .expect("activation must not hang")
    .expect("activation probe installs");
    let summary = installed.plugin.expect("summary");
    assert_eq!(
        summary.status,
        PluginStatus::Active,
        "activate-time host callbacks must succeed: {summary:?}"
    );
    assert_eq!(summary.error_message, None);
    assert!(plugin_service.is_plugin_active(PLUGIN_KEY));

    let audit = plugin_service.list_audit(200);
    for method in [
        "method host.providers.list",
        "method host.agent_team.roles.list",
    ] {
        assert!(
            audit.entries.iter().any(|entry| {
                entry.plugin_key == PLUGIN_KEY
                    && entry.actor == "sidecar"
                    && entry.action == "host_bridge"
                    && entry.outcome == "ok"
                    && entry.detail.contains(method)
            }),
            "activate-time bridge call `{method}` must be audited: {:?}",
            audit.entries
        );
    }

    plugin_service
        .uninstall(PLUGIN_KEY, true)
        .await
        .expect("activation probe uninstalls");
    runtime.shutdown().await;
}
