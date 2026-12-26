use crate::common;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use braid_plugins::{PluginService, PluginServiceConfig};
use braid_protocol::plugin::{
    PluginCommandInvokeRequest, PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind,
    PluginPanelActionRequest, PluginPanelRenderRequest, PluginStatus, PluginUiTreeNode,
};
use common::*;
use serde_json::{Value, json};

fn local_request(path: &Path) -> PluginInstallRequest {
    PluginInstallRequest {
        source: PluginInstallSource {
            kind: PluginInstallSourceKind::LocalPath,
            location: path.to_string_lossy().to_string(),
        },
        approve_access_growth: true,
    }
}

fn collect_texts(nodes: &[PluginUiTreeNode], texts: &mut Vec<String>) {
    for node in nodes {
        if let Some(label) = &node.label {
            texts.push(label.clone());
        }
        if let Some(text) = &node.text {
            texts.push(text.clone());
        }
        if let Some(value) = &node.value {
            texts.push(value.clone());
        }
        collect_texts(&node.children, texts);
    }
}

#[tokio::test]
async fn official_collaboration_sidecar_activate_render_action_command_deactivate() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let service = PluginService::new(PluginServiceConfig::new(&data_dir))
        .await
        .expect("official collaboration bootstrap must start");
    let key = "braid.collaboration";

    let listed = service.list_plugins().await.unwrap();
    let collaboration = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .expect("collaboration listed");
    assert_eq!(collaboration.version, "1.0.0");
    assert_eq!(collaboration.status, PluginStatus::Active);
    assert!(collaboration.installed && collaboration.enabled);
    assert_eq!(collaboration.error_message, None);
    assert!(service.is_plugin_active(key));
    assert!(
        listed
            .plugins
            .iter()
            .any(|plugin| plugin.qualified_key == "braid.quick-prompts")
    );
    assert!(
        listed
            .plugins
            .iter()
            .any(|plugin| plugin.qualified_key == "braid.workspace-notes")
    );

    let render_started = Instant::now();
    let rendered = service
        .render_panel(
            key,
            "collab-overview",
            PluginPanelRenderRequest {
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let render_ms = render_started.elapsed().as_millis();
    assert!(render_ms < 5_000, "sidecar panel render took {render_ms}ms");
    assert_eq!(rendered.title, "Collaboration");
    assert!(!rendered.nodes.is_empty());
    let mut texts = Vec::new();
    collect_texts(&rendered.nodes, &mut texts);
    for role in ["Orchestrator", "Scout", "Implementer", "Reviewer"] {
        assert!(
            texts.iter().any(|text| text.contains(role)),
            "rendered panel must mention role {role}: {texts:?}"
        );
    }
    assert!(
        texts
            .iter()
            .any(|text| text.contains("Auto-feedback to lead: enabled"))
    );

    let toggled = service
        .invoke_panel_action(
            key,
            "collab-overview",
            PluginPanelActionRequest {
                action_id: "collaboration.toggle_auto_feedback".into(),
                payload: None,
                thread_id: Some("thread-1".into()),
                project_id: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(toggled.ok);
    assert!(toggled.message.as_deref().unwrap().contains("disabled"));
    assert!(toggled.nodes.is_some());

    let after_toggle = service
        .render_panel(key, "collab-overview", PluginPanelRenderRequest::default())
        .await
        .unwrap();
    let mut texts = Vec::new();
    collect_texts(&after_toggle.nodes, &mut texts);
    assert!(
        texts
            .iter()
            .any(|text| text.contains("Auto-feedback to lead: disabled"))
    );

    let refreshed = service
        .invoke_panel_action(
            key,
            "collab-overview",
            PluginPanelActionRequest {
                action_id: "collaboration.refresh_roles".into(),
                payload: Some(json!({ "origin": "test" })),
                thread_id: None,
                project_id: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(refreshed.ok);
    assert!(refreshed.message.as_deref().unwrap().contains('4'));

    let unknown_action = service
        .invoke_panel_action(
            key,
            "collab-overview",
            PluginPanelActionRequest {
                action_id: "collaboration.unknown".into(),
                payload: None,
                thread_id: None,
                project_id: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!unknown_action.ok);

    let command_response = service
        .invoke_command(
            key,
            "collaboration.open_roles",
            PluginCommandInvokeRequest {
                payload: Some(json!({})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(command_response.ok);
    assert!(!command_response.close_dialog);
    let command_result = command_response.result.expect("command result payload");
    let roles = command_result["roles"].as_array().unwrap();
    assert_eq!(roles.len(), 4);
    let role_ids: HashSet<&str> = roles
        .iter()
        .filter_map(|role| role["roleId"].as_str())
        .collect();
    for expected in ["orchestrator", "scout", "implementer", "reviewer"] {
        assert!(role_ids.contains(expected));
    }

    // Settings updates persist and hot-restart the sidecar with new effective values.
    let settings = service
        .update_settings(key, json!({ "auto_feedback_to_lead": false }))
        .await
        .unwrap();
    assert_eq!(settings.values["auto_feedback_to_lead"], json!(false));
    let after_settings = service
        .render_panel(key, "collab-overview", PluginPanelRenderRequest::default())
        .await
        .unwrap();
    let mut texts = Vec::new();
    collect_texts(&after_settings.nodes, &mut texts);
    assert!(
        texts
            .iter()
            .any(|text| text.contains("Auto-feedback to lead: disabled"))
    );

    let invalid_panel = service
        .render_panel(key, "missing-panel", PluginPanelRenderRequest::default())
        .await
        .unwrap_err();
    assert_eq!(invalid_panel.category(), "not_found");

    // Hot disable stops the sidecar; enable starts it again.
    service.disable(key).await.unwrap();
    assert!(!service.is_plugin_active(key));
    let disabled_render = service
        .render_panel(key, "collab-overview", PluginPanelRenderRequest::default())
        .await
        .unwrap_err();
    assert_eq!(disabled_render.category(), "invalid_state");
    let enabled = service.enable(key).await.unwrap();
    assert_eq!(enabled.plugin.unwrap().status, PluginStatus::Active);
    assert!(service.is_plugin_active(key));
    assert!(
        service
            .render_panel(key, "collab-overview", PluginPanelRenderRequest::default())
            .await
            .is_ok()
    );

    service.uninstall(key, false).await.unwrap();
    assert!(!service.is_plugin_active(key));
    let listed = service.list_plugins().await.unwrap();
    let collaboration = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .unwrap();
    assert!(!collaboration.installed);
    assert_eq!(collaboration.status, PluginStatus::Available);

    let audit = service.list_audit(100);
    assert!(
        audit
            .entries
            .iter()
            .any(|entry| entry.plugin_key == key && entry.action == "activate")
    );
    assert!(
        audit
            .entries
            .iter()
            .any(|entry| entry.plugin_key == key && entry.action == "panel_action")
    );
    assert!(
        audit
            .entries
            .iter()
            .any(|entry| entry.plugin_key == key && entry.action == "command_invoke")
    );
    assert!(
        audit
            .entries
            .iter()
            .any(|entry| entry.plugin_key == key && entry.action == "settings_update")
    );
    eprintln!("measurement: collaboration_sidecar_panel_render_ms={render_ms}");
}

#[tokio::test]
async fn sidecar_environment_is_allowlisted_and_command_payload_round_trips() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("env-plugin");
    let mut manifest = base_manifest("env-probe", "acme", "Env Probe", "1.0.0", "sidecar");
    manifest["main"] = json!("bin/env-sidecar.mjs");
    manifest["capabilities"] = json!(["thread:read"]);
    manifest["contributes"]["panels"] = json!([{
        "id": "env-panel", "title": "Env", "ui": "components", "entry": "ui/panel.json"
    }]);
    manifest["contributes"]["commands"] = json!([
        { "id": "env.probe", "title": "Env Probe" },
        { "id": "env.fail", "title": "Env Fail" }
    ]);
    let script = r#"
let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index !== -1) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf("\n");
    if (!line) continue;
    const message = JSON.parse(line);
    let result = { ok: true };
    if (message.method === "activate") {
      result = { ok: true, capabilities_ack: ["thread:read"] };
    } else if (message.method === "command.invoke") {
      if (message.params.command_id === "env.fail") {
        result = { ok: false, message: "permission denied", close_dialog: true };
      } else {
        result = {
          ok: true,
          result: {
            env_keys: Object.keys(process.env).sort(),
            command_id: message.params.command_id,
            payload: message.params.payload,
            root: process.env.BRAID_PLUGIN_ROOT,
            data_dir: process.env.BRAID_PLUGIN_DATA_DIR,
            key: process.env.BRAID_PLUGIN_KEY,
          },
        };
      }
    } else if (message.method === "panel.render") {
      result = {
        title: "Env",
        nodes: [{ kind: "text", text: JSON.stringify(message.params.context), children: [] }],
      };
    } else if (message.method === "panel.action") {
      result = { ok: true, message: JSON.stringify(message.params.context), nodes: [] };
    } else if (message.method === "deactivate") {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true } }) + "\n", () => process.exit(0));
      continue;
    }
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result }) + "\n");
  }
});
"#;
    write_plugin(
        &source,
        &manifest,
        &[
            ("bin/env-sidecar.mjs", script),
            ("ui/panel.json", "{\"kind\":\"text\"}"),
        ],
    );
    let service = test_service(&data_dir).await;
    let key = "acme.env-probe";
    let installed = service.install(local_request(&source)).await.unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    let command_response = service
        .invoke_command(
            key,
            "env.probe",
            PluginCommandInvokeRequest {
                payload: Some(json!({ "hello": "world" })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(command_response.ok);
    let result: Value = command_response.result.expect("command result payload");
    let env_keys: HashSet<String> = result["env_keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect();
    for required in [
        "BRAID_PLUGIN_KEY",
        "BRAID_PLUGIN_DATA_DIR",
        "BRAID_PLUGIN_ROOT",
        "PATH",
    ] {
        assert!(
            env_keys.contains(required),
            "missing allowlisted env {required}: {env_keys:?}"
        );
    }
    for forbidden in [
        "HOME",
        "BRAID_AUTH_TOKEN",
        "BRAID_HOST_URL",
        "BRAID_TOKEN",
        "USER",
    ] {
        assert!(
            !env_keys.contains(forbidden),
            "forbidden env {forbidden} leaked: {env_keys:?}"
        );
    }
    assert_eq!(result["key"], json!(key));
    assert_eq!(result["payload"], json!({ "hello": "world" }));
    assert_eq!(result["command_id"], json!("env.probe"));
    let data_dir_value = result["data_dir"].as_str().unwrap();
    assert!(data_dir_value.ends_with("acme.env-probe"));

    // A structured ok:false response stays a normal response and keeps the sidecar alive.
    let failed_command = service
        .invoke_command(key, "env.fail", PluginCommandInvokeRequest::default())
        .await
        .unwrap();
    assert!(!failed_command.ok);
    assert_eq!(failed_command.message.as_deref(), Some("permission denied"));
    assert!(failed_command.close_dialog);
    assert!(service.is_plugin_active(key));
    assert!(
        service
            .invoke_command(key, "env.probe", PluginCommandInvokeRequest::default())
            .await
            .unwrap()
            .ok
    );

    let rendered = service
        .render_panel(key, "env-panel", PluginPanelRenderRequest::default())
        .await
        .unwrap();
    assert_eq!(rendered.nodes[0].kind, "text");
    let render_context: Value =
        serde_json::from_str(rendered.nodes[0].text.as_deref().unwrap()).unwrap();
    assert_eq!(render_context["surface"], Value::Null);
    assert_eq!(render_context["scope"], Value::Null);

    // Surface and scope are forwarded to the sidecar panel.render context.
    let rendered = service
        .render_panel(
            key,
            "env-panel",
            PluginPanelRenderRequest {
                thread_id: Some("thread-9".into()),
                project_id: Some("project-9".into()),
                surface: Some("settings_section".into()),
                scope: Some("project".into()),
            },
        )
        .await
        .unwrap();
    let render_context: Value =
        serde_json::from_str(rendered.nodes[0].text.as_deref().unwrap()).unwrap();
    assert_eq!(render_context["surface"], json!("settings_section"));
    assert_eq!(render_context["scope"], json!("project"));
    assert_eq!(render_context["thread_id"], json!("thread-9"));
    assert_eq!(render_context["project_id"], json!("project-9"));

    // Surface and scope are forwarded to the sidecar panel.action context.
    let acted = service
        .invoke_panel_action(
            key,
            "env-panel",
            PluginPanelActionRequest {
                action_id: "env.action".into(),
                payload: None,
                thread_id: Some("thread-9".into()),
                project_id: Some("project-9".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(acted.ok);
    let action_context: Value = serde_json::from_str(acted.message.as_deref().unwrap()).unwrap();
    assert_eq!(action_context["surface"], json!("settings_section"));
    assert_eq!(action_context["scope"], json!("thread"));
    assert_eq!(action_context["thread_id"], json!("thread-9"));
    assert_eq!(action_context["project_id"], json!("project-9"));
    service.uninstall(key, true).await.unwrap();
}

async fn wait_for<F, Fut>(mut predicate: F, deadline: Duration) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let started = Instant::now();
    loop {
        if predicate().await {
            return true;
        }
        if started.elapsed() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn sidecar_rpc_failure_returns_sidecar_error_and_auto_restarts_without_crashing_host() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("crash-plugin");
    let mut manifest = base_manifest("crasher", "acme", "Crasher", "1.0.0", "sidecar");
    manifest["main"] = json!("bin/crash.mjs");
    manifest["contributes"]["panels"] = json!([{
        "id": "crash-panel", "title": "Crash", "ui": "components", "entry": "ui/panel.json"
    }]);
    let script = r#"
let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index !== -1) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf("\n");
    if (!line) continue;
    const message = JSON.parse(line);
    if (message.method === "activate") {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true, capabilities_ack: [] } }) + "\n");
    } else if (message.method === "panel.render") {
      process.exit(7);
    } else if (message.method === "deactivate") {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true } }) + "\n", () => process.exit(0));
    }
  }
});
"#;
    write_plugin(
        &source,
        &manifest,
        &[
            ("bin/crash.mjs", script),
            ("ui/panel.json", "{\"kind\":\"text\"}"),
        ],
    );
    let service = test_service(&data_dir).await;
    let reasons: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = reasons.clone();
    service.set_change_listener(move |_revision, reason| {
        recorded.lock().unwrap().push(reason.to_owned());
    });
    let key = "acme.crasher";
    let installed = service.install(local_request(&source)).await.unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    // A sidecar that dies while handling a request fails that request without taking the host
    // down. Because the process is gone, the termination monitor owns recovery and auto-restarts.
    let render_error = service
        .render_panel(key, "crash-panel", PluginPanelRenderRequest::default())
        .await
        .unwrap_err();
    assert_eq!(render_error.category(), "sidecar");
    assert!(
        render_error.to_string().contains("exited unexpectedly"),
        "{render_error}"
    );

    let service_for_poll = service.clone();
    let restarted = wait_for(
        move || {
            let service = service_for_poll.clone();
            async move {
                service.is_plugin_active(key)
                    && service
                        .list_plugins()
                        .await
                        .unwrap()
                        .plugins
                        .iter()
                        .any(|plugin| {
                            plugin.qualified_key == key && plugin.status == PluginStatus::Active
                        })
            }
        },
        Duration::from_secs(5),
    )
    .await;
    assert!(
        restarted,
        "exited sidecar must be auto-restarted after the backoff window"
    );
    let listed = service.list_plugins().await.unwrap();
    let plugin = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .unwrap();
    assert_eq!(plugin.status, PluginStatus::Active);
    assert_eq!(plugin.error_message, None);
    assert!(service.is_plugin_active(key));
    assert!(
        service
            .list_audit(100)
            .entries
            .iter()
            .any(|entry| entry.plugin_key == key
                && entry.action == "restart"
                && entry.outcome == "ok")
    );
    assert!(
        reasons
            .lock()
            .unwrap()
            .iter()
            .any(|reason| reason == "sidecar_restart"),
        "change listener must observe the restart"
    );

    // The host remains fully operational: unrelated operations still work.
    let _ = service.list_plugins().await.unwrap();
    let disabled = service.disable(key).await.unwrap();
    assert_eq!(disabled.plugin.unwrap().status, PluginStatus::Disabled);
}

#[tokio::test]
async fn unexpected_sidecar_exit_is_auto_restarted_after_backoff_until_it_succeeds() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("exit-once-plugin");
    let mut manifest = base_manifest("exit-once", "acme", "Exit Once", "1.0.0", "sidecar");
    manifest["main"] = json!("bin/exit-once.mjs");
    let script = r#"
import fs from "node:fs";
import path from "node:path";
const marker = path.join(process.env.BRAID_PLUGIN_DATA_DIR, "starts.txt");
let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index !== -1) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf("\n");
    if (!line) continue;
    const message = JSON.parse(line);
    if (message.method === "activate") {
      let count = 0;
      try { count = parseInt(fs.readFileSync(marker, "utf8"), 10) || 0; } catch {}
      count += 1;
      fs.writeFileSync(marker, String(count));
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true, capabilities_ack: [] } }) + "\n");
      if (count <= 1) setTimeout(() => process.exit(3), 120);
    } else if (message.method === "deactivate") {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true } }) + "\n", () => process.exit(0));
    }
  }
});
"#;
    write_plugin(&source, &manifest, &[("bin/exit-once.mjs", script)]);
    let service = test_service(&data_dir).await;
    let reasons: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = reasons.clone();
    service.set_change_listener(move |_revision, reason| {
        recorded.lock().unwrap().push(reason.to_owned());
    });
    let key = "acme.exit-once";
    let installed = service.install(local_request(&source)).await.unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);

    // First process crashes shortly after activate; the host restarts it after the initial
    // 500 ms backoff and the second process stays alive.
    let service_for_poll = service.clone();
    let recovered = wait_for(
        move || {
            let service = service_for_poll.clone();
            async move {
                service.is_plugin_active(key)
                    && service.list_audit(100).entries.iter().any(|entry| {
                        entry.plugin_key == key
                            && entry.action == "restart"
                            && entry.outcome == "ok"
                    })
            }
        },
        Duration::from_secs(5),
    )
    .await;
    assert!(recovered, "sidecar must auto-restart and stay active");
    tokio::time::sleep(Duration::from_millis(400)).await;
    let listed = service.list_plugins().await.unwrap();
    let plugin = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .unwrap();
    assert_eq!(plugin.status, PluginStatus::Active);
    assert_eq!(plugin.error_message, None);
    assert!(service.is_plugin_active(key));
    assert!(
        reasons
            .lock()
            .unwrap()
            .iter()
            .any(|reason| reason == "sidecar_restart"),
        "change listener must observe sidecar_restart"
    );
    assert!(
        !service
            .list_audit(100)
            .entries
            .iter()
            .any(|entry| entry.plugin_key == key && entry.action == "sidecar_error"),
        "a successful auto-restart must not leave a sidecar_error audit entry"
    );
    service.disable(key).await.unwrap();
}

#[tokio::test]
async fn repeated_sidecar_exit_hits_restart_limit_then_manual_enable_resets_state() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("exit-loop-plugin");
    let mut manifest = base_manifest("exit-loop", "acme", "Exit Loop", "1.0.0", "sidecar");
    manifest["main"] = json!("bin/exit-loop.mjs");
    // Crashes on the first four starts: one initial launch plus three automatic restarts. The
    // fifth start (after an operator enable resets history) stays alive.
    let script = r#"
import fs from "node:fs";
import path from "node:path";
const marker = path.join(process.env.BRAID_PLUGIN_DATA_DIR, "starts.txt");
let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index !== -1) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf("\n");
    if (!line) continue;
    const message = JSON.parse(line);
    if (message.method === "activate") {
      let count = 0;
      try { count = parseInt(fs.readFileSync(marker, "utf8"), 10) || 0; } catch {}
      count += 1;
      fs.writeFileSync(marker, String(count));
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true, capabilities_ack: [] } }) + "\n");
      if (count <= 4) setTimeout(() => process.exit(3), 120);
    } else if (message.method === "deactivate") {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true } }) + "\n", () => process.exit(0));
    }
  }
});
"#;
    write_plugin(&source, &manifest, &[("bin/exit-loop.mjs", script)]);
    let service = test_service(&data_dir).await;
    let reasons: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = reasons.clone();
    service.set_change_listener(move |_revision, reason| {
        recorded.lock().unwrap().push(reason.to_owned());
    });
    let key = "acme.exit-loop";
    let installed = service.install(local_request(&source)).await.unwrap();
    assert_eq!(installed.plugin.unwrap().status, PluginStatus::Active);
    assert!(service.is_plugin_active(key));

    // Backoff schedule 500 ms -> 2 s -> 5 s takes ~7.5 s; bound the wait at 20 s.
    let error_message = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let listed = service.list_plugins().await.unwrap();
            let plugin = listed
                .plugins
                .iter()
                .find(|plugin| plugin.qualified_key == key)
                .expect("plugin listed");
            if plugin.status == PluginStatus::Error {
                break plugin.error_message.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("sidecar must hit the 3-restart/60s limit within 20s");
    let error_message = error_message.expect("error message");
    assert!(
        error_message.contains("exited unexpectedly"),
        "error message must mention unexpected exit: {error_message}"
    );
    assert!(
        error_message.contains("automatic restart limit reached"),
        "error message must mention restart limit: {error_message}"
    );
    assert!(!service.is_plugin_active(key));

    let audit = service.list_audit(200);
    let restart_count = audit
        .entries
        .iter()
        .filter(|entry| {
            entry.plugin_key == key && entry.action == "restart" && entry.outcome == "ok"
        })
        .count();
    assert_eq!(
        restart_count, 3,
        "exactly three automatic restarts before the limit"
    );
    assert!(
        audit.entries.iter().any(|entry| {
            entry.plugin_key == key
                && entry.action == "sidecar_error"
                && entry.outcome == "error"
                && entry.detail.contains("automatic restart limit reached")
        }),
        "restart limit must write a sidecar_error audit entry"
    );
    assert!(
        reasons
            .lock()
            .unwrap()
            .iter()
            .any(|reason| reason == "sidecar_error"),
        "change listener must observe sidecar_error"
    );

    // Manual disable clears the error; manual enable resets restart history and activates the
    // fifth (healthy) process.
    let disabled = service.disable(key).await.unwrap();
    let disabled_plugin = disabled.plugin.unwrap();
    assert_eq!(disabled_plugin.status, PluginStatus::Disabled);
    assert_eq!(disabled_plugin.error_message, None);
    assert!(!service.is_plugin_active(key));

    let enabled = service.enable(key).await.unwrap();
    let enabled_plugin = enabled.plugin.unwrap();
    assert_eq!(enabled_plugin.status, PluginStatus::Active);
    assert_eq!(enabled_plugin.error_message, None);
    assert!(service.is_plugin_active(key));
    tokio::time::sleep(Duration::from_millis(600)).await;
    let listed = service.list_plugins().await.unwrap();
    let plugin = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .unwrap();
    assert_eq!(plugin.status, PluginStatus::Active);
    assert_eq!(plugin.error_message, None);
    assert!(service.is_plugin_active(key));
    service.disable(key).await.unwrap();
}
