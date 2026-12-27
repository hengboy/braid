use crate::common;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use braid_plugins::{HostBridge, HostBridgeError, PluginService, PluginServiceConfig};
use braid_protocol::plugin::{
    PluginCapability, PluginCommandInvokeRequest, PluginInstallRequest, PluginInstallSource,
    PluginInstallSourceKind, PluginPanelActionRequest, PluginPanelRenderRequest, PluginStatus,
    PluginUiNavigationKind, PluginUiTreeNode,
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

fn collect_ids(nodes: &[PluginUiTreeNode], ids: &mut Vec<String>) {
    for node in nodes {
        if let Some(id) = &node.id {
            ids.push(id.clone());
        }
        collect_ids(&node.children, ids);
    }
}

fn find_node<'a>(nodes: &'a [PluginUiTreeNode], id: &str) -> Option<&'a PluginUiTreeNode> {
    for node in nodes {
        if node.id.as_deref() == Some(id) {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, id) {
            return Some(found);
        }
    }
    None
}

fn builtin_role(
    role_id: &str,
    display_name: &str,
    can_delegate: bool,
    max_child_depth: u32,
    system_prompt: &str,
) -> Value {
    json!({
        "role_id": role_id,
        "display_name": display_name,
        "builtin": true,
        "provider": "alpha",
        "model": "alpha-1",
        "reasoning_effort": null,
        "permission_policy": "isolated_write",
        "prefer_heterogeneous": false,
        "system_prompt": system_prompt,
        "prompt_source": "builtin",
        "inherited_from": "builtin",
        "updated_at": 0,
        "can_delegate": can_delegate,
        "max_child_depth": max_child_depth
    })
}

struct AgentTeamMockBridge {
    roles: Mutex<Vec<Value>>,
    policy: Mutex<Value>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl AgentTeamMockBridge {
    fn new() -> Self {
        Self {
            roles: Mutex::new(vec![
                builtin_role(
                    "orchestrator",
                    "Orchestrator",
                    true,
                    1,
                    "Coordinates delegation across child roles.",
                ),
                builtin_role(
                    "scout",
                    "Scout",
                    false,
                    0,
                    "Gathers bounded, evidence-backed context.",
                ),
                builtin_role(
                    "implementer",
                    "Implementer",
                    false,
                    0,
                    "Implements the requested change within the declared write scope.",
                ),
                builtin_role(
                    "reviewer",
                    "Reviewer",
                    false,
                    0,
                    "Independently reviews changes for correctness and regressions.",
                ),
            ]),
            policy: Mutex::new(json!({
                "max_concurrency": 4,
                "auto_merge_if_clean": false,
                "review_rounds_used": 1,
                "review_rounds_limit": 2,
                "auto_feedback_to_lead": true
            })),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn record(&self, method: &str, params: Value) {
        self.calls.lock().unwrap().push((method.to_owned(), params));
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn roles(&self) -> Vec<Value> {
        self.roles.lock().unwrap().clone()
    }

    fn policy(&self) -> Value {
        self.policy.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl HostBridge for AgentTeamMockBridge {
    async fn providers_list(&self) -> Result<Value, HostBridgeError> {
        self.record("providers.list", Value::Null);
        Ok(json!({
            "providers": [
                {
                    "provider_id": "alpha",
                    "display_name": "Alpha Provider",
                    "version": "1.0.0",
                    "health": "ready",
                    "models": [
                        {
                            "model_id": "alpha-1",
                            "display_name": "Alpha One",
                            "reasoning_efforts": ["low", "medium", "high"],
                            "default_reasoning_effort": "high"
                        },
                        {
                            "model_id": "alpha-2",
                            "display_name": "Alpha Two",
                            "reasoning_efforts": ["low", "high"],
                            "default_reasoning_effort": "low"
                        }
                    ]
                },
                {
                    "provider_id": "beta",
                    "display_name": "Beta Provider",
                    "version": "1.0.0",
                    "health": "ready",
                    "models": [
                        {
                            "model_id": "beta-1",
                            "display_name": "Beta One",
                            "reasoning_efforts": ["medium", "xhigh"],
                            "default_reasoning_effort": "xhigh"
                        }
                    ]
                }
            ]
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

    async fn agent_team_roles_list(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.roles.list", params);
        Ok(json!({ "roles": self.roles.lock().unwrap().clone() }))
    }

    async fn agent_team_roles_upsert(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.roles.upsert", params.clone());
        let input = params.get("input").cloned().unwrap_or(Value::Null);
        let role_id = input
            .get("role_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if role_id.is_empty() {
            return Err(HostBridgeError::invalid_params("role_id is required"));
        }
        let scope_kind = input
            .get("scope_kind")
            .and_then(Value::as_str)
            .unwrap_or("global")
            .to_owned();
        let mut roles = self.roles.lock().unwrap();
        let existing_index = roles
            .iter()
            .position(|role| role.get("role_id").and_then(Value::as_str) == Some(role_id.as_str()));
        let updated = if let Some(index) = existing_index {
            let mut role = roles[index].clone();
            for key in [
                "provider",
                "model",
                "reasoning_effort",
                "system_prompt",
                "display_name",
                "permission_policy",
            ] {
                if let Some(value) = input.get(key) {
                    if value.is_string() || value.is_null() {
                        role[key] = value.clone();
                    }
                }
            }
            if let Some(prefer) = input.get("prefer_heterogeneous").and_then(Value::as_bool) {
                role["prefer_heterogeneous"] = json!(prefer);
            }
            role["prompt_source"] = json!("custom");
            role["inherited_from"] = json!(scope_kind);
            roles[index] = role.clone();
            role
        } else {
            let display_name = input
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or(role_id.as_str())
                .to_owned();
            let role = json!({
                "role_id": role_id,
                "display_name": display_name,
                "builtin": false,
                "provider": input.get("provider").cloned().unwrap_or(json!("")),
                "model": input.get("model").cloned().unwrap_or(json!("")),
                "reasoning_effort": input.get("reasoning_effort").cloned().unwrap_or(Value::Null),
                "permission_policy": input
                    .get("permission_policy")
                    .and_then(Value::as_str)
                    .unwrap_or("read_only"),
                "prefer_heterogeneous": input
                    .get("prefer_heterogeneous")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                "system_prompt": input
                    .get("system_prompt")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                "prompt_source": "custom",
                "inherited_from": scope_kind,
                "updated_at": 0,
                "can_delegate": false,
                "max_child_depth": 0
            });
            roles.push(role.clone());
            role
        };
        Ok(json!({ "role": updated }))
    }

    async fn agent_team_roles_reset(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.roles.reset", params);
        Ok(json!({ "roles": self.roles.lock().unwrap().clone() }))
    }

    async fn agent_team_roles_delete(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.roles.delete", params.clone());
        let role_id = params
            .get("role_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut roles = self.roles.lock().unwrap();
        let before = roles.len();
        roles.retain(|role| role.get("role_id").and_then(Value::as_str) != Some(role_id.as_str()));
        let deleted_count = before - roles.len();
        Ok(json!({
            "role_id": role_id,
            "deleted": deleted_count > 0,
            "deleted_count": deleted_count
        }))
    }

    async fn agent_team_roles_preview_prompt(
        &self,
        params: Value,
    ) -> Result<Value, HostBridgeError> {
        self.record("agent_team.roles.preview_prompt", params.clone());
        let role_id = params
            .get("role_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let prompt = params
            .get("system_prompt_override")
            .and_then(Value::as_str)
            .unwrap_or("effective role prompt")
            .to_owned();
        let policy = params
            .get("permission_policy_override")
            .and_then(Value::as_str)
            .unwrap_or("read_only");
        Ok(json!({
            "role_id": role_id,
            "prompt_source": "custom",
            "effective_role_prompt": prompt,
            "host_guardrails": format!("Host guardrails for {policy}"),
            "composed_prompt": format!("Host guardrails for {policy}\n---\n{prompt}")
        }))
    }

    async fn agent_team_policy_get(&self, thread_id: &str) -> Result<Value, HostBridgeError> {
        self.record("agent_team.policy.get", json!({ "thread_id": thread_id }));
        Ok(json!({
            "thread_id": thread_id,
            "policy": self.policy.lock().unwrap().clone()
        }))
    }

    async fn agent_team_policy_update(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.policy.update", params.clone());
        let thread_id = params
            .get("thread_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if thread_id.is_empty() {
            return Err(HostBridgeError::invalid_params("thread_id is required"));
        }
        let mut policy = self.policy.lock().unwrap();
        if let Some(value) = params.get("max_concurrency").and_then(Value::as_u64) {
            policy["max_concurrency"] = json!(value);
        }
        if let Some(value) = params.get("auto_merge_if_clean").and_then(Value::as_bool) {
            policy["auto_merge_if_clean"] = json!(value);
        }
        if let Some(value) = params.get("review_rounds_limit").and_then(Value::as_u64) {
            policy["review_rounds_limit"] = json!(value);
        }
        if let Some(value) = params.get("auto_feedback_to_lead").and_then(Value::as_bool) {
            policy["auto_feedback_to_lead"] = json!(value);
        }
        Ok(json!({ "thread_id": thread_id, "policy": policy.clone() }))
    }
}

#[tokio::test]
async fn official_agent_team_sidecar_activate_render_action_command_deactivate() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let bridge_impl = Arc::new(AgentTeamMockBridge::new());
    let bridge: Arc<dyn HostBridge> = bridge_impl.clone();
    let service = PluginService::new(PluginServiceConfig::new(&data_dir).with_host_bridge(bridge))
        .await
        .expect("official agent_team bootstrap must start");
    let key = "braid.agent-team";

    let listed = service.list_plugins().await.unwrap();
    let agent_team = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .expect("agent_team listed");
    assert_eq!(agent_team.version, "1.1.0");
    assert_eq!(agent_team.status, PluginStatus::Active);
    assert!(agent_team.installed && agent_team.enabled);
    assert_eq!(agent_team.error_message, None);
    assert!(
        agent_team
            .capabilities
            .contains(&PluginCapability::ProvidersRead),
        "agent_team must declare providers:read: {:?}",
        agent_team.capabilities
    );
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
            "agent-team-overview",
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
    assert_eq!(rendered.title, "Agent Team");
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
            "agent-team-overview",
            PluginPanelActionRequest {
                action_id: "agent-team.toggle_auto_feedback".into(),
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
        .render_panel(
            key,
            "agent-team-overview",
            PluginPanelRenderRequest::default(),
        )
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
            "agent-team-overview",
            PluginPanelActionRequest {
                action_id: "agent-team.refresh_roles".into(),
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
            "agent-team-overview",
            PluginPanelActionRequest {
                action_id: "agent-team.unknown".into(),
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
            "agent-team.open_roles",
            PluginCommandInvokeRequest {
                payload: Some(json!({})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(command_response.ok);
    assert!(!command_response.close_dialog);
    assert!(
        command_response.result.is_none(),
        "declarative command must not round-trip through the sidecar"
    );
    let navigation = command_response
        .navigation
        .expect("declarative navigation intent");
    assert_eq!(navigation.kind, PluginUiNavigationKind::OpenSettingsSection);
    assert_eq!(navigation.section_id.as_deref(), Some("agent-team"));
    assert_eq!(navigation.scope.as_deref(), Some("thread"));
    assert_eq!(navigation.panel_id, None);

    // Settings panel render resolves roles, providers and thread policy through the host bridge.
    let settings_rendered = service
        .render_panel(
            key,
            "agent-team-settings",
            PluginPanelRenderRequest {
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(settings_rendered.title, "Agent Team");
    let mut settings_texts = Vec::new();
    collect_texts(&settings_rendered.nodes, &mut settings_texts);
    for expected in [
        "Agent Team roles",
        "Role models and prompts resolved across precedence layers.",
        "builtin <- global <- project <- thread",
        "Current thread policy",
        "Used 1 of 2 rounds.",
        "1 to 16 concurrent child runs.",
    ] {
        assert!(
            settings_texts.iter().any(|text| text.contains(expected)),
            "agent-team-settings render must include `{expected}`: {settings_texts:?}"
        );
    }
    let mut settings_ids = Vec::new();
    collect_ids(&settings_rendered.nodes, &mut settings_ids);
    for expected in [
        "agent-team-settings-root",
        "agent-team-settings-heading",
        "agent-team-settings-description",
        "agent-team-role-create-open",
        "agent-team-inheritance-chain",
        "agent-team-role-orchestrator",
        "agent-team-role-orchestrator-provider",
        "agent-team-role-orchestrator-model",
        "agent-team-role-orchestrator-reasoning",
        "agent-team-role-orchestrator-heterogeneous",
        "agent-team-role-orchestrator-prompt",
        "agent-team-role-save-orchestrator",
        "agent-team-role-reset-orchestrator",
        "agent-team-role-preview-orchestrator",
        "agent-team-policy-section",
        "agent-team-policy-max-concurrency",
        "agent-team-policy-review-rounds",
        "agent-team-policy-review-rounds-hint",
        "agent-team-policy-auto-merge",
        "agent-team-policy-auto-feedback",
        "agent-team-policy-save",
    ] {
        assert!(
            settings_ids.iter().any(|id| id == expected),
            "agent-team-settings render must contain node id `{expected}`: {settings_ids:?}"
        );
    }
    assert!(
        find_node(
            &settings_rendered.nodes,
            "agent-team-role-delete-orchestrator"
        )
        .is_none(),
        "builtin roles must not expose a delete button"
    );
    assert!(
        find_node(
            &settings_rendered.nodes,
            "agent-team-role-orchestrator-display-name"
        )
        .is_none(),
        "builtin roles must not expose a display name input"
    );
    let provider_node = find_node(
        &settings_rendered.nodes,
        "agent-team-role-orchestrator-provider",
    )
    .expect("provider select");
    let provider_options: Vec<&str> = provider_node
        .options
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|option| option.value.as_str())
        .collect();
    assert_eq!(provider_options, vec!["alpha", "beta"]);
    let model_node = find_node(
        &settings_rendered.nodes,
        "agent-team-role-orchestrator-model",
    )
    .expect("model select");
    assert_eq!(model_node.value.as_deref(), Some("alpha-1"));
    assert_eq!(model_node.allow_custom, Some(true));
    let model_options: Vec<&str> = model_node
        .options
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|option| option.value.as_str())
        .collect();
    assert_eq!(model_options, vec!["alpha-1", "alpha-2"]);
    let meta_node = find_node(
        &settings_rendered.nodes,
        "agent-team-role-meta-orchestrator",
    )
    .expect("role meta");
    assert_eq!(meta_node.text.as_deref(), Some("orchestrator · Built-in"));
    let inherited_node = find_node(
        &settings_rendered.nodes,
        "agent-team-role-inherited-orchestrator",
    )
    .expect("inherited badge");
    assert_eq!(inherited_node.tone.as_deref(), Some("neutral"));
    assert_eq!(
        inherited_node.label.as_deref(),
        Some("inherited_from: builtin")
    );
    let delegate_node = find_node(
        &settings_rendered.nodes,
        "agent-team-role-delegate-orchestrator",
    )
    .expect("delegate badge");
    assert_eq!(delegate_node.tone.as_deref(), Some("info"));
    let depth_node = find_node(
        &settings_rendered.nodes,
        "agent-team-role-depth-orchestrator",
    )
    .expect("depth badge");
    assert_eq!(depth_node.label.as_deref(), Some("Max depth 1"));
    let prompt_source_node = find_node(
        &settings_rendered.nodes,
        "agent-team-role-prompt-source-orchestrator",
    )
    .expect("prompt source");
    assert_eq!(
        prompt_source_node.text.as_deref(),
        Some("prompt_source: builtin")
    );

    // Provider -> Model -> Reasoning linkage keeps per-context drafts.
    let provider_changed = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.provider_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-role-orchestrator-provider",
                    "value": "beta",
                    "form_values": { "agent-team-role-orchestrator-provider": "beta" }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(provider_changed.ok);
    let provider_changed_nodes = provider_changed.nodes.expect("provider changed nodes");
    let model_after_provider = find_node(
        &provider_changed_nodes,
        "agent-team-role-orchestrator-model",
    )
    .expect("model select after provider change");
    assert_eq!(model_after_provider.value.as_deref(), Some("beta-1"));
    let model_options_after_provider: Vec<&str> = model_after_provider
        .options
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|option| option.value.as_str())
        .collect();
    assert_eq!(model_options_after_provider, vec!["beta-1"]);
    let reasoning_after_provider = find_node(
        &provider_changed_nodes,
        "agent-team-role-orchestrator-reasoning",
    )
    .expect("reasoning select after provider change");
    assert_eq!(reasoning_after_provider.value.as_deref(), Some("xhigh"));

    let provider_back = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.provider_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-role-orchestrator-provider",
                    "value": "alpha",
                    "form_values": { "agent-team-role-orchestrator-provider": "alpha" }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(provider_back.ok);
    let provider_back_nodes = provider_back.nodes.expect("provider back nodes");
    assert_eq!(
        find_node(&provider_back_nodes, "agent-team-role-orchestrator-model")
            .expect("model select")
            .value
            .as_deref(),
        Some("alpha-1")
    );
    assert_eq!(
        find_node(
            &provider_back_nodes,
            "agent-team-role-orchestrator-reasoning"
        )
        .expect("reasoning select")
        .value
        .as_deref(),
        Some("high")
    );

    let model_changed = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.model_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-role-orchestrator-model",
                    "value": "alpha-2",
                    "form_values": {
                        "agent-team-role-orchestrator-provider": "alpha",
                        "agent-team-role-orchestrator-model": "alpha-2"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(model_changed.ok);
    let model_changed_nodes = model_changed.nodes.expect("model changed nodes");
    assert_eq!(
        find_node(&model_changed_nodes, "agent-team-role-orchestrator-model")
            .expect("model select")
            .value
            .as_deref(),
        Some("alpha-2")
    );
    assert_eq!(
        find_node(
            &model_changed_nodes,
            "agent-team-role-orchestrator-reasoning"
        )
        .expect("reasoning select")
        .value
        .as_deref(),
        Some("low")
    );

    let reasoning_changed = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.reasoning_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-role-orchestrator-reasoning",
                    "value": "medium",
                    "form_values": {
                        "agent-team-role-orchestrator-provider": "alpha",
                        "agent-team-role-orchestrator-model": "alpha-2",
                        "agent-team-role-orchestrator-reasoning": "medium"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(reasoning_changed.ok);
    let reasoning_changed_nodes = reasoning_changed.nodes.expect("reasoning changed nodes");
    assert_eq!(
        find_node(
            &reasoning_changed_nodes,
            "agent-team-role-orchestrator-reasoning"
        )
        .expect("reasoning select")
        .value
        .as_deref(),
        Some("medium")
    );
    assert_eq!(
        find_node(
            &reasoning_changed_nodes,
            "agent-team-role-orchestrator-model"
        )
        .expect("model select")
        .value
        .as_deref(),
        Some("alpha-2")
    );

    // Save a builtin role override through the host bridge.
    let save_response = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.save.orchestrator".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-role-orchestrator-provider": "alpha",
                        "agent-team-role-orchestrator-model": "alpha-2",
                        "agent-team-role-orchestrator-reasoning": "medium",
                        "agent-team-role-orchestrator-heterogeneous": true,
                        "agent-team-role-orchestrator-prompt": "Updated orchestrator prompt"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(save_response.ok);
    assert_eq!(save_response.message.as_deref(), Some("Role saved."));
    let save_toast = save_response.toast.expect("save toast");
    assert_eq!(save_toast.tone, "success");
    assert_eq!(save_toast.message, "Role saved.");
    let save_nodes = save_response.nodes.expect("save nodes");
    let saved_prompt_node =
        find_node(&save_nodes, "agent-team-role-orchestrator-prompt").expect("saved prompt");
    assert_eq!(
        saved_prompt_node.value.as_deref(),
        Some("Updated orchestrator prompt")
    );
    let calls_snapshot = bridge_impl.calls();
    let last_upsert = calls_snapshot
        .iter()
        .rev()
        .find(|(method, _)| method == "agent_team.roles.upsert")
        .expect("role upsert call");
    let upsert_input = last_upsert.1.get("input").expect("upsert input");
    assert_eq!(upsert_input["scope_kind"], json!("thread"));
    assert_eq!(upsert_input["scope_id"], json!("thread-1"));
    assert_eq!(upsert_input["role_id"], json!("orchestrator"));
    assert_eq!(upsert_input["provider"], json!("alpha"));
    assert_eq!(upsert_input["model"], json!("alpha-2"));
    assert_eq!(upsert_input["reasoning_effort"], json!("medium"));
    assert!(
        upsert_input.get("permission_policy").is_none(),
        "role saves must not send a permission policy: {upsert_input}"
    );
    assert_eq!(upsert_input["prefer_heterogeneous"], json!(true));
    assert_eq!(
        upsert_input["system_prompt"],
        json!("Updated orchestrator prompt")
    );
    assert!(
        upsert_input.get("display_name").is_none(),
        "builtin role save must not send display_name: {upsert_input}"
    );

    let reset_response = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.reset.orchestrator".into(),
                payload: Some(json!({})),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(reset_response.ok);
    assert_eq!(
        reset_response.message.as_deref(),
        Some("Role reset to default.")
    );
    let reset_toast = reset_response.toast.expect("reset toast");
    assert_eq!(reset_toast.tone, "success");
    assert_eq!(reset_toast.message, "Role reset to default.");
    assert!(
        bridge_impl
            .calls()
            .iter()
            .any(|(method, params)| method == "agent_team.roles.reset"
                && params["role_id"] == json!("orchestrator")
                && params["scope_kind"] == json!("thread"))
    );

    // Preview effective prompt returns the three-section dialog.
    let preview_response = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.preview.orchestrator".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-role-orchestrator-prompt": "Preview prompt override"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(preview_response.ok);
    let preview_dialog = preview_response.dialog.expect("preview dialog");
    assert_eq!(preview_dialog.id, "agent-team-preview-orchestrator");
    assert_eq!(preview_dialog.title, "Effective prompt preview");
    assert_eq!(preview_dialog.size.as_deref(), Some("lg"));
    assert_eq!(
        preview_dialog.description.as_deref(),
        Some("orchestrator · custom")
    );
    let mut preview_texts = Vec::new();
    collect_texts(&preview_dialog.nodes, &mut preview_texts);
    for expected in [
        "Host guardrails",
        "Effective role prompt",
        "Composed prompt",
    ] {
        assert!(
            preview_texts.iter().any(|text| text == expected),
            "preview dialog must include section `{expected}`: {preview_texts:?}"
        );
    }
    let composed_node = find_node(&preview_dialog.nodes, "agent-team-composed-prompt")
        .expect("composed prompt code node");
    assert_eq!(
        composed_node.text.as_deref(),
        Some("Host guardrails for read_only\n---\nPreview prompt override")
    );
    let calls_snapshot = bridge_impl.calls();
    let preview_call = calls_snapshot
        .iter()
        .rev()
        .find(|(method, _)| method == "agent_team.roles.preview_prompt")
        .expect("preview call");
    assert_eq!(preview_call.1["thread_id"], json!("thread-1"));
    assert_eq!(preview_call.1["project_id"], json!("project-1"));
    assert_eq!(preview_call.1["role_id"], json!("orchestrator"));
    assert_eq!(
        preview_call.1["system_prompt_override"],
        json!("Preview prompt override")
    );
    assert!(
        preview_call.1.get("permission_policy_override").is_none(),
        "preview must not send a role permission override: {}",
        preview_call.1
    );

    let closed = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.dialog.close".into(),
                payload: None,
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(closed.ok);
    assert!(closed.close_dialog);

    // Thread policy save clamps values and persists through the host bridge.
    let policy_save = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.policy.save".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-policy-max-concurrency": "8",
                        "agent-team-policy-review-rounds": "3",
                        "agent-team-policy-auto-merge": true,
                        "agent-team-policy-auto-feedback": false
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(policy_save.ok);
    assert_eq!(
        policy_save.message.as_deref(),
        Some("Agent Team policy saved.")
    );
    let policy_toast = policy_save.toast.expect("policy toast");
    assert_eq!(policy_toast.tone, "success");
    assert_eq!(policy_toast.message, "Agent Team policy saved.");
    let policy_nodes = policy_save.nodes.expect("policy nodes");
    let mut policy_texts = Vec::new();
    collect_texts(&policy_nodes, &mut policy_texts);
    assert!(
        policy_texts
            .iter()
            .any(|text| text.contains("Used 1 of 3 rounds.")),
        "policy hint must reflect the new limit: {policy_texts:?}"
    );
    assert_eq!(
        find_node(&policy_nodes, "agent-team-policy-max-concurrency")
            .expect("max concurrency input")
            .value
            .as_deref(),
        Some("8")
    );
    assert_eq!(
        find_node(&policy_nodes, "agent-team-policy-auto-merge")
            .expect("auto merge switch")
            .checked,
        Some(true)
    );
    assert_eq!(
        find_node(&policy_nodes, "agent-team-policy-auto-feedback")
            .expect("auto feedback switch")
            .checked,
        Some(false)
    );
    let saved_policy = bridge_impl.policy();
    assert_eq!(saved_policy["max_concurrency"], json!(8));
    assert_eq!(saved_policy["review_rounds_limit"], json!(3));
    assert_eq!(saved_policy["auto_merge_if_clean"], json!(true));
    assert_eq!(saved_policy["auto_feedback_to_lead"], json!(false));

    // Create dialog provider/model linkage, validation and submission.
    let create_open = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.create_open".into(),
                payload: None,
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(create_open.ok);
    let create_dialog = create_open.dialog.expect("create dialog");
    assert_eq!(create_dialog.id, "agent-team-create-role");
    assert_eq!(create_dialog.title, "New custom role");
    assert_eq!(create_dialog.size.as_deref(), Some("lg"));
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-role-id")
            .expect("role id input")
            .required,
        Some(true)
    );
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-provider")
            .expect("provider select")
            .value
            .as_deref(),
        Some("alpha")
    );
    let create_model_node =
        find_node(&create_dialog.nodes, "agent-team-create-model").expect("model select");
    assert_eq!(create_model_node.value.as_deref(), Some("alpha-1"));
    assert_eq!(create_model_node.allow_custom, Some(true));
    assert_eq!(
        create_model_node.custom_placeholder.as_deref(),
        Some("Enter a model id")
    );
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-effort")
            .expect("effort select")
            .value
            .as_deref(),
        Some("high")
    );
    assert!(
        find_node(&create_dialog.nodes, "agent-team-create-policy").is_none(),
        "create dialog must not expose a permission policy selector"
    );

    let create_provider_changed = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.create.provider_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-create-provider",
                    "value": "beta",
                    "form_values": {
                        "agent-team-create-role-id": "researcher",
                        "agent-team-create-display-name": "Researcher",
                        "agent-team-create-provider": "alpha",
                        "agent-team-create-model": "alpha-1",
                        "agent-team-create-effort": "high",
                        "agent-team-create-system-prompt": "Gather things"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(create_provider_changed.ok);
    let create_dialog = create_provider_changed.dialog.expect("create dialog");
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-model")
            .expect("model select")
            .value
            .as_deref(),
        Some("beta-1")
    );
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-effort")
            .expect("effort select")
            .value
            .as_deref(),
        Some("xhigh")
    );
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-role-id")
            .expect("role id input")
            .value
            .as_deref(),
        Some("researcher")
    );
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-system-prompt")
            .expect("prompt textarea")
            .value
            .as_deref(),
        Some("Gather things")
    );

    let create_model_changed = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.create.model_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-create-model",
                    "value": "beta-1",
                    "form_values": {
                        "agent-team-create-role-id": "researcher",
                        "agent-team-create-display-name": "Researcher",
                        "agent-team-create-provider": "beta",
                        "agent-team-create-model": "beta-1",
                        "agent-team-create-effort": "xhigh",
                        "agent-team-create-system-prompt": "Gather things"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(create_model_changed.ok);
    let create_dialog = create_model_changed.dialog.expect("create dialog");
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-effort")
            .expect("effort select")
            .value
            .as_deref(),
        Some("xhigh")
    );

    let invalid_create = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.create_submit".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-create-role-id": "Bad ID!",
                        "agent-team-create-display-name": "Bad",
                        "agent-team-create-provider": "beta",
                        "agent-team-create-model": "beta-1",
                        "agent-team-create-effort": "xhigh",
                        "agent-team-create-system-prompt": "Nope"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(!invalid_create.ok);
    assert_eq!(
        invalid_create.message.as_deref(),
        Some("role_id must be 2 to 32 characters matching [a-z0-9_-].")
    );
    let invalid_dialog = invalid_create.dialog.expect("invalid dialog");
    assert_eq!(
        find_node(&invalid_dialog.nodes, "agent-team-create-role-id")
            .expect("role id input")
            .error
            .as_deref(),
        Some("role_id must be 2 to 32 characters matching [a-z0-9_-].")
    );
    assert!(
        find_node(&invalid_dialog.nodes, "agent-team-create-error").is_some(),
        "invalid create dialog must include an error callout"
    );

    let created = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.create_submit".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-create-role-id": "researcher",
                        "agent-team-create-display-name": "Researcher",
                        "agent-team-create-provider": "beta",
                        "agent-team-create-model": "beta-1",
                        "agent-team-create-effort": "xhigh",
                        "agent-team-create-system-prompt": "Gather things"
                    }
                })),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(created.ok);
    assert!(created.close_dialog);
    let created_toast = created.toast.expect("create toast");
    assert_eq!(created_toast.tone, "success");
    assert_eq!(created_toast.message, "Role created.");
    let created_nodes = created.nodes.expect("created nodes");
    assert!(
        find_node(&created_nodes, "agent-team-role-researcher").is_some(),
        "created role card must be rendered"
    );
    let custom_display_name = find_node(&created_nodes, "agent-team-role-researcher-display-name")
        .expect("custom display name input");
    assert_eq!(custom_display_name.value.as_deref(), Some("Researcher"));
    let delete_button = find_node(&created_nodes, "agent-team-role-delete-researcher")
        .expect("custom role delete button");
    let confirm = delete_button.confirm.as_ref().expect("delete confirm");
    assert_eq!(confirm.title.as_deref(), Some("Delete this role?"));
    assert_eq!(
        confirm.message.as_deref(),
        Some("Delete custom role \"Researcher\"? This cannot be undone.")
    );
    assert_eq!(confirm.confirm_label.as_deref(), Some("Delete"));
    assert_eq!(confirm.cancel_label.as_deref(), Some("Cancel"));
    let created_roles = bridge_impl.roles();
    let researcher = created_roles
        .iter()
        .find(|role| role["role_id"] == json!("researcher"))
        .expect("custom role persisted");
    assert_eq!(researcher["builtin"], json!(false));
    assert_eq!(researcher["display_name"], json!("Researcher"));
    assert_eq!(researcher["provider"], json!("beta"));
    assert_eq!(researcher["model"], json!("beta-1"));
    assert_eq!(researcher["reasoning_effort"], json!("xhigh"));
    assert_eq!(researcher["permission_policy"], json!("read_only"));
    assert_eq!(researcher["system_prompt"], json!("Gather things"));
    assert_eq!(researcher["inherited_from"], json!("thread"));

    let deleted = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.delete.researcher".into(),
                payload: Some(json!({})),
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(deleted.ok);
    assert_eq!(deleted.message.as_deref(), Some("Role deleted."));
    let deleted_toast = deleted.toast.expect("delete toast");
    assert_eq!(deleted_toast.tone, "success");
    assert_eq!(deleted_toast.message, "Role deleted.");
    let deleted_nodes = deleted.nodes.expect("deleted nodes");
    assert!(find_node(&deleted_nodes, "agent-team-role-researcher").is_none());
    assert!(
        bridge_impl
            .roles()
            .iter()
            .all(|role| role["role_id"] != json!("researcher"))
    );

    let canceled = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.role.create_cancel".into(),
                payload: None,
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                scope: Some("thread".into()),
            },
        )
        .await
        .unwrap();
    assert!(canceled.ok);
    assert!(canceled.close_dialog);

    // Settings updates persist and hot-restart the sidecar with new effective values.
    let settings = service
        .update_settings(key, json!({ "auto_feedback_to_lead": false }))
        .await
        .unwrap();
    assert_eq!(settings.values["auto_feedback_to_lead"], json!(false));
    let after_settings = service
        .render_panel(
            key,
            "agent-team-overview",
            PluginPanelRenderRequest::default(),
        )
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
        .render_panel(
            key,
            "agent-team-overview",
            PluginPanelRenderRequest::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(disabled_render.category(), "invalid_state");
    let enabled = service.enable(key).await.unwrap();
    assert_eq!(enabled.plugin.unwrap().status, PluginStatus::Active);
    assert!(service.is_plugin_active(key));
    assert!(
        service
            .render_panel(
                key,
                "agent-team-overview",
                PluginPanelRenderRequest::default()
            )
            .await
            .is_ok()
    );

    service.uninstall(key, false).await.unwrap();
    assert!(!service.is_plugin_active(key));
    let listed = service.list_plugins().await.unwrap();
    let agent_team = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == key)
        .unwrap();
    assert!(!agent_team.installed);
    assert_eq!(agent_team.status, PluginStatus::Available);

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
    eprintln!("measurement: agent-team_sidecar_panel_render_ms={render_ms}");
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
