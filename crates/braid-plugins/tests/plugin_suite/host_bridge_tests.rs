use crate::common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use braid_plugins::bridge::{MAX_KV_TOTAL_BYTES, MAX_KV_VALUE_BYTES};
use braid_plugins::store::{
    kv_delete, kv_get, kv_list, kv_root, kv_set, kv_used_bytes, validate_kv_key,
};
use braid_plugins::{HostBridge, HostBridgeError, PluginService, PluginServiceConfig};
use braid_protocol::plugin::{
    PluginCapability, PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind,
    PluginPanelActionRequest, PluginStatus,
};
use common::*;
use serde_json::{Value, json};

/// Reusable bidirectional sidecar script. It answers host requests while maintaining a pending
/// callback map so `panel.action` can call `host.*` methods through reverse JSON-RPC callbacks.
const BRIDGE_SCRIPT: &str = r#"
const ACKS = __ACKS__;
let buffer = "";
const pending = new Map();
let nextCallbackId = 1;
const notifications = [];
const seenHostIds = [];
let activeCallbacks = 0;
let maxActiveCallbacks = 0;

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
  activeCallbacks += 1;
  if (activeCallbacks > maxActiveCallbacks) maxActiveCallbacks = activeCallbacks;
  try {
    const reply = await callHost(call.method, call.params);
    if (reply && reply.error) {
      return { ok: false, error: reply.error };
    }
    return { ok: true, result: reply ? reply.result : null };
  } finally {
    activeCallbacks -= 1;
  }
}

async function handlePanelAction(message) {
  const payload = (message.params && message.params.payload) || {};
  if (payload.big_frame) {
    process.stdout.write("x".repeat(2 * 1024 * 1024));
    setInterval(() => {}, 1000);
    return;
  }
  if (payload.delay_ms) {
    await new Promise((resolve) => setTimeout(resolve, payload.delay_ms));
  }
  let calls = [];
  if (Array.isArray(payload.calls)) {
    calls = payload.calls;
  } else if (payload.method) {
    calls = [{ method: payload.method, params: payload.params }];
  }
  let results;
  if (payload.parallel) {
    results = await Promise.all(calls.map(runCall));
  } else {
    results = [];
    for (const call of calls) {
      results.push(await runCall(call));
    }
  }
  const summary = {
    pid: process.pid,
    tag: payload.tag === undefined ? null : payload.tag,
    notifications,
    seen_host_ids: seenHostIds,
    max_concurrent_callbacks: maxActiveCallbacks,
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

struct MockBridge {
    calls: Mutex<Vec<(String, Value)>>,
    provider_delay_ms: u64,
}

impl MockBridge {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            provider_delay_ms: 0,
        }
    }

    fn with_provider_delay(delay_ms: u64) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            provider_delay_ms: delay_ms,
        }
    }

    fn record(&self, method: &str, params: Value) {
        self.calls.lock().unwrap().push((method.to_owned(), params));
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl HostBridge for MockBridge {
    async fn providers_list(&self) -> Result<Value, HostBridgeError> {
        self.record("providers.list", Value::Null);
        if self.provider_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.provider_delay_ms)).await;
        }
        Ok(json!({
            "providers": [{
                "provider_id": "mock-provider",
                "display_name": "Mock Provider",
                "version": "1.0.0",
                "health": "ready",
                "models": [{
                    "model_id": "mock-model",
                    "display_name": "Mock Model",
                    "reasoning_efforts": ["low", "high"],
                    "default_reasoning_effort": "high"
                }]
            }]
        }))
    }

    async fn workspace_read_info(
        &self,
        project_id: Option<&str>,
        thread_id: Option<&str>,
    ) -> Result<Value, HostBridgeError> {
        self.record(
            "workspace.read_info",
            json!({ "project_id": project_id, "thread_id": thread_id }),
        );
        Ok(json!({
            "project_id": project_id,
            "project_name": "Mock Project",
            "default_branch": "main",
            "thread_id": thread_id,
            "thread_title": "Mock Thread",
            "workspace_id": "ws-mock",
            "branch": "main",
            "working_directory": "/tmp/mock-worktree"
        }))
    }
}

fn local_request(path: &Path, approve_access_growth: bool) -> PluginInstallRequest {
    PluginInstallRequest {
        source: PluginInstallSource {
            kind: PluginInstallSourceKind::LocalPath,
            location: path.to_string_lossy().to_string(),
        },
        approve_access_growth,
    }
}

fn bridge_manifest(id: &str, version: &str, capabilities: Value) -> Value {
    let mut manifest = base_manifest(id, "acme", "Bridge Test", version, "sidecar");
    manifest["main"] = json!("bin/bridge-sidecar.mjs");
    manifest["capabilities"] = capabilities;
    manifest["contributes"]["panels"] = json!([{
        "id": "bridge-panel",
        "title": "Bridge",
        "ui": "components",
        "entry": "ui/panel.json"
    }]);
    manifest
}

fn write_bridge_plugin(root: &Path, manifest: &Value, acks: &[&str]) {
    let script = BRIDGE_SCRIPT.replace("__ACKS__", &serde_json::to_string(&acks).unwrap());
    write_plugin(
        root,
        manifest,
        &[
            ("bin/bridge-sidecar.mjs", script.as_str()),
            ("ui/panel.json", "{\"kind\":\"text\"}"),
        ],
    );
}

fn test_config_with_bridge(data_dir: &Path, bridge: Arc<dyn HostBridge>) -> PluginServiceConfig {
    test_config(data_dir).with_host_bridge(bridge)
}

async fn service_with_bridge(data_dir: &Path, bridge: Arc<dyn HostBridge>) -> Arc<PluginService> {
    PluginService::new(test_config_with_bridge(data_dir, bridge))
        .await
        .expect("service must start")
}

async fn call_bridge_with_timeout(
    service: &PluginService,
    key: &str,
    payload: Value,
    timeout: Duration,
) -> Value {
    let action = tokio::time::timeout(
        timeout,
        service.invoke_panel_action(
            key,
            "bridge-panel",
            PluginPanelActionRequest {
                action_id: "bridge.call".into(),
                payload: Some(payload),
                ..Default::default()
            },
        ),
    )
    .await
    .expect("panel action timed out")
    .expect("panel action failed");
    assert!(action.ok, "panel action response not ok: {action:?}");
    let message = action.message.expect("panel action message");
    serde_json::from_str(&message).expect("bridge summary JSON")
}

async fn call_bridge(service: &PluginService, key: &str, payload: Value) -> Value {
    call_bridge_with_timeout(service, key, payload, Duration::from_secs(8)).await
}

fn summary_calls(method: &str, params: Value) -> Value {
    json!({ "calls": [{ "method": method, "params": params }] })
}

#[tokio::test]
async fn activate_capabilities_ack_must_be_declared_subset_and_unknown_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge: Arc<dyn HostBridge> = Arc::new(MockBridge::new());
    let service = service_with_bridge(&data_dir, bridge).await;

    // Sidecar acks a known capability the manifest never declared.
    let undeclared_source = temp.path().join("undeclared");
    let manifest = bridge_manifest("undeclared", "1.0.0", json!(["settings:own"]));
    write_bridge_plugin(&undeclared_source, &manifest, &["providers:read"]);
    let key = "acme.undeclared";
    let installed = service
        .install(local_request(&undeclared_source, false))
        .await
        .unwrap();
    let plugin = installed.plugin.expect("plugin summary");
    assert_eq!(plugin.qualified_key, key);
    assert_eq!(plugin.status, PluginStatus::Error);
    let error_message = plugin.error_message.expect("activation error");
    assert!(
        error_message.contains("undeclared capability"),
        "expected undeclared capability error, got: {error_message}"
    );
    assert!(error_message.contains("providers:read"), "{error_message}");
    assert!(!service.is_plugin_active(key));
    assert!(service.list_audit(100).entries.iter().any(|entry| {
        entry.plugin_key == key
            && entry.action == "sidecar_error"
            && entry.detail.contains("undeclared capability")
    }));

    // Sidecar acks a token outside the closed capability set.
    let unknown_source = temp.path().join("unknown");
    let manifest = bridge_manifest("unknown", "1.0.0", json!([]));
    write_bridge_plugin(&unknown_source, &manifest, &["providers:write"]);
    let key = "acme.unknown";
    let installed = service
        .install(local_request(&unknown_source, false))
        .await
        .unwrap();
    let plugin = installed.plugin.expect("plugin summary");
    assert_eq!(plugin.status, PluginStatus::Error);
    let error_message = plugin.error_message.expect("activation error");
    assert!(
        error_message.contains("unknown capability"),
        "expected unknown capability error, got: {error_message}"
    );
    assert!(error_message.contains("providers:write"), "{error_message}");
    assert!(!service.is_plugin_active(key));
}

#[tokio::test]
async fn capability_denied_returns_32003_and_audit() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge: Arc<dyn HostBridge> = Arc::new(MockBridge::new());
    let service = service_with_bridge(&data_dir, bridge).await;

    // Declares only settings:own and acks it; providers.list is known but not granted.
    let source = temp.path().join("denied");
    let manifest = bridge_manifest("denied", "1.0.0", json!(["settings:own"]));
    write_bridge_plugin(&source, &manifest, &["settings:own"]);
    let key = "acme.denied";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let summary = call_bridge(
        &service,
        key,
        summary_calls("host.providers.list", json!({})),
    )
    .await;
    let first = &summary["results"][0];
    assert_eq!(first["ok"], json!(false), "{summary}");
    assert_eq!(first["error"]["code"], json!(-32003));
    assert_eq!(first["error"]["message"], json!("capability_denied"));
    assert_eq!(
        first["error"]["data"]["capability"],
        json!("providers:read")
    );
    assert_eq!(
        first["error"]["data"]["method"],
        json!("host.providers.list")
    );

    let audit = service.list_audit(100);
    assert!(
        audit.entries.iter().any(|entry| {
            entry.plugin_key == key
                && entry.actor == "sidecar"
                && entry.action == "host_bridge"
                && entry.outcome == "denied"
                && entry.detail.contains("host.providers.list")
                && entry.detail.contains("providers:read")
        }),
        "denied host call must be audited: {:?}",
        audit.entries
    );

    // Declares providers:read but omits it from capabilities_ack: the ack is the runtime grant.
    let unacked_source = temp.path().join("unacked");
    let manifest = bridge_manifest("unacked", "1.0.0", json!(["providers:read"]));
    write_bridge_plugin(&unacked_source, &manifest, &[]);
    let key2 = "acme.unacked";
    let installed = service
        .install(local_request(&unacked_source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);
    let summary = call_bridge(
        &service,
        key2,
        summary_calls("host.providers.list", json!({})),
    )
    .await;
    assert_eq!(summary["results"][0]["ok"], json!(false), "{summary}");
    assert_eq!(summary["results"][0]["error"]["code"], json!(-32003));
    assert_eq!(
        summary["results"][0]["error"]["message"],
        json!("capability_denied")
    );
    assert!(service.list_audit(100).entries.iter().any(|entry| {
        entry.plugin_key == key2 && entry.action == "host_bridge" && entry.outcome == "denied"
    }));
}

#[tokio::test]
async fn providers_read_access_growth_requires_approval() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge: Arc<dyn HostBridge> = Arc::new(MockBridge::new());
    let service = service_with_bridge(&data_dir, bridge).await;

    // Validation accepts providers:read as a closed capability.
    let source = temp.path().join("growth");
    // Use a declarative package for the growth update flow.
    let mut declarative = base_manifest("growth", "acme", "Growth", "1.0.0", "declarative");
    declarative["capabilities"] = json!(["settings:own"]);
    write_plugin(&source, &declarative, &[("README.md", "# Growth\n")]);
    let report = service.validate_path(&source).await;
    assert!(report.valid, "v1 must validate: {:?}", report.checks);

    let mut declarative_v2 = base_manifest("growth", "acme", "Growth", "1.1.0", "declarative");
    declarative_v2["capabilities"] = json!(["settings:own", "providers:read"]);
    write_plugin(
        &temp.path().join("growth-v2"),
        &declarative_v2,
        &[("README.md", "# Growth\n")],
    );
    let v2_report = service.validate_path(&temp.path().join("growth-v2")).await;
    assert!(
        v2_report.valid,
        "providers:read manifest must validate: {:?}",
        v2_report.checks
    );

    let key = "acme.growth";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    let installed_plugin = installed.plugin.expect("installed summary");
    assert_eq!(installed_plugin.status, PluginStatus::Active);
    assert_eq!(
        installed_plugin.capabilities,
        vec![PluginCapability::SettingsOwn]
    );
    let old_consent = installed_plugin
        .consent_fingerprint
        .clone()
        .expect("consent fingerprint");

    // Overwrite the same local source with v2 adding providers:read.
    write_plugin(&source, &declarative_v2, &[("README.md", "# Growth\n")]);
    let growth_error = service
        .update(key, false)
        .await
        .expect_err("access growth without approval must fail");
    assert_eq!(growth_error.category(), "access_growth");
    assert!(
        growth_error.to_string().contains("providers:read"),
        "{growth_error}"
    );
    let audit = service.list_audit(100);
    assert!(
        audit.entries.iter().any(|entry| {
            entry.plugin_key == key
                && entry.action == "update"
                && entry.outcome == "blocked"
                && entry.detail.contains("access_growth")
                && entry.detail.contains("providers:read")
        }),
        "blocked access growth must be audited: {:?}",
        audit.entries
    );

    let approved = service.update(key, true).await.unwrap();
    let updated = approved.plugin.expect("updated summary");
    assert_eq!(updated.version, "1.1.0");
    assert!(
        updated
            .capabilities
            .contains(&PluginCapability::ProvidersRead),
        "updated capabilities must include providers:read: {:?}",
        updated.capabilities
    );
    let new_consent = updated
        .consent_fingerprint
        .expect("new consent fingerprint");
    assert_ne!(old_consent, new_consent);
}

#[tokio::test]
async fn settings_set_from_sidecar_is_non_reentrant_and_notifies_incrementally() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge: Arc<dyn HostBridge> = Arc::new(MockBridge::new());
    let service = service_with_bridge(&data_dir, bridge).await;
    let events: Arc<Mutex<Vec<(u64, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = events.clone();
    service.set_change_listener(move |revision, reason| {
        recorded.lock().unwrap().push((revision, reason.to_owned()));
    });

    let source = temp.path().join("settings");
    let mut manifest = bridge_manifest("settings", "1.0.0", json!(["settings:own"]));
    manifest["contributes"]["settings"] = json!([
        {
            "key": "auto_feedback_to_lead",
            "title": "Auto feedback",
            "type": "boolean",
            "default": true
        },
        {
            "key": "api_token",
            "title": "API token",
            "type": "string",
            "default": "",
            "secret": true
        }
    ]);
    write_bridge_plugin(&source, &manifest, &["settings:own"]);
    let key = "acme.settings";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let revision_before = service.revision();
    let started = Instant::now();
    let summary = call_bridge_with_timeout(
        &service,
        key,
        json!({
            "calls": [
                {
                    "method": "host.settings.set",
                    "params": {
                        "values": {
                            "auto_feedback_to_lead": false,
                            "api_token": "super-secret"
                        }
                    }
                },
                { "method": "host.settings.get", "params": {} }
            ]
        }),
        Duration::from_secs(3),
    )
    .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "sidecar settings.set must not deadlock: {elapsed:?}"
    );
    assert_eq!(summary["results"][0]["ok"], json!(true), "{summary}");
    assert_eq!(summary["results"][1]["ok"], json!(true), "{summary}");
    let get_values = &summary["results"][1]["result"]["values"];
    assert_eq!(get_values["auto_feedback_to_lead"], json!(false));
    assert_eq!(get_values["api_token"], json!("super-secret"));
    let first_pid = summary["pid"].as_u64().expect("sidecar pid");

    // Ordinary settings persist in settings.json; secret settings persist separately in
    // secrets.json with private permissions on Unix.
    let plugin_dir = data_dir.join("plugins-data").join(key);
    let persisted: Value =
        serde_json::from_str(&std::fs::read_to_string(plugin_dir.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(persisted["auto_feedback_to_lead"], json!(false));
    assert!(
        persisted.get("api_token").is_none(),
        "secret key must not persist in settings.json: {persisted}"
    );
    assert!(
        !persisted.to_string().contains("super-secret"),
        "secret value must not persist in settings.json: {persisted}"
    );
    let secrets: Value =
        serde_json::from_str(&std::fs::read_to_string(plugin_dir.join("secrets.json")).unwrap())
            .unwrap();
    assert_eq!(secrets["api_token"], json!("super-secret"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(plugin_dir.join("secrets.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "secrets.json must be owner read/write only"
        );
        assert_eq!(
            std::fs::metadata(&plugin_dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "plugin data directory must be owner-only"
        );
    }

    // The change listener receives settings.updated and the revision bumped.
    let revision_after = service.revision();
    assert!(revision_after > revision_before);
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|(revision, reason)| *revision == revision_after && reason == "settings.updated"),
        "change listener must observe settings.updated: {:?}",
        events.lock().unwrap()
    );

    // The sidecar stays active with the same PID and received an incremental notification.
    let second = call_bridge(&service, key, json!({ "calls": [] })).await;
    assert_eq!(second["pid"].as_u64(), Some(first_pid));
    assert!(
        second["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| {
                note["method"] == json!("settings.updated")
                    && note["params"]["values"]["auto_feedback_to_lead"] == json!(false)
            }),
        "sidecar must receive settings.updated notification: {second}"
    );
    let listed = service.list_plugins().await.unwrap();
    let plugin = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .unwrap();
    assert_eq!(plugin.status, PluginStatus::Active);
    assert!(service.is_plugin_active(key));

    // Audit detail masks the secret key and value.
    let audit = service.list_audit(200);
    let set_entry = audit
        .entries
        .iter()
        .find(|entry| {
            entry.plugin_key == key
                && entry.action == "host_bridge"
                && entry.outcome == "ok"
                && entry.detail.contains("method host.settings.set")
        })
        .expect("host.settings.set audit entry");
    assert!(
        set_entry.detail.contains("auto_feedback_to_lead"),
        "{}",
        set_entry.detail
    );
    assert!(
        set_entry.detail.contains("secret setting(s)"),
        "{}",
        set_entry.detail
    );
    assert!(
        !set_entry.detail.contains("api_token"),
        "{}",
        set_entry.detail
    );
    assert!(
        !set_entry.detail.contains("super-secret"),
        "{}",
        set_entry.detail
    );
    assert!(
        !audit
            .entries
            .iter()
            .any(|entry| entry.action == "host_bridge" && entry.detail.contains("super-secret"))
    );
}

#[tokio::test]
async fn storage_bridge_get_set_list_delete_and_traversal_rejection() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge: Arc<dyn HostBridge> = Arc::new(MockBridge::new());
    let service = service_with_bridge(&data_dir, bridge).await;

    let source = temp.path().join("storage");
    let manifest = bridge_manifest("storage", "1.0.0", json!(["storage:own"]));
    write_bridge_plugin(&source, &manifest, &["storage:own"]);
    let key = "acme.storage";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let summary = call_bridge(
        &service,
        key,
        json!({
            "calls": [
                {
                    "method": "host.storage.set",
                    "params": {
                        "key": "alpha",
                        "value": { "note": "unlogged-secret-123", "count": 3 }
                    }
                },
                { "method": "host.storage.get", "params": { "key": "alpha" } },
                { "method": "host.storage.list", "params": {} },
                { "method": "host.storage.delete", "params": { "key": "alpha" } },
                { "method": "host.storage.get", "params": { "key": "alpha" } },
                { "method": "host.storage.set", "params": { "key": "../escape", "value": 1 } },
                { "method": "host.storage.set", "params": { "key": "a/b", "value": 1 } },
                { "method": "host.storage.set", "params": { "key": "..", "value": 1 } }
            ]
        }),
    )
    .await;
    let results = summary["results"].as_array().expect("results array");
    assert_eq!(results.len(), 8);
    assert_eq!(results[0]["ok"], json!(true), "{summary}");
    assert_eq!(results[0]["result"]["stored"], json!(true));
    assert!(results[0]["result"]["bytes"].as_u64().unwrap() > 0);

    assert_eq!(results[1]["ok"], json!(true), "{summary}");
    assert_eq!(results[1]["result"]["found"], json!(true));
    assert_eq!(
        results[1]["result"]["value"],
        json!({ "note": "unlogged-secret-123", "count": 3 })
    );

    assert_eq!(results[2]["ok"], json!(true), "{summary}");
    assert_eq!(results[2]["result"]["keys"], json!(["alpha"]));
    assert_eq!(
        results[2]["result"]["quota_bytes"],
        json!(MAX_KV_TOTAL_BYTES)
    );
    assert!(results[2]["result"]["used_bytes"].as_u64().unwrap() > 0);

    assert_eq!(results[3]["ok"], json!(true), "{summary}");
    assert_eq!(results[3]["result"]["deleted"], json!(true));

    assert_eq!(results[4]["ok"], json!(true), "{summary}");
    assert_eq!(results[4]["result"]["found"], json!(false));
    assert_eq!(results[4]["result"]["value"], Value::Null);

    for index in [5usize, 6, 7] {
        assert_eq!(results[index]["ok"], json!(false), "{summary}");
        assert_eq!(
            results[index]["error"]["code"],
            json!(-32602),
            "traversal key must be an invalid-params error: {summary}"
        );
    }

    // No files escaped the plugin's kv root.
    let plugin_data = data_dir.join("plugins-data").join(key);
    let kv_dir = kv_root(&data_dir, key);
    assert!(
        std::fs::read_dir(&kv_dir)
            .map(|entries| entries.count())
            .unwrap_or(0)
            == 0,
        "kv directory must stay empty after delete and rejected traversal keys"
    );
    assert!(!data_dir.join("plugins-data").join("escape.json").exists());
    assert!(!plugin_data.join("escape.json").exists());
    assert!(!kv_dir.join("a").exists());
    assert!(!kv_dir.join("escape.json").exists());

    let audit = service.list_audit(200);
    let bridge_entries: Vec<_> = audit
        .entries
        .iter()
        .filter(|entry| {
            entry.plugin_key == key && entry.actor == "sidecar" && entry.action == "host_bridge"
        })
        .collect();
    assert!(!bridge_entries.is_empty());
    for method in [
        "method host.storage.set",
        "method host.storage.get",
        "method host.storage.list",
        "method host.storage.delete",
    ] {
        assert!(
            bridge_entries
                .iter()
                .any(|entry| entry.outcome == "ok" && entry.detail.contains(method)),
            "expected ok audit detail for {method}: {bridge_entries:?}"
        );
    }
    assert!(
        bridge_entries
            .iter()
            .all(|entry| !entry.detail.contains("unlogged-secret-123")),
        "host_bridge audit details must never record stored values"
    );
}

#[tokio::test]
async fn storage_kv_quota_unit() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let key = "acme.kv";

    // Invalid key grammar and traversal segments are rejected.
    let oversized_key = "x".repeat(129);
    for invalid in ["../escape", "a/b", "..", ".", "", "bad key", &oversized_key] {
        assert!(
            validate_kv_key(invalid).is_err(),
            "key `{invalid}` must be rejected"
        );
        assert!(kv_set(&data_dir, key, invalid, &json!(1)).is_err());
    }

    // One value larger than 1 MiB is rejected before writing.
    let huge = Value::String("x".repeat(MAX_KV_VALUE_BYTES));
    let error = kv_set(&data_dir, key, "huge", &huge).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(
        error.to_string().contains("exceeds maximum size"),
        "{error}"
    );
    assert!(kv_list(&data_dir, key).unwrap().is_empty());

    // Fill the 16 MiB total quota using values just under 1 MiB each.
    let chunk = Value::String("y".repeat(1_000_000));
    let chunk_bytes = 1_000_002u64;
    for index in 0..16 {
        let bytes = kv_set(&data_dir, key, &format!("key-{index}"), &chunk).unwrap();
        assert_eq!(bytes, chunk_bytes);
    }
    assert_eq!(kv_list(&data_dir, key).unwrap().len(), 16);
    assert_eq!(kv_used_bytes(&data_dir, key).unwrap(), chunk_bytes * 16);

    // Replacing an existing key must not double-count its previous size.
    kv_set(
        &data_dir,
        key,
        "key-0",
        &Value::String("z".repeat(1_000_000)),
    )
    .unwrap();
    assert_eq!(kv_used_bytes(&data_dir, key).unwrap(), chunk_bytes * 16);
    assert_eq!(kv_list(&data_dir, key).unwrap().len(), 16);

    // A 17th distinct key exceeds the quota even though each value is under 1 MiB.
    let error = kv_set(&data_dir, key, "key-16", &chunk).unwrap_err();
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("quota"), "{error}");
    assert_eq!(kv_list(&data_dir, key).unwrap().len(), 16);

    // Round-trip and delete on a fresh plugin key.
    let round_trip_key = "acme.kv-roundtrip";
    kv_set(
        &data_dir,
        round_trip_key,
        "greeting",
        &json!({"text": "hello"}),
    )
    .unwrap();
    assert_eq!(
        kv_get(&data_dir, round_trip_key, "greeting").unwrap(),
        Some(json!({"text": "hello"}))
    );
    assert_eq!(
        kv_delete(&data_dir, round_trip_key, "greeting").unwrap(),
        true
    );
    assert_eq!(kv_get(&data_dir, round_trip_key, "greeting").unwrap(), None);
    assert_eq!(
        kv_delete(&data_dir, round_trip_key, "greeting").unwrap(),
        false
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        // An entry symlink escaping the kv root is rejected.
        let root = kv_root(&data_dir, key);
        std::fs::create_dir_all(&root).unwrap();
        let outside = temp.path().join("outside.json");
        std::fs::write(&outside, b"{\"escaped\":true}").unwrap();
        let link = root.join("evil.json");
        symlink(&outside, &link).unwrap();
        let error = kv_get(&data_dir, key, "evil").unwrap_err();
        assert_eq!(error.category(), "validation");
        assert!(error.to_string().contains("regular file"), "{error}");
        let error = kv_set(&data_dir, key, "evil", &json!(1)).unwrap_err();
        assert_eq!(error.category(), "validation");
        assert!(error.to_string().contains("regular file"), "{error}");

        // A kv root that is itself a symlink is rejected.
        let symlink_data = temp.path().join("data-symlink");
        let plugin_data = symlink_data.join("plugins-data").join("acme.symlink");
        std::fs::create_dir_all(&plugin_data).unwrap();
        let outside_dir = temp.path().join("outside-kv");
        std::fs::create_dir_all(&outside_dir).unwrap();
        symlink(&outside_dir, plugin_data.join("kv")).unwrap();
        let error = kv_set(&symlink_data, "acme.symlink", "key", &json!(1)).unwrap_err();
        assert_eq!(error.category(), "validation");
        assert!(error.to_string().contains("kv root"), "{error}");
    }
}

#[tokio::test]
async fn frame_over_1_mib_is_fatal_and_disconnects() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge: Arc<dyn HostBridge> = Arc::new(MockBridge::new());
    let service = service_with_bridge(&data_dir, bridge).await;

    let source = temp.path().join("frame");
    let manifest = bridge_manifest("frame", "1.0.0", json!([]));
    write_bridge_plugin(&source, &manifest, &[]);
    let key = "acme.frame";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let started = Instant::now();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        service.invoke_panel_action(
            key,
            "bridge-panel",
            PluginPanelActionRequest {
                action_id: "bridge.call".into(),
                payload: Some(json!({ "big_frame": true })),
                ..Default::default()
            },
        ),
    )
    .await
    .expect("oversized frame must fail the request promptly")
    .unwrap_err();
    assert_eq!(error.category(), "sidecar");
    let message = error.to_string();
    assert!(
        message.contains("exceeds the limit") && message.contains("1048576"),
        "expected frame-limit error, got: {message}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "frame limit must terminate the request promptly"
    );

    let service_for_poll = service.clone();
    let errored = {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let listed = service_for_poll.list_plugins().await.unwrap();
            let plugin = listed
                .plugins
                .iter()
                .find(|plugin| plugin.qualified_key == key)
                .unwrap();
            if plugin.status == PluginStatus::Error {
                break plugin.error_message.clone();
            }
            if Instant::now() >= deadline {
                panic!("plugin must become Error after an oversized frame");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let error_message = errored.expect("error message");
    assert!(
        error_message.contains("frame exceeds the limit"),
        "{error_message}"
    );
    assert!(!service.is_plugin_active(key));

    // Oversized frames are fatal and never auto-restart.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let listed = service.list_plugins().await.unwrap();
    let plugin = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .unwrap();
    assert_eq!(plugin.status, PluginStatus::Error);
    assert_eq!(
        plugin.error_message.as_deref(),
        Some(error_message.as_str())
    );
    assert!(!service.is_plugin_active(key));
    let audit = service.list_audit(100);
    assert!(audit.entries.iter().any(|entry| {
        entry.plugin_key == key
            && entry.action == "sidecar_error"
            && entry.detail.contains("frame exceeds the limit")
    }));
    assert!(
        !audit.entries.iter().any(|entry| {
            entry.plugin_key == key && entry.action == "restart" && entry.outcome == "ok"
        }),
        "a fatal frame failure must not be auto-restarted"
    );
}

#[tokio::test]
async fn bidirectional_concurrent_multiplexing() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge_impl = Arc::new(MockBridge::with_provider_delay(120));
    let bridge: Arc<dyn HostBridge> = bridge_impl.clone();
    let service = service_with_bridge(&data_dir, bridge).await;

    let source = temp.path().join("mux");
    let manifest = bridge_manifest("mux", "1.0.0", json!(["providers:read"]));
    write_bridge_plugin(&source, &manifest, &["providers:read"]);
    let key = "acme.mux";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let mut handles = Vec::new();
    for index in 0..5u64 {
        let service = service.clone();
        handles.push(tokio::spawn(async move {
            let delay_ms = (5 - index) * 50;
            let payload = json!({
                "tag": format!("task-{index}"),
                "delay_ms": delay_ms,
                "calls": [{ "method": "host.providers.list", "params": {} }]
            });
            let summary = call_bridge(&service, key, payload).await;
            (index, summary)
        }));
    }
    let outcomes = tokio::time::timeout(Duration::from_secs(8), async move {
        let mut collected = Vec::new();
        for handle in handles {
            collected.push(handle.await.expect("multiplex task"));
        }
        collected
    })
    .await
    .expect("concurrent actions must finish within timeout");

    assert_eq!(outcomes.len(), 5);
    let mut pids = Vec::new();
    let mut max_callbacks = 0u64;
    for (index, summary) in outcomes {
        let tag = format!("task-{index}");
        assert_eq!(summary["tag"], json!(tag), "{summary}");
        assert_eq!(summary["results"][0]["ok"], json!(true), "{summary}");
        assert_eq!(
            summary["results"][0]["result"]["providers"][0]["provider_id"],
            json!("mock-provider")
        );
        pids.push(summary["pid"].as_u64().expect("pid"));
        let seen = summary["seen_host_ids"].as_array().expect("seen ids");
        assert!(!seen.is_empty());
        for id in seen {
            assert!(
                id.as_str().unwrap_or_default().starts_with("h-"),
                "host request ids must use the h- namespace: {id}"
            );
        }
        max_callbacks = max_callbacks.max(
            summary["max_concurrent_callbacks"]
                .as_u64()
                .unwrap_or_default(),
        );
    }
    assert!(pids.windows(2).all(|pair| pair[0] == pair[1]));
    assert!(
        max_callbacks >= 2,
        "sidecar must process host callbacks concurrently: max={max_callbacks}"
    );
    assert!(
        bridge_impl
            .calls()
            .iter()
            .filter(|(method, _)| method == "providers.list")
            .count()
            >= 5
    );
}

#[tokio::test]
async fn host_bridge_ui_invalidate_and_notifications() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge: Arc<dyn HostBridge> = Arc::new(MockBridge::new());
    let service = service_with_bridge(&data_dir, bridge).await;
    let events: Arc<Mutex<Vec<(u64, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = events.clone();
    service.set_change_listener(move |revision, reason| {
        recorded.lock().unwrap().push((revision, reason.to_owned()));
    });

    let source = temp.path().join("notify");
    let manifest = bridge_manifest("notify", "1.0.0", json!(["notifications:show"]));
    write_bridge_plugin(&source, &manifest, &["notifications:show"]);
    let key = "acme.notify";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let revision_before = service.revision();
    let invalidated = call_bridge(
        &service,
        key,
        summary_calls("host.ui.invalidate", json!({})),
    )
    .await;
    assert_eq!(
        invalidated["results"][0]["ok"],
        json!(true),
        "{invalidated}"
    );
    assert_eq!(
        invalidated["results"][0]["result"]["invalidated"],
        json!(true)
    );
    let pid = invalidated["pid"].as_u64().expect("pid");
    let revision_after = service.revision();
    assert!(
        revision_after > revision_before,
        "host.ui.invalidate must bump the revision: {revision_before} -> {revision_after}"
    );
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|(revision, reason)| *revision == revision_after && reason == "plugin_invalidate"),
        "change listener must observe plugin_invalidate with the new revision: {:?}",
        events.lock().unwrap()
    );
    let (lockfile, _) = braid_plugins::store::load_lockfile(&data_dir).unwrap();
    assert_eq!(
        lockfile.revision, revision_after,
        "persisted lockfile revision must match the invalidated revision"
    );
    let after_invalidate = call_bridge(&service, key, json!({ "calls": [] })).await;
    assert_eq!(after_invalidate["pid"].as_u64(), Some(pid), "no restart");
    assert_eq!(after_invalidate["results"], json!([]));

    let mut degraded_count = 0usize;
    for index in 0..10 {
        let summary = call_bridge(
            &service,
            key,
            summary_calls(
                "host.notifications.show",
                json!({ "title": "Hello", "body": format!("World {index}") }),
            ),
        )
        .await;
        assert_eq!(summary["results"][0]["ok"], json!(true), "{summary}");
        assert_eq!(summary["results"][0]["result"]["degraded"], json!(true));
        assert_eq!(summary["results"][0]["result"]["delivered"], json!(false));
        assert_eq!(
            summary["results"][0]["result"]["reason"],
            json!("no_notification_bridge")
        );
        assert_eq!(summary["pid"].as_u64(), Some(pid));
        degraded_count += 1;
    }
    assert_eq!(degraded_count, 10);

    let limited = call_bridge(
        &service,
        key,
        summary_calls(
            "host.notifications.show",
            json!({ "title": "Hello", "body": "Too many" }),
        ),
    )
    .await;
    assert_eq!(limited["results"][0]["ok"], json!(false), "{limited}");
    assert_eq!(limited["results"][0]["error"]["code"], json!(-32000));
    assert_eq!(
        limited["results"][0]["error"]["message"],
        json!("rate_limited")
    );
    assert_eq!(limited["pid"].as_u64(), Some(pid));

    let audit = service.list_audit(300);
    let entries: Vec<_> = audit
        .entries
        .iter()
        .filter(|entry| entry.plugin_key == key && entry.action == "host_bridge")
        .collect();
    assert!(entries.iter().any(|entry| {
        entry.outcome == "ok" && entry.detail.contains("method host.ui.invalidate")
    }));
    assert_eq!(
        entries
            .iter()
            .filter(|entry| {
                entry.outcome == "degraded"
                    && entry.detail.contains("method host.notifications.show")
            })
            .count(),
        10
    );
    assert!(entries.iter().any(|entry| {
        entry.outcome == "rate_limited" && entry.detail.contains("method host.notifications.show")
    }));
    assert!(
        !events
            .lock()
            .unwrap()
            .iter()
            .any(|(_, reason)| reason == "sidecar_error" || reason == "sidecar_restart")
    );
    assert!(service.is_plugin_active(key));
}

#[tokio::test]
async fn workspace_read_info_validates_params_and_unknown_method_returns_32601() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge_impl = Arc::new(MockBridge::new());
    let bridge: Arc<dyn HostBridge> = bridge_impl.clone();
    let service = service_with_bridge(&data_dir, bridge).await;

    let source = temp.path().join("workspace");
    let manifest = bridge_manifest("workspace", "1.0.0", json!(["workspace:read"]));
    write_bridge_plugin(&source, &manifest, &["workspace:read"]);
    let key = "acme.workspace";
    let installed = service
        .install(local_request(&source, false))
        .await
        .unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let missing = call_bridge(
        &service,
        key,
        summary_calls("host.workspace.read_info", json!({})),
    )
    .await;
    assert_eq!(missing["results"][0]["ok"], json!(false), "{missing}");
    assert_eq!(missing["results"][0]["error"]["code"], json!(-32602));
    assert!(
        missing["results"][0]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("project_id or thread_id is required")
    );
    assert!(bridge_impl.calls().is_empty());

    let wrong_type = call_bridge(
        &service,
        key,
        summary_calls("host.workspace.read_info", json!({ "project_id": 42 })),
    )
    .await;
    assert_eq!(wrong_type["results"][0]["ok"], json!(false), "{wrong_type}");
    assert_eq!(wrong_type["results"][0]["error"]["code"], json!(-32602));
    assert!(
        wrong_type["results"][0]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("project_id must be a string")
    );
    assert!(bridge_impl.calls().is_empty());

    let ok = call_bridge(
        &service,
        key,
        summary_calls(
            "host.workspace.read_info",
            json!({ "project_id": "project-1" }),
        ),
    )
    .await;
    assert_eq!(ok["results"][0]["ok"], json!(true), "{ok}");
    assert_eq!(
        ok["results"][0]["result"]["project_name"],
        json!("Mock Project")
    );
    let calls = bridge_impl.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "workspace.read_info");
    assert_eq!(calls[0].1["project_id"], json!("project-1"));

    let unknown = call_bridge(&service, key, summary_calls("host.unknown", json!({}))).await;
    assert_eq!(unknown["results"][0]["ok"], json!(false), "{unknown}");
    assert_eq!(unknown["results"][0]["error"]["code"], json!(-32601));
    assert_eq!(
        unknown["results"][0]["error"]["message"],
        json!("method_not_found")
    );
    assert!(service.list_audit(200).entries.iter().any(|entry| {
        entry.plugin_key == key
            && entry.action == "host_bridge"
            && entry.outcome == "error"
            && entry.detail.contains("host.unknown")
    }));
}
