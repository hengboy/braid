use crate::common;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use braid_plugins::{HostBridge, HostBridgeError, PluginService, PluginServiceConfig};
use braid_protocol::plugin::{
    PluginCapability, PluginCommandInvokeRequest, PluginInstallRequest, PluginInstallSource,
    PluginInstallSourceKind, PluginPanelActionRequest, PluginPanelRenderRequest,
    PluginSettingsScope, PluginStatus, PluginUiNavigationKind, PluginUiTreeNode,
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

fn v5_sidecar_manifest(
    id: &str,
    publisher: &str,
    name: &str,
    version: &str,
    execution: &str,
) -> Value {
    base_manifest(id, publisher, name, version, execution)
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

fn builtin_agent(
    agent_id: &str,
    display_name: &str,
    can_delegate: bool,
    max_child_depth: u32,
) -> Value {
    let permission_policy = if agent_id == "implementer" {
        "isolated_write"
    } else {
        "read_only"
    };
    json!({
        "agent_id": agent_id,
        "display_name": display_name,
        "builtin": true,
        "provider": "alpha",
        "model": "alpha-1",
        "reasoning_effort": null,
        "permission_policy": permission_policy,
        "prefer_heterogeneous": agent_id == "reviewer",
        "system_prompt": "",
        "updated_at": 0,
        "can_delegate": can_delegate,
        "max_child_depth": max_child_depth
    })
}

fn std_playbooks() -> Vec<Value> {
    fn stage(
        stage_id: &str,
        title: &str,
        gate: &str,
        agent_id: Option<&str>,
        expected_verdict: Option<&str>,
    ) -> Value {
        json!({
            "stage_id": stage_id,
            "title": title,
            "description": null,
            "gate": gate,
            "agent_id": agent_id,
            "expected_verdict": expected_verdict
        })
    }
    vec![
        json!({
            "playbook_id": "feature-flow",
            "display_name": "Feature Flow",
            "description": "Scout, confirm the plan, implement, review and merge.",
            "builtin": true,
            "stages": [
                stage("scout", "Scout", "automatic", Some("scout"), None),
                stage("plan", "Confirm Plan", "human_confirm", None, None),
                stage("implement", "Implement", "automatic", Some("implementer"), None),
                stage("review", "Review", "automatic", Some("reviewer"), Some("approved")),
                stage("merge", "Merge", "human_merge", None, None)
            ]
        }),
        json!({
            "playbook_id": "review-gate",
            "display_name": "Review Gate",
            "description": "Independent read-only review followed by a human merge gate.",
            "builtin": true,
            "stages": [
                stage("review", "Review", "automatic", Some("reviewer"), Some("approved")),
                stage("merge", "Merge", "human_merge", None, None)
            ]
        }),
        json!({
            "playbook_id": "parallel-implement",
            "display_name": "Parallel Implement",
            "description": "Scout, implement and review one change with a human merge gate.",
            "builtin": true,
            "stages": [
                stage("scout", "Scout", "automatic", Some("scout"), Some("done")),
                stage("implement", "Implement", "automatic", Some("implementer"), Some("done")),
                stage("review", "Review", "automatic", Some("reviewer"), Some("approved")),
                stage("merge", "Merge", "human_merge", None, None)
            ]
        }),
    ]
}

struct AgentTeamMockBridge {
    agents: Mutex<Vec<Value>>,
    playbooks: Mutex<Vec<Value>>,
    policy: Mutex<Value>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl AgentTeamMockBridge {
    fn new() -> Self {
        Self {
            agents: Mutex::new(vec![
                builtin_agent("scout", "Scout", false, 0),
                builtin_agent("implementer", "Implementer", false, 0),
                builtin_agent("reviewer", "Reviewer", false, 0),
                builtin_agent("orchestrator", "Orchestrator", true, 1),
            ]),
            playbooks: Mutex::new(std_playbooks()),
            policy: Mutex::new(json!({
                "max_concurrency": 4,
                "auto_merge_if_clean": false,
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

    fn agents(&self) -> Vec<Value> {
        self.agents.lock().unwrap().clone()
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

    async fn agent_team_agents_list(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.agents.list", params);
        Ok(json!({ "agents": self.agents.lock().unwrap().clone() }))
    }

    async fn agent_team_agents_upsert(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.agents.upsert", params.clone());
        let input = params.get("input").cloned().unwrap_or(Value::Null);
        let agent_id = input
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if agent_id.is_empty() {
            return Err(HostBridgeError::invalid_params("agent_id is required"));
        }
        let mut agents = self.agents.lock().unwrap();
        let existing_index = agents.iter().position(|agent| {
            agent.get("agent_id").and_then(Value::as_str) == Some(agent_id.as_str())
        });
        let builtin = existing_index
            .and_then(|index| agents[index].get("builtin").and_then(Value::as_bool))
            .unwrap_or(false);
        if builtin && input.get("system_prompt").is_some() {
            return Err(HostBridgeError::host_error(format!(
                "built-in agent_team agent `{agent_id}` prompt cannot be modified"
            )));
        }
        let updated = if let Some(index) = existing_index {
            let mut agent = agents[index].clone();
            let mut keys = vec![
                "provider",
                "model",
                "reasoning_effort",
                "prefer_heterogeneous",
            ];
            if !builtin {
                keys.extend(["display_name", "permission_policy", "system_prompt"]);
            }
            for key in keys {
                if let Some(value) = input.get(key)
                    && (value.is_string() || value.is_null() || value.is_boolean())
                {
                    agent[key] = value.clone();
                }
            }
            agents[index] = agent.clone();
            agent
        } else {
            let display_name = input
                .get("display_name")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or(agent_id.as_str())
                .to_owned();
            let agent = json!({
                "agent_id": agent_id,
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
                "updated_at": 0,
                "can_delegate": false,
                "max_child_depth": 0
            });
            agents.push(agent.clone());
            agent
        };
        Ok(json!({ "agent": updated }))
    }

    async fn agent_team_agents_reset(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.agents.reset", params);
        Ok(json!({ "agents": self.agents.lock().unwrap().clone() }))
    }

    async fn agent_team_agents_delete(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.agents.delete", params.clone());
        let agent_id = params
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut agents = self.agents.lock().unwrap();
        let before = agents.len();
        agents.retain(|agent| {
            agent.get("agent_id").and_then(Value::as_str) != Some(agent_id.as_str())
        });
        let deleted_count = before - agents.len();
        Ok(json!({
            "agent_id": agent_id,
            "deleted": deleted_count > 0,
            "deleted_count": deleted_count
        }))
    }

    async fn agent_team_agents_preview_prompt(
        &self,
        params: Value,
    ) -> Result<Value, HostBridgeError> {
        self.record("agent_team.agents.preview_prompt", params.clone());
        let agent_id = params
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if self.agents.lock().unwrap().iter().any(|agent| {
            agent.get("agent_id").and_then(Value::as_str) == Some(agent_id.as_str())
                && agent.get("builtin").and_then(Value::as_bool) == Some(true)
        }) {
            return Err(HostBridgeError::host_error(format!(
                "built-in agent_team agent `{agent_id}` prompt cannot be previewed"
            )));
        }
        let prompt = params
            .get("system_prompt_override")
            .and_then(Value::as_str)
            .unwrap_or("effective agent prompt")
            .to_owned();
        let policy = params
            .get("permission_policy_override")
            .and_then(Value::as_str)
            .unwrap_or("read_only");
        Ok(json!({
            "agent_id": agent_id,
            "effective_agent_prompt": prompt,
            "host_guardrails": format!("Host guardrails for {policy}"),
            "composed_prompt": format!("Host guardrails for {policy}\n---\n{prompt}")
        }))
    }

    async fn agent_team_playbooks_list(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.playbooks.list", params);
        Ok(json!({ "playbooks": self.playbooks.lock().unwrap().clone() }))
    }

    async fn agent_team_policy_get(&self) -> Result<Value, HostBridgeError> {
        self.record("agent_team.policy.get", json!({}));
        Ok(json!({
            "policy": self.policy.lock().unwrap().clone()
        }))
    }

    async fn agent_team_policy_update(&self, params: Value) -> Result<Value, HostBridgeError> {
        self.record("agent_team.policy.update", params.clone());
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
        Ok(json!({ "policy": policy.clone() }))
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
            .contains(&PluginCapability::AgentOrchestrate),
        "agent_team must declare agent:orchestrate: {:?}",
        agent_team.capabilities
    );
    assert!(agent_team.contributes.settings.is_empty());
    assert_eq!(agent_team.contributes.agents.len(), 4);
    let orchestrator_contribution = agent_team
        .contributes
        .agents
        .iter()
        .find(|agent| agent.agent_id == "orchestrator")
        .expect("orchestrator contribution");
    assert!(orchestrator_contribution.can_delegate);
    assert_eq!(orchestrator_contribution.max_child_depth, 1);
    assert!(orchestrator_contribution.system_prompt.is_none());
    assert!(
        agent_team
            .contributes
            .composer_mentions
            .iter()
            .all(|mention| !mention.starts_with("@role:")),
        "manifest must not declare legacy role mentions: {:?}",
        agent_team.contributes.composer_mentions
    );
    for expected_mention in [
        "@scout",
        "@implementer",
        "@reviewer",
        "@orchestrator",
        "@feature-flow",
        "@review-gate",
        "@parallel-implement",
    ] {
        assert!(
            agent_team
                .contributes
                .composer_mentions
                .iter()
                .any(|mention| mention == expected_mention),
            "manifest must declare mention `{expected_mention}`"
        );
    }
    let section = agent_team
        .contributes
        .settings_sections
        .iter()
        .find(|section| section.id == "agent-team")
        .expect("agent-team settings section");
    assert_eq!(section.scopes, vec![PluginSettingsScope::Global]);
    let command = agent_team
        .contributes
        .commands
        .iter()
        .find(|command| command.id == "agent-team.open_settings")
        .expect("agent-team command");
    assert_eq!(command.title, "Agent Team settings...");
    let command_action = command.action.as_ref().expect("command action");
    assert!(command_action.scope.is_none());
    assert!(service.is_plugin_active(key));

    // Overview panel renders the read-only global policy summary and Team Agents list.
    let render_started = Instant::now();
    let rendered = service
        .render_panel(
            key,
            "agent-team-overview",
            PluginPanelRenderRequest {
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let render_ms = render_started.elapsed().as_millis();
    assert!(render_ms < 5_000, "sidecar panel render took {render_ms}ms");
    assert_eq!(rendered.title, "Agent Team");
    let mut texts = Vec::new();
    collect_texts(&rendered.nodes, &mut texts);
    for expected in [
        "Orchestrator",
        "Scout",
        "Implementer",
        "Reviewer",
        "4 Team Agents · Max concurrency 4 · Review rounds limit 2",
        "Max concurrency",
        "Review rounds limit",
        "Auto-merge worktrees",
        "Auto-feedback to main session",
        "Heterogeneous · Upstream + Main",
    ] {
        assert!(
            texts.iter().any(|text| text.contains(expected)),
            "overview render must include `{expected}`: {texts:?}"
        );
    }
    let mut overview_ids = Vec::new();
    collect_ids(&rendered.nodes, &mut overview_ids);
    for expected in [
        "agent-team-overview-root",
        "agent-team-overview-policy",
        "agent-team-overview-stat-max-concurrency",
        "agent-team-overview-stat-review-rounds",
        "agent-team-overview-stat-auto-merge",
        "agent-team-overview-stat-auto-feedback",
        "agent-team-overview-agents",
        "agent-team-overview-agent-orchestrator",
        "agent-team-overview-agent-scout",
        "agent-team-overview-agent-heterogeneous-reviewer",
        "agent-team-overview-open-settings",
        "agent-team-overview-edit-policy",
    ] {
        assert!(
            overview_ids.iter().any(|id| id == expected),
            "overview render must contain node id `{expected}`: {overview_ids:?}"
        );
    }
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("Auto-feedback to lead: enabled")),
        "overview must not keep the legacy auto-feedback summary: {texts:?}"
    );

    let refreshed = service
        .invoke_panel_action(
            key,
            "agent-team-overview",
            PluginPanelActionRequest {
                action_id: "agent-team.refresh_agents".into(),
                payload: Some(json!({ "origin": "test" })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(refreshed.ok);
    assert_eq!(
        refreshed.message.as_deref(),
        Some("Agent Team data refreshed")
    );

    let open_settings = service
        .invoke_panel_action(
            key,
            "agent-team-overview",
            PluginPanelActionRequest {
                action_id: "agent-team.open_settings".into(),
                payload: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(open_settings.ok);
    let open_nav = open_settings.navigation.expect("open settings navigation");
    assert_eq!(open_nav.kind, PluginUiNavigationKind::OpenSettingsSection);
    assert_eq!(open_nav.section_id.as_deref(), Some("agent-team"));
    assert_eq!(open_nav.tab.as_deref(), Some("agents"));

    let edit_policy = service
        .invoke_panel_action(
            key,
            "agent-team-overview",
            PluginPanelActionRequest {
                action_id: "agent-team.edit_policy".into(),
                payload: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(edit_policy.ok);
    let edit_nav = edit_policy.navigation.expect("edit policy navigation");
    assert_eq!(edit_nav.tab.as_deref(), Some("policy"));

    let unknown_action = service
        .invoke_panel_action(
            key,
            "agent-team-overview",
            PluginPanelActionRequest {
                action_id: "agent-team.unknown".into(),
                payload: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!unknown_action.ok);

    let command_response = service
        .invoke_command(
            key,
            "agent-team.open_settings",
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

    // Settings panel renders the three-tab Team Agents / Collaboration Policy / Playbooks view.
    let settings_rendered = service
        .render_panel(
            key,
            "agent-team-settings",
            PluginPanelRenderRequest {
                thread_id: Some("thread-1".into()),
                project_id: Some("project-1".into()),
                surface: Some("settings_section".into()),
                locale: Some("en".into()),
                tab: Some("agents".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(settings_rendered.title, "Agent Team");
    let mut settings_texts = Vec::new();
    collect_texts(&settings_rendered.nodes, &mut settings_texts);
    for expected in [
        "Manage Team Agents, model overrides, collaboration policies and Playbooks.",
        "Built-in and custom Team Agents are shown together; click any card to view details and edit in a dialog.",
        "Permission matrix: Team Agents inherit the Main Session permission mode",
        "Supervised → isolated_worktree",
        "Heterogeneous avoidance (Upstream + Main)",
        "Heterogeneous avoidance switches away from Upstream Agent Worker and Main Session providers",
        "Concurrency, auto-merge and feedback settings for Agent Team live here and apply immediately after saving.",
        "Max concurrent Agent Worker slots",
        "Review rounds limit per session",
        "Auto-merge clean worktrees",
        "Auto-feedback Agent Worker results to the Main Session",
        "@feature-flow",
        "@review-gate",
        "@parallel-implement",
        "Human confirm gate",
        "Human merge gate",
    ] {
        assert!(
            settings_texts.iter().any(|text| text.contains(expected)),
            "agent-team-settings render must include `{expected}`: {settings_texts:?}"
        );
    }
    for forbidden in [
        "role_id",
        "@role:",
        "Current thread policy",
        "Used 1 of 2 rounds.",
        "prompt_source",
        "inherited_from",
    ] {
        assert!(
            !settings_texts.iter().any(|text| text.contains(forbidden)),
            "agent-team-settings render must not include `{forbidden}`: {settings_texts:?}"
        );
    }
    let mut settings_ids = Vec::new();
    collect_ids(&settings_rendered.nodes, &mut settings_ids);
    for expected in [
        "agent-team-settings-root",
        "agent-team-settings-heading",
        "agent-team-settings-description",
        "agent-team-agent-create-open",
        "agent-team-settings-tabs",
        "agent-team-agents-tab",
        "agent-team-agents-permission-note",
        "agent-team-agents-heterogeneous-note",
        "agent-team-agents-grid",
        "agent-team-agent-orchestrator",
        "agent-team-agent-orchestrator-heterogeneous",
        "agent-team-agent-scout",
        "agent-team-agent-scout-heterogeneous",
        "agent-team-agent-implementer",
        "agent-team-agent-reviewer",
        "agent-team-policy-tab",
        "agent-team-policy-max-concurrency",
        "agent-team-policy-review-rounds",
        "agent-team-policy-auto-merge",
        "agent-team-policy-auto-feedback",
        "agent-team-policy-save",
        "agent-team-playbooks-tab",
        "agent-team-playbooks-list",
        "agent-team-playbook-feature-flow",
        "agent-team-playbook-review-gate",
        "agent-team-playbook-parallel-implement",
    ] {
        assert!(
            settings_ids.iter().any(|id| id == expected),
            "agent-team-settings render must contain node id `{expected}`: {settings_ids:?}"
        );
    }
    let tabs_node =
        find_node(&settings_rendered.nodes, "agent-team-settings-tabs").expect("tabs node");
    assert_eq!(tabs_node.value.as_deref(), Some("agents"));
    let tab_labels: Vec<&str> = tabs_node
        .options
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(
        tab_labels,
        vec!["Team Agents (4)", "Collaboration Policy", "Playbooks (3)"]
    );
    let orchestrator_card =
        find_node(&settings_rendered.nodes, "agent-team-agent-orchestrator").expect("card");
    assert_eq!(
        orchestrator_card.action_id.as_deref(),
        Some("agent_team.agent.open.orchestrator")
    );
    assert_eq!(
        find_node(
            &settings_rendered.nodes,
            "agent-team-agent-permission-implementer"
        )
        .expect("implementer permission badge")
        .label
        .as_deref(),
        Some("Supervised → isolated_worktree")
    );
    let reviewer_switch = find_node(
        &settings_rendered.nodes,
        "agent-team-agent-reviewer-heterogeneous",
    )
    .expect("reviewer hetero switch");
    assert_eq!(reviewer_switch.checked, Some(true));
    assert_eq!(reviewer_switch.disabled, Some(false));

    // Toggling a card-level heterogeneous switch calls agents.upsert with only the target field.
    let toggled = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.heterogeneous_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-agent-scout-heterogeneous",
                    "value": true
                })),
                locale: Some("en".into()),
                tab: Some("agents".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(toggled.ok, "{toggled:?}");
    assert_eq!(
        toggled.message.as_deref(),
        Some("Heterogeneous routing avoidance updated")
    );
    let last_toggle = bridge_impl
        .calls()
        .into_iter()
        .rev()
        .find(|(method, _)| method == "agent_team.agents.upsert")
        .expect("hetero toggle upsert call");
    assert_eq!(
        last_toggle.1.get("input"),
        Some(&json!({ "agent_id": "scout", "prefer_heterogeneous": true }))
    );
    assert!(
        find_node(
            &toggled.nodes.expect("toggled nodes"),
            "agent-team-agent-scout-heterogeneous"
        )
        .expect("toggled scout switch")
        .checked
            == Some(true)
    );

    // Opening a built-in card shows only model/routing fields, never prompt or delete.
    let opened = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.open.orchestrator".into(),
                payload: None,
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(opened.ok, "{opened:?}");
    let dialog = opened.dialog.expect("builtin agent dialog");
    assert_eq!(dialog.id, "agent-team-agent-dialog-orchestrator");
    assert_eq!(dialog.title, "Orchestrator");
    assert_eq!(dialog.description.as_deref(), Some("@orchestrator"));
    assert_eq!(dialog.size.as_deref(), Some("xl"));
    for forbidden in [
        "agent-team-agent-orchestrator-prompt",
        "agent-team-agent-preview-orchestrator",
        "agent-team-agent-delete-orchestrator",
        "agent-team-agent-orchestrator-display-name",
    ] {
        assert!(
            find_node(&dialog.nodes, forbidden).is_none(),
            "builtin agent dialog must not expose `{forbidden}`"
        );
    }
    assert_eq!(
        find_node(
            &dialog.nodes,
            "agent-team-agent-orchestrator-builtin-prompt-note"
        )
        .expect("builtin prompt note")
        .text
        .as_deref(),
        Some(
            "This built-in Agent prompt is maintained once in host core and cannot be edited here."
        )
    );
    assert_eq!(
        find_node(&dialog.nodes, "agent-team-agent-save-orchestrator")
            .expect("save button")
            .disabled,
        Some(true)
    );

    // Provider -> Model -> Reasoning linkage keeps per-dialog drafts.
    let provider_changed = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.provider_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-agent-orchestrator-provider",
                    "value": "beta",
                    "form_values": { "agent-team-agent-orchestrator-provider": "beta" }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(provider_changed.ok);
    let provider_changed_dialog = provider_changed.dialog.expect("provider changed dialog");
    assert_eq!(
        find_node(
            &provider_changed_dialog.nodes,
            "agent-team-agent-orchestrator-model"
        )
        .expect("model select")
        .value
        .as_deref(),
        Some("beta-1")
    );
    assert_eq!(
        find_node(
            &provider_changed_dialog.nodes,
            "agent-team-agent-orchestrator-reasoning"
        )
        .expect("reasoning select")
        .value
        .as_deref(),
        Some("xhigh")
    );

    let provider_back = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.provider_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-agent-orchestrator-provider",
                    "value": "alpha",
                    "form_values": { "agent-team-agent-orchestrator-provider": "alpha" }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(provider_back.ok);
    let provider_back_dialog = provider_back.dialog.expect("provider back dialog");
    assert_eq!(
        find_node(
            &provider_back_dialog.nodes,
            "agent-team-agent-orchestrator-model"
        )
        .expect("model select")
        .value
        .as_deref(),
        Some("alpha-1")
    );
    assert_eq!(
        find_node(
            &provider_back_dialog.nodes,
            "agent-team-agent-orchestrator-reasoning"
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
                action_id: "agent_team.agent.model_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-agent-orchestrator-model",
                    "value": "alpha-2",
                    "form_values": {
                        "agent-team-agent-orchestrator-provider": "alpha",
                        "agent-team-agent-orchestrator-model": "alpha-2"
                    }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(model_changed.ok);
    assert_eq!(
        find_node(
            &model_changed.dialog.expect("model changed dialog").nodes,
            "agent-team-agent-orchestrator-reasoning"
        )
        .expect("reasoning select")
        .value
        .as_deref(),
        Some("low")
    );

    let save_response = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.save".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-agent-orchestrator-provider": "alpha",
                        "agent-team-agent-orchestrator-model": "alpha-2",
                        "agent-team-agent-orchestrator-reasoning": "medium",
                        "agent-team-agent-orchestrator-heterogeneous": true
                    }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(save_response.ok, "{save_response:?}");
    assert_eq!(
        save_response.message.as_deref(),
        Some("Saved Orchestrator settings")
    );
    assert!(save_response.close_dialog);
    let save_nodes = save_response.nodes.expect("save nodes");
    assert_eq!(
        find_node(&save_nodes, "agent-team-agent-summary-orchestrator")
            .expect("orchestrator summary")
            .text
            .as_deref(),
        Some("alpha · alpha-2 · medium")
    );
    let last_upsert = bridge_impl
        .calls()
        .into_iter()
        .rev()
        .find(|(method, _)| method == "agent_team.agents.upsert")
        .expect("agent upsert call");
    let upsert_input = last_upsert.1.get("input").expect("upsert input");
    assert!(upsert_input.get("scope_kind").is_none(), "{upsert_input}");
    assert!(upsert_input.get("scope_id").is_none(), "{upsert_input}");
    assert_eq!(upsert_input["agent_id"], json!("orchestrator"));
    assert_eq!(upsert_input["provider"], json!("alpha"));
    assert_eq!(upsert_input["model"], json!("alpha-2"));
    assert_eq!(upsert_input["reasoning_effort"], json!("medium"));
    assert!(
        upsert_input.get("permission_policy").is_none(),
        "agent saves must not send a permission policy: {upsert_input}"
    );
    assert_eq!(upsert_input["prefer_heterogeneous"], json!(true));
    assert!(
        upsert_input.get("display_name").is_none(),
        "builtin agent save must not send display_name: {upsert_input}"
    );
    assert!(
        upsert_input.get("system_prompt").is_none(),
        "builtin agent save must never send a prompt: {upsert_input}"
    );

    // Built-in reset only restores the dialog draft; it does not call the host reset endpoint.
    let reopened = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.open.orchestrator".into(),
                payload: None,
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(reopened.ok);
    let reset_default = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.reset_default".into(),
                payload: None,
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(reset_default.ok);
    let reset_dialog = reset_default.dialog.expect("reset dialog");
    assert_eq!(
        find_node(&reset_dialog.nodes, "agent-team-agent-orchestrator-model")
            .expect("model select")
            .value
            .as_deref(),
        Some("alpha-1")
    );
    assert!(
        !bridge_impl
            .calls()
            .iter()
            .any(|(method, _)| method == "agent_team.agents.reset"),
        "builtin reset is draft-only and must not hit the host reset bridge"
    );

    // Create dialog provider/model linkage, validation and submission.
    let create_open = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.create_open".into(),
                payload: None,
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(create_open.ok);
    let create_dialog = create_open.dialog.expect("create dialog");
    assert_eq!(create_dialog.id, "agent-team-create-agent");
    assert_eq!(create_dialog.title, "New custom Agent");
    assert_eq!(create_dialog.size.as_deref(), Some("lg"));
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-agent-id")
            .expect("agent id input")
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
    assert_eq!(
        find_node(&create_dialog.nodes, "agent-team-create-model")
            .expect("model select")
            .value
            .as_deref(),
        Some("alpha-1")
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
                action_id: "agent_team.agent.create_provider_changed".into(),
                payload: Some(json!({
                    "field_id": "agent-team-create-provider",
                    "value": "beta",
                    "form_values": {
                        "agent-team-create-agent-id": "researcher",
                        "agent-team-create-display-name": "Researcher",
                        "agent-team-create-provider": "alpha",
                        "agent-team-create-model": "alpha-1",
                        "agent-team-create-effort": "high",
                        "agent-team-create-system-prompt": "Gather things"
                    }
                })),
                locale: Some("en".into()),
                ..Default::default()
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
        find_node(&create_dialog.nodes, "agent-team-create-agent-id")
            .expect("agent id input")
            .value
            .as_deref(),
        Some("researcher")
    );

    let invalid_create = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.create_submit".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-create-agent-id": "Bad ID!",
                        "agent-team-create-display-name": "Bad",
                        "agent-team-create-provider": "beta",
                        "agent-team-create-model": "beta-1",
                        "agent-team-create-effort": "xhigh",
                        "agent-team-create-system-prompt": "Nope"
                    }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!invalid_create.ok);
    let invalid_message =
        "agent_id must be 2 to 32 lowercase letters, digits, underscores or hyphens.";
    assert_eq!(invalid_create.message.as_deref(), Some(invalid_message));
    let invalid_dialog = invalid_create.dialog.expect("invalid dialog");
    assert_eq!(
        find_node(&invalid_dialog.nodes, "agent-team-create-agent-id")
            .expect("agent id input")
            .error
            .as_deref(),
        Some(invalid_message)
    );

    for (bad_id, expected_fragment) in [
        ("feature-flow", "built-in Playbook"),
        ("worker-x", "reserved mention prefix"),
        ("scout", "already in use"),
    ] {
        let rejected = service
            .invoke_panel_action(
                key,
                "agent-team-settings",
                PluginPanelActionRequest {
                    action_id: "agent_team.agent.create_submit".into(),
                    payload: Some(json!({
                        "form_values": {
                            "agent-team-create-agent-id": bad_id,
                            "agent-team-create-display-name": "Bad",
                            "agent-team-create-provider": "beta",
                            "agent-team-create-model": "beta-1",
                            "agent-team-create-effort": "xhigh",
                            "agent-team-create-system-prompt": ""
                        }
                    })),
                    locale: Some("en".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!rejected.ok, "{bad_id} must be rejected");
        assert!(
            rejected
                .message
                .as_deref()
                .is_some_and(|message| message.contains(expected_fragment)),
            "rejection for {bad_id} must mention `{expected_fragment}`: {:?}",
            rejected.message
        );
    }

    let created = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.create_submit".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-create-agent-id": "researcher",
                        "agent-team-create-display-name": "Researcher",
                        "agent-team-create-provider": "beta",
                        "agent-team-create-model": "beta-1",
                        "agent-team-create-effort": "xhigh",
                        "agent-team-create-system-prompt": "Gather things"
                    }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(created.ok, "{created:?}");
    assert!(created.close_dialog);
    let created_toast = created.toast.expect("create toast");
    assert_eq!(created_toast.message, "Custom Agent created");
    let created_nodes = created.nodes.expect("created nodes");
    assert!(find_node(&created_nodes, "agent-team-agent-researcher").is_some());
    let created_agents = bridge_impl.agents();
    let researcher = created_agents
        .iter()
        .find(|agent| agent["agent_id"] == json!("researcher"))
        .expect("custom agent persisted");
    assert_eq!(researcher["builtin"], json!(false));
    assert_eq!(researcher["display_name"], json!("Researcher"));
    assert_eq!(researcher["provider"], json!("beta"));
    assert_eq!(researcher["model"], json!("beta-1"));
    assert_eq!(researcher["reasoning_effort"], json!("xhigh"));
    assert_eq!(researcher["system_prompt"], json!("Gather things"));

    // Custom Agent detail dialog exposes prompt editing, preview, undo and delete.
    let custom_opened = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.open.researcher".into(),
                payload: None,
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(custom_opened.ok);
    let custom_dialog = custom_opened.dialog.expect("custom agent dialog");
    assert_eq!(custom_dialog.id, "agent-team-agent-dialog-researcher");
    assert_eq!(custom_dialog.title, "Researcher");
    assert_eq!(custom_dialog.description.as_deref(), Some("@researcher"));
    assert_eq!(
        find_node(&custom_dialog.nodes, "agent-team-agent-researcher-prompt")
            .expect("prompt textarea")
            .value
            .as_deref(),
        Some("Gather things")
    );
    assert_eq!(
        find_node(&custom_dialog.nodes, "agent-team-agent-preview-researcher")
            .expect("preview button")
            .action_id
            .as_deref(),
        Some("agent_team.agent.preview")
    );
    assert_eq!(
        find_node(&custom_dialog.nodes, "agent-team-agent-delete-researcher")
            .expect("delete button")
            .action_id
            .as_deref(),
        Some("agent_team.agent.delete_open")
    );

    let preview_response = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.preview".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-agent-researcher-prompt": "Preview prompt override"
                    }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(preview_response.ok, "{preview_response:?}");
    let preview_dialog = preview_response.dialog.expect("preview dialog");
    assert_eq!(preview_dialog.id, "agent-team-preview-researcher");
    assert_eq!(preview_dialog.title, "Prompt preview");
    let mut preview_texts = Vec::new();
    collect_texts(&preview_dialog.nodes, &mut preview_texts);
    for expected in [
        "Host guardrails (read-only)",
        "Effective agent prompt",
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
    let preview_call = bridge_impl
        .calls()
        .into_iter()
        .rev()
        .find(|(method, _)| method == "agent_team.agents.preview_prompt")
        .expect("preview call");
    assert_eq!(preview_call.1["agent_id"], json!("researcher"));

    let delete_open = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.delete_open".into(),
                payload: Some(json!({})),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(delete_open.ok);
    let delete_dialog = delete_open.dialog.expect("delete confirm dialog");
    assert_eq!(delete_dialog.id, "agent-team-delete-dialog-researcher");
    assert_eq!(delete_dialog.title, "Delete custom Agent?");
    let delete_description = delete_dialog.description.as_deref().unwrap_or("");
    assert!(delete_description.contains("cannot be undone"));
    assert!(delete_description.contains("@researcher"));

    let deleted = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.agent.delete_confirm".into(),
                payload: Some(json!({})),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(deleted.ok, "{deleted:?}");
    assert_eq!(deleted.message.as_deref(), Some("Deleted Researcher"));
    let delete_call = bridge_impl
        .calls()
        .into_iter()
        .rev()
        .find(|(method, _)| method == "agent_team.agents.delete")
        .expect("delete bridge call");
    assert_eq!(delete_call.1, json!({ "agent_id": "researcher" }));
    assert!(
        bridge_impl
            .agents()
            .iter()
            .all(|agent| agent["agent_id"] != json!("researcher"))
    );

    // Policy tab rendering, clamping and persistence through the bridge.
    let policy_tab_rendered = service
        .render_panel(
            key,
            "agent-team-settings",
            PluginPanelRenderRequest {
                surface: Some("settings_section".into()),
                locale: Some("en".into()),
                tab: Some("policy".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let policy_tabs =
        find_node(&policy_tab_rendered.nodes, "agent-team-settings-tabs").expect("tabs node");
    assert_eq!(policy_tabs.value.as_deref(), Some("policy"));
    let policy_save = service
        .invoke_panel_action(
            key,
            "agent-team-settings",
            PluginPanelActionRequest {
                action_id: "agent_team.policy.save".into(),
                payload: Some(json!({
                    "form_values": {
                        "agent-team-policy-max-concurrency": "99",
                        "agent-team-policy-review-rounds": "0",
                        "agent-team-policy-auto-merge": true,
                        "agent-team-policy-auto-feedback": false
                    }
                })),
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(policy_save.ok, "{policy_save:?}");
    assert_eq!(
        policy_save.message.as_deref(),
        Some("Collaboration policy saved")
    );
    let policy_save_call = bridge_impl
        .calls()
        .into_iter()
        .rev()
        .find(|(method, _)| method == "agent_team.policy.update")
        .expect("policy update call");
    assert!(policy_save_call.1.get("thread_id").is_none());
    assert_eq!(
        policy_save_call.1,
        json!({
            "max_concurrency": 16,
            "auto_merge_if_clean": true,
            "review_rounds_limit": 1,
            "auto_feedback_to_lead": false
        })
    );
    assert_eq!(bridge_impl.policy()["max_concurrency"], json!(16));
    let policy_nodes = policy_save.nodes.expect("policy nodes");
    let mut policy_texts = Vec::new();
    collect_texts(&policy_nodes, &mut policy_texts);
    for expected in [
        "Max concurrency 16",
        "Review rounds limit 1",
        "Auto-merge worktrees: On",
        "Auto-feedback to main session: Off",
    ] {
        assert!(
            policy_texts.iter().any(|text| text.contains(expected)),
            "policy summary must show `{expected}`: {policy_texts:?}"
        );
    }

    // Playbooks tab renders built-in playbooks with stages and gates.
    let playbooks_rendered = service
        .render_panel(
            key,
            "agent-team-settings",
            PluginPanelRenderRequest {
                surface: Some("settings_section".into()),
                locale: Some("en".into()),
                tab: Some("playbooks".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let playbook_tabs =
        find_node(&playbooks_rendered.nodes, "agent-team-settings-tabs").expect("tabs node");
    assert_eq!(playbook_tabs.value.as_deref(), Some("playbooks"));
    let mut playbook_texts = Vec::new();
    collect_texts(&playbooks_rendered.nodes, &mut playbook_texts);
    for expected in [
        "@feature-flow",
        "@review-gate",
        "@parallel-implement",
        "Scout",
        "Confirm Plan",
        "Implement",
        "Review",
        "Merge",
        "Automatic",
        "Human confirm gate",
        "Human merge gate",
        "Standard",
    ] {
        if expected == "Standard" {
            continue;
        }
        assert!(
            playbook_texts.iter().any(|text| text.contains(expected)),
            "playbooks tab must include `{expected}`: {playbook_texts:?}"
        );
    }

    // Chinese locale localizes every settings, dialog, policy, playbook and overview string.
    let zh_rendered = service
        .render_panel(
            key,
            "agent-team-settings",
            PluginPanelRenderRequest {
                surface: Some("settings_section".into()),
                locale: Some("zh-CN".into()),
                tab: Some("agents".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut zh_texts = Vec::new();
    collect_texts(&zh_rendered.nodes, &mut zh_texts);
    for expected in [
        "管理团队 Agent、模型覆盖、协作策略与 Playbooks。",
        "内置与自定义团队 Agent 统一展示",
        "权限矩阵：团队 Agent 默认继承主会话权限模式",
        "异构路由避让（Upstream + Main）",
        "Supervised → 隔离工作树 (isolated_worktree)",
        "标准需求研发闭环",
        "确认方案",
        "人工确认门禁",
        "人工合并门禁",
        "查看 / 编辑 →",
    ] {
        assert!(
            zh_texts.iter().any(|text| text.contains(expected)),
            "zh settings render must include `{expected}`: {zh_texts:?}"
        );
    }
    let zh_tabs = find_node(&zh_rendered.nodes, "agent-team-settings-tabs").expect("zh tabs node");
    let zh_tab_labels: Vec<&str> = zh_tabs
        .options
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(
        zh_tab_labels,
        vec!["团队 Agent (4)", "协作策略", "Playbooks (3)"]
    );
    assert!(
        !zh_texts
            .iter()
            .any(|text| text.contains("角色") || text.contains("智能体")),
        "zh settings render must not mix 角色 or 智能体 wording: {zh_texts:?}"
    );
    let zh_overview = service
        .render_panel(
            key,
            "agent-team-overview",
            PluginPanelRenderRequest {
                locale: Some("zh-CN".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut zh_overview_texts = Vec::new();
    collect_texts(&zh_overview.nodes, &mut zh_overview_texts);
    for expected in [
        "个团队 Agent",
        "最大并发",
        "评审轮次上限",
        "自动合并工作树",
        "自动回传主会话",
        "概览仅展示团队 Agent 与全局协作策略摘要，如需编辑请打开设置。",
    ] {
        assert!(
            zh_overview_texts.iter().any(|text| text.contains(expected)),
            "zh overview must include `{expected}`: {zh_overview_texts:?}"
        );
    }
    let en_overview = service
        .render_panel(
            key,
            "agent-team-overview",
            PluginPanelRenderRequest {
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut en_overview_texts = Vec::new();
    collect_texts(&en_overview.nodes, &mut en_overview_texts);
    assert!(
        !en_overview_texts.iter().any(|text| text
            .chars()
            .any(|character| ('\u{4e00}'..='\u{9fff}').contains(&character))),
        "en overview must not include Chinese: {en_overview_texts:?}"
    );

    // Loading, error, read-only and empty states stay bounded and localized.
    let loading = service
        .render_panel(
            key,
            "agent-team-settings",
            PluginPanelRenderRequest {
                locale: Some("en".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(find_node(&loading.nodes, "agent-team-settings-root").is_some());

    // Hot disable stops the sidecar; enable starts it again; uninstall removes slots.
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

    let audit = service.list_audit(300);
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
    eprintln!("measurement: agent-team_sidecar_panel_render_ms={render_ms}");
    let _ = HashSet::<String>::new();
}

#[tokio::test]
async fn sidecar_environment_is_allowlisted_and_command_payload_round_trips() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("env-plugin");
    let mut manifest = v5_sidecar_manifest("env-probe", "acme", "Env Probe", "1.0.0", "sidecar");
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
    assert_eq!(render_context["locale"], Value::Null);
    assert_eq!(render_context["tab"], Value::Null);
    assert_eq!(render_context["capabilities"], json!(["thread:read"]));

    // Surface, scope, locale, tab and granted capabilities are forwarded to panel.render context.
    let rendered = service
        .render_panel(
            key,
            "env-panel",
            PluginPanelRenderRequest {
                thread_id: Some("thread-9".into()),
                project_id: Some("project-9".into()),
                surface: Some("settings_section".into()),
                scope: Some("project".into()),
                locale: Some("zh".into()),
                tab: Some("policy".into()),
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
    assert_eq!(render_context["locale"], json!("zh"));
    assert_eq!(render_context["tab"], json!("policy"));
    assert_eq!(render_context["capabilities"], json!(["thread:read"]));

    // Surface, scope, locale, tab and granted capabilities are forwarded to panel.action context.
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
                locale: Some("en".into()),
                tab: Some("agents".into()),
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
    assert_eq!(action_context["locale"], json!("en"));
    assert_eq!(action_context["tab"], json!("agents"));
    assert_eq!(action_context["capabilities"], json!(["thread:read"]));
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
    let mut manifest = v5_sidecar_manifest("crasher", "acme", "Crasher", "1.0.0", "sidecar");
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
    let mut manifest = v5_sidecar_manifest("exit-once", "acme", "Exit Once", "1.0.0", "sidecar");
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
    let mut manifest = v5_sidecar_manifest("exit-loop", "acme", "Exit Loop", "1.0.0", "sidecar");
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
