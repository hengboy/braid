//! End-to-end coverage for the plugin marketplace HTTP surface, hot-plug agent-team gating
//! and orchestrator MCP token scoping.

use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use braid_adapters::acp::browser_mcp::{BrowserMcpBinding, BrowserMcpProvider};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, PortError, ProviderRegistry, WorktreeCheckout,
    WorktreeFinishOutcome, WorktreeFinishRequest, WorktreeMergeOutcome, WorktreeMergeRequest,
    WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_plugins::{PluginCatalogSourceConfig, hash_plugin_tree, host_version};
use braid_protocol::agent_team::{AgentTeamPermissionPolicy, AgentTeamTaskPacket};
use braid_protocol::domain::{InteractionMode, PermissionMode, ServerEvent};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    AgentTeamAgentListParams, AgentTeamWorkerSpawnParams, AgentTeamWorkerSpawnResult,
    AgentTeamWorkerSpawnTarget, Command, CommandEnvelope, CommandStatus, EventEnvelope,
    ThreadCreateParams,
};
use braid_server::assembly::{
    PluginServiceGate, build_plugin_service_with_bridge, plugin_host_bridge,
};
use braid_server::mcp::BrowserGateway;
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::broadcast;
use tower::ServiceExt;

const DEVICE_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const AGENT_TEAM_KEY: &str = "braid.agent-team";

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = ProcessCommand::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Braid Test")
        .env("GIT_AUTHOR_EMAIL", "braid@example.test")
        .env("GIT_COMMITTER_NAME", "Braid Test")
        .env("GIT_COMMITTER_EMAIL", "braid@example.test")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap_or_else(|error| panic!("cannot run git {}: {error}", args.join(" ")));
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

struct CatalogFixture {
    root: PathBuf,
    url: String,
    git_ref: String,
}

impl CatalogFixture {
    fn new(root: &Path) -> Self {
        std::fs::create_dir_all(root).expect("fixture repo dir");
        git(root, &["init", "-q"]);
        git(root, &["checkout", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "braid@example.test"]);
        git(root, &["config", "user.name", "Braid Test"]);
        Self {
            root: root.to_path_buf(),
            url: root.to_string_lossy().into_owned(),
            git_ref: "main".to_owned(),
        }
    }

    fn commit(&self, message: &str) -> String {
        git(&self.root, &["add", "-A"]);
        git(&self.root, &["commit", "-q", "-m", message]);
        git(&self.root, &["rev-parse", "HEAD"])
    }

    fn release_entry(
        &self,
        relative: &str,
        version: &str,
        commit: &str,
        execution: &str,
        capabilities: &[&str],
    ) -> Value {
        let root = self.root.join(relative);
        let content_hash = hash_plugin_tree(&root).expect("fixture content hash");
        json!({
            "version": version,
            "contentHash": content_hash,
            "commit": commit,
            "execution": execution,
            "minimumBraid": "0.1.0",
            "capabilities": capabilities,
        })
    }

    fn catalog_entry(
        &self,
        id: &str,
        name: &str,
        description: &str,
        categories: &[&str],
        relative: &str,
        releases: Vec<Value>,
    ) -> Value {
        json!({
            "id": id,
            "name": name,
            "description": description,
            "categories": categories,
            "official": true,
            "source": {
                "kind": "git",
                "url": self.url,
                "ref": self.git_ref,
                "path": relative,
            },
            "releases": releases,
        })
    }

    fn write_catalog(&self, plugins: Vec<Value>) -> String {
        let catalog = json!({
            "schema": "braid-catalog",
            "catalogVersion": 1,
            "name": "Synthetic Marketplace Fixture",
            "owner": "braid",
            "plugins": plugins,
        });
        std::fs::write(
            self.root.join("braid-catalog.json"),
            serde_json::to_string_pretty(&catalog).expect("catalog JSON"),
        )
        .expect("catalog written");
        self.commit("publish catalog")
    }
}

fn write_fixture_plugin(root: &Path, manifest: &Value, files: &[(&str, &str)]) {
    std::fs::create_dir_all(root).expect("package dir");
    std::fs::write(
        root.join("braid-plugin.json"),
        serde_json::to_string_pretty(manifest).expect("manifest JSON"),
    )
    .expect("manifest written");
    std::fs::write(root.join("README.md"), "# Fixture plugin\n").expect("readme written");
    for (relative, content) in files {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture file parent");
        }
        std::fs::write(path, content).expect("fixture file written");
    }
}

fn agent_team_manifest() -> Value {
    json!({
        "schema": "braid-plugin",
        "id": "agent-team",
        "publisher": "braid",
        "name": "Agent Team",
        "version": "1.0.0",
        "description": "Synthetic Agent Team marketplace fixture",
        "execution": "sandboxed-ui",
        "engines": { "braid": format!(">={}", host_version()) },
        "capabilities": ["settings:own", "storage:own"],
        "contributes": {
            "panels": [
                {
                    "id": "agent-team-overview",
                    "title": "Agent Team",
                    "ui": "components",
                    "entry": "ui/panel.json"
                },
                {
                    "id": "agent-team-settings",
                    "title": "Agent Team",
                    "ui": "components",
                    "entry": "ui/settings.json"
                }
            ],
            "settings": [],
            "settingsSections": [{
                "id": "agent-team",
                "title": "Agent Team",
                "description": "Manage Team Agents and collaboration policies.",
                "mode": "panel",
                "panelId": "agent-team-settings",
                "scopes": ["global"]
            }],
            "composerMentions": [],
            "commands": [{
                "id": "agent-team.open_settings",
                "title": "Agent Team settings...",
                "surfaces": ["palette", "session_context"],
                "action": {
                    "kind": "open_settings_section",
                    "sectionId": "agent-team"
                }
            }],
            "mcpServers": []
        }
    })
}

fn workspace_notes_manifest() -> Value {
    json!({
        "schema": "braid-plugin",
        "id": "workspace-notes",
        "publisher": "braid",
        "name": "Workspace Notes",
        "version": "1.0.0",
        "description": "Synthetic sandboxed workspace notes fixture",
        "execution": "sandboxed-ui",
        "engines": { "braid": format!(">={}", host_version()) },
        "capabilities": ["settings:own", "storage:own"],
        "contributes": {
            "panels": [{
                "id": "notes-board",
                "title": "Workspace Notes",
                "ui": "components",
                "entry": "ui/panel.json"
            }],
            "settings": [{
                "key": "note_title",
                "title": "Default note title",
                "description": "Heading shown at the top of the workspace notes panel.",
                "type": "string",
                "default": "Workspace Notes"
            }],
            "settingsSections": [{
                "id": "workspace-notes",
                "title": "Workspace Notes",
                "mode": "hybrid",
                "panelId": "notes-board",
                "settingKeys": ["note_title"]
            }],
            "composerMentions": [],
            "commands": [],
            "mcpServers": []
        }
    })
}

fn quick_prompts_manifest() -> Value {
    json!({
        "schema": "braid-plugin",
        "id": "quick-prompts",
        "publisher": "braid",
        "name": "Quick Prompts",
        "version": "1.0.0",
        "description": "Synthetic declarative prompt presets fixture",
        "execution": "declarative",
        "engines": { "braid": format!(">={}", host_version()) },
        "capabilities": ["settings:own"],
        "contributes": {
            "panels": [],
            "settings": [{
                "key": "default_tone",
                "title": "Default prompt tone",
                "type": "string",
                "default": "concise",
                "enum": ["concise", "detailed"]
            }],
            "settingsSections": [{
                "id": "quick-prompts",
                "title": "Quick Prompts",
                "mode": "form"
            }],
            "composerMentions": [],
            "commands": [{
                "id": "quick-prompts.explain",
                "title": "Quick Prompt: Explain"
            }],
            "mcpServers": []
        }
    })
}

fn create_catalog_fixture(root: &Path) -> CatalogFixture {
    let fixture = CatalogFixture::new(root);
    let overview_panel = json!({
        "title": "Agent Team",
        "nodes": [{
            "kind": "stack",
            "id": "agent-team-overview-root",
            "children": [{
                "kind": "callout",
                "id": "agent-team-overview-note",
                "tone": "info",
                "text": "Synthetic Agent Team overview",
                "children": []
            }]
        }]
    });
    let settings_panel = json!({
        "title": "Agent Team",
        "nodes": [{
            "kind": "stack",
            "id": "agent-team-settings-root",
            "children": [{
                "kind": "text",
                "id": "agent-team-settings-note",
                "text": "Synthetic Agent Team settings",
                "children": []
            }]
        }]
    });
    let notes_panel = json!({
        "kind": "stack",
        "id": "workspace-notes-root",
        "label": "Workspace Notes",
        "children": [{
            "kind": "callout",
            "id": "workspace-notes-intro",
            "tone": "info",
            "text": "Synthetic workspace notes",
            "children": []
        }]
    });
    write_fixture_plugin(
        &fixture.root.join("plugins/agent-team"),
        &agent_team_manifest(),
        &[
            (
                "ui/panel.json",
                &serde_json::to_string_pretty(&overview_panel).unwrap(),
            ),
            (
                "ui/settings.json",
                &serde_json::to_string_pretty(&settings_panel).unwrap(),
            ),
        ],
    );
    write_fixture_plugin(
        &fixture.root.join("plugins/workspace-notes"),
        &workspace_notes_manifest(),
        &[(
            "ui/panel.json",
            &serde_json::to_string_pretty(&notes_panel).unwrap(),
        )],
    );
    write_fixture_plugin(
        &fixture.root.join("plugins/quick-prompts"),
        &quick_prompts_manifest(),
        &[],
    );
    let plugin_commit = fixture.commit("add official fixture plugins");
    let entries = vec![
        fixture.catalog_entry(
            "braid.agent-team",
            "Agent Team",
            "Synthetic Agent Team marketplace fixture",
            &["agent-team", "agents"],
            "plugins/agent-team",
            vec![fixture.release_entry(
                "plugins/agent-team",
                "1.0.0",
                &plugin_commit,
                "sandboxed-ui",
                &["settings:own", "storage:own"],
            )],
        ),
        fixture.catalog_entry(
            "braid.workspace-notes",
            "Workspace Notes",
            "Synthetic workspace notes fixture",
            &["notes", "ui"],
            "plugins/workspace-notes",
            vec![fixture.release_entry(
                "plugins/workspace-notes",
                "1.0.0",
                &plugin_commit,
                "sandboxed-ui",
                &["settings:own", "storage:own"],
            )],
        ),
        fixture.catalog_entry(
            "braid.quick-prompts",
            "Quick Prompts",
            "Synthetic declarative prompt presets fixture",
            &["prompts"],
            "plugins/quick-prompts",
            vec![fixture.release_entry(
                "plugins/quick-prompts",
                "1.0.0",
                &plugin_commit,
                "declarative",
                &["settings:own"],
            )],
        ),
    ];
    fixture.write_catalog(entries);
    fixture
}

struct FakeGit;

#[async_trait]
impl GitWorkspacePort for FakeGit {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError> {
        Err(PortError::new(
            ErrorCode::Internal,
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

struct Rig {
    _dir: TempDir,
    catalog: CatalogFixture,
    data_dir: PathBuf,
    storage: Storage,
    state: Arc<ServerState>,
    runtime: RuntimeHandle,
    gateway: Arc<BrowserGateway>,
    router: Router,
    thread_id: String,
    project_id: String,
    provider: Arc<MockProvider>,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let storage = Storage::open(StorageConfig {
            data_dir: data_dir.clone(),
            read_timeout: Duration::from_secs(5),
            receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
        })
        .await
        .expect("storage opens");
        let blobs = BlobStore::new(data_dir.join("blobs"));
        let provider = Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()));
        let providers: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let catalog = create_catalog_fixture(&dir.path().join("catalog-repo"));
        let bridge_slots = plugin_host_bridge(storage.clone(), None);
        let bridge: Arc<dyn braid_plugins::HostBridge> = bridge_slots.bridge.clone();
        let plugins = build_plugin_service_with_bridge(
            &data_dir,
            Some(PluginCatalogSourceConfig {
                url: catalog.url.clone(),
                git_ref: catalog.git_ref.clone(),
            }),
            bridge,
        )
        .await
        .expect("plugin service boots");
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
                plugin_gate: Arc::new(PluginServiceGate::new(plugins.clone())),
                ..RuntimeConfig::default()
            },
            ports.clone(),
        )
        .await
        .expect("runtime spawns");
        let _ = bridge_slots.runtime.set(runtime.clone());
        let _ = bridge_slots.providers.set(Arc::clone(&providers));
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).expect("project root");
        let project = storage
            .create_project("Plugin Marketplace", root.to_str().expect("utf8"), "main")
            .await
            .expect("project created");
        let created = runtime
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id.clone(),
                    title: "Plugin Parent".to_owned(),
                    provider: "alpha".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            ))
            .await
            .expect("thread create");
        assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
        let thread_id = created.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let tokens = TokenService::with_memory_token(storage.clone(), DEVICE_TOKEN);
        let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
        let identity = HostIdentity::load_or_create(&data_dir.join("host.json")).expect("identity");
        let state = ServerState::with_collaborators(
            storage.clone(),
            tokens,
            pairing,
            blobs,
            runtime.clone(),
            providers,
            identity,
            ServerConfig::loopback(),
            ServerCollaborators {
                data_dir: data_dir.clone(),
                ports,
                plugin_service: Some(plugins.clone()),
                ..ServerCollaborators::default()
            },
        );
        let gateway = BrowserGateway::new(&state);
        state.install_browser_gateway(gateway.clone());
        let router = build_router(state.clone());
        Self {
            _dir: dir,
            catalog,
            data_dir,
            storage,
            state,
            runtime,
            gateway,
            router,
            thread_id,
            project_id: project.project_id,
            provider,
        }
    }

    async fn http(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {DEVICE_TOKEN}"));
        let body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(builder.body(body).expect("request"))
            .await
            .expect("router responds");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("response body");
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()))
        };
        (status, value)
    }

    async fn issue_mcp_token(&self, binding: BrowserMcpBinding) -> String {
        let access = self
            .gateway
            .issue_access(&binding)
            .await
            .expect("browser access issued");
        access.token
    }
}

async fn mcp(rig: &Rig, token: &str, body: Value) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    serde_json::from_slice(&bytes).expect("JSON response")
}

async fn tool_names(rig: &Rig, token: &str) -> Vec<String> {
    let body = mcp(
        rig,
        token,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    )
    .await;
    body["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect()
}

async fn call_tool(rig: &Rig, token: &str, name: &str, arguments: Value) -> Value {
    let body = mcp(
        rig,
        token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }),
    )
    .await;
    assert!(body.get("error").is_none(), "unexpected rpc error: {body}");
    body["result"].clone()
}

fn result_text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..1000 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

async fn recv_plugins_changed(rx: &mut broadcast::Receiver<EventEnvelope>) -> (u64, String) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            Ok(Ok(envelope)) => {
                if let ServerEvent::PluginsChanged { revision, reason } = envelope.event {
                    return (revision, reason);
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => break,
            Err(_) => continue,
        }
    }
    panic!("expected a PluginsChanged event");
}

fn main_token_binding(rig: &Rig, turn_id: &str) -> BrowserMcpBinding {
    BrowserMcpBinding {
        provider: "alpha".to_owned(),
        actor: "agent".to_owned(),
        thread_id: Some(rig.thread_id.clone()),
        turn_id: Some(turn_id.to_owned()),
        project_id: Some(rig.project_id.clone()),
        subagent_id: None,
        restricted_browser_only: false,
        session_ids: Vec::new(),
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
    }
}

fn declarative_plugin_manifest(id: &str, version: &str, capabilities: Value) -> Value {
    json!({
        "schema": "braid-plugin",
        "id": id,
        "publisher": "acme",
        "name": format!("Plugin {id}"),
        "version": version,
        "description": "Declarative lifecycle fixture",
        "execution": "declarative",
        "engines": { "braid": format!(">={}", host_version()) },
        "capabilities": capabilities,
        "contributes": {
            "panels": [],
            "settings": [
                {
                    "key": "prefix",
                    "title": "Prompt prefix",
                    "description": "Prefix added to prompts",
                    "type": "string",
                    "default": "hi",
                    "enum": []
                }
            ],
            "composerMentions": [],
            "commands": [
                { "id": format!("{id}.run"), "title": "Run" }
            ],
            "mcpServers": []
        }
    })
}

fn write_plugin_package(root: &Path, manifest: &Value) {
    std::fs::create_dir_all(root).expect("package dir");
    std::fs::write(
        root.join("braid-plugin.json"),
        serde_json::to_string_pretty(manifest).expect("manifest JSON"),
    )
    .expect("manifest written");
    std::fs::write(root.join("README.md"), "# Test plugin\n").expect("readme written");
}

#[tokio::test]
async fn marketplace_api_lists_validates_installs_panels_updates_and_uninstalls() {
    let rig = Rig::new().await;

    let (status, listed) = rig.http("GET", "/api/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let initial_revision = listed["revision"].as_u64().expect("revision");
    assert!(initial_revision >= 1);
    assert_eq!(listed["catalog_sources"].as_array().map(Vec::len), Some(1));
    let plugins = listed["plugins"].as_array().expect("plugins");
    let agent_team = plugins
        .iter()
        .find(|plugin| plugin["qualified_key"] == json!(AGENT_TEAM_KEY))
        .expect("agent-team listed");
    assert_eq!(agent_team["status"], json!("active"));
    assert_eq!(agent_team["installed"], json!(true));
    assert!(plugins.iter().any(
        |plugin| plugin["qualified_key"] == json!("braid.workspace-notes")
            && plugin["status"] == json!("available")
            && plugin["installed"] == json!(false)
    ));
    assert!(
        plugins
            .iter()
            .any(|plugin| plugin["qualified_key"] == json!("braid.quick-prompts"))
    );

    // Valid official package.
    let valid_report = rig
        .http(
            "POST",
            "/api/plugins/validate",
            Some(json!({
                "path": rig
                    .catalog
                    .root
                    .join("plugins")
                    .join("workspace-notes")
                    .to_string_lossy()
            })),
        )
        .await;
    assert_eq!(valid_report.0, StatusCode::OK, "{}", valid_report.1);
    assert_eq!(valid_report.1["valid"], json!(true), "{}", valid_report.1);
    assert!(
        !valid_report.1["checks"]
            .as_array()
            .expect("checks")
            .is_empty()
    );

    // Invalid temporary package is still a 200 with itemized failures.
    let invalid_dir = rig._dir.path().join("invalid-package");
    std::fs::create_dir_all(&invalid_dir).expect("invalid dir");
    std::fs::write(
        invalid_dir.join("braid-plugin.json"),
        json!({
            "schema": "braid-plugin",
            "id": "broken",
            "publisher": "acme",
            "name": "Broken",
            "version": "1.0.0",
            "execution": "data",
            "engines": { "braid": ">=0.1.0" },
            "main": "bin/x.mjs",
            "capabilities": [],
            "contributes": {
                "panels": [], "settings": [], "composerMentions": [],
                "commands": [], "mcpServers": []
            }
        })
        .to_string(),
    )
    .expect("invalid manifest written");
    let invalid_report = rig
        .http(
            "POST",
            "/api/plugins/validate",
            Some(json!({ "path": invalid_dir.to_string_lossy() })),
        )
        .await;
    assert_eq!(invalid_report.0, StatusCode::OK, "{}", invalid_report.1);
    assert_eq!(
        invalid_report.1["valid"],
        json!(false),
        "{}",
        invalid_report.1
    );
    let failed_checks = invalid_report.1["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .filter(|check| check["passed"] == json!(false))
        .count();
    assert!(failed_checks > 0, "{}", invalid_report.1);

    // Install workspace-notes from the catalog and exercise settings and panels.
    let (status, installed) = rig
        .http(
            "POST",
            "/api/plugins/install",
            Some(json!({
                "source": { "kind": "catalog", "location": "braid.workspace-notes" },
                "approve_access_growth": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(
        installed["plugin"]["status"],
        json!("active"),
        "{installed}"
    );

    let (status, settings) = rig
        .http("GET", "/api/plugins/braid.workspace-notes/settings", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(
        settings["values"]["note_title"],
        json!("Workspace Notes"),
        "{settings}"
    );
    let (status, updated_settings) = rig
        .http(
            "PUT",
            "/api/plugins/braid.workspace-notes/settings",
            Some(json!({ "values": { "note_title": "My Notes" } })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated_settings}");
    assert_eq!(
        updated_settings["values"]["note_title"],
        json!("My Notes"),
        "{updated_settings}"
    );

    let (status, rendered) = rig
        .http(
            "POST",
            "/api/plugins/braid.workspace-notes/panels/notes-board/render",
            Some(json!({ "thread_id": rig.thread_id })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rendered}");
    assert_eq!(rendered["title"], json!("Workspace Notes"), "{rendered}");
    assert_eq!(
        rendered["nodes"][0]["id"],
        json!("workspace-notes-root"),
        "{rendered}"
    );
    let (status, acted) = rig
        .http(
            "POST",
            "/api/plugins/braid.workspace-notes/panels/notes-board/action",
            Some(json!({
                "action_id": "workspace-notes.refresh",
                "payload": { "draft": "hello" },
                "thread_id": rig.thread_id
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{acted}");
    assert_eq!(acted["ok"], json!(true), "{acted}");

    // Agent Team sidecar panel renders and acts through its running sidecar.
    let (status, agent_team_panel) = rig
        .http(
            "POST",
            "/api/plugins/braid.agent-team/panels/agent-team-overview/render",
            Some(json!({
                "thread_id": rig.thread_id,
                "project_id": rig.project_id
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{agent_team_panel}");
    assert_eq!(
        agent_team_panel["title"],
        json!("Agent Team"),
        "{agent_team_panel}"
    );
    assert!(
        !agent_team_panel["nodes"]
            .as_array()
            .expect("nodes")
            .is_empty()
    );
    let (status, agent_team_acted) = rig
        .http(
            "POST",
            "/api/plugins/braid.agent-team/panels/agent-team-overview/action",
            Some(json!({
                "action_id": "agent-team.refresh_agents",
                "thread_id": rig.thread_id
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{agent_team_acted}");
    assert_eq!(agent_team_acted["ok"], json!(true), "{agent_team_acted}");

    // Audit includes the lifecycle entries recorded so far.
    let (status, audit) = rig.http("GET", "/api/plugins/audit?limit=50", None).await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let entries = audit["entries"].as_array().expect("entries");
    assert!(
        entries.iter().any(
            |entry| entry["plugin_key"] == json!("braid.workspace-notes")
                && entry["action"] == json!("install")
                && entry["outcome"] == json!("ok")
        ),
        "{audit}"
    );
    assert!(
        entries.iter().any(
            |entry| entry["plugin_key"] == json!("braid.workspace-notes")
                && entry["action"] == json!("settings_update")
        ),
        "{audit}"
    );

    // Access growth requires explicit approval before update, then rollback restores the old version.
    let growth_source = rig._dir.path().join("growth-source");
    write_plugin_package(
        &growth_source,
        &declarative_plugin_manifest("growth", "1.0.0", json!(["settings:own"])),
    );
    let (status, installed_growth) = rig
        .http(
            "POST",
            "/api/plugins/install",
            Some(json!({
                "source": {
                    "kind": "local-path",
                    "location": growth_source.to_string_lossy()
                },
                "approve_access_growth": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{installed_growth}");
    let growth_key = "acme.growth";
    assert_eq!(installed_growth["plugin"]["version"], json!("1.0.0"));
    assert_eq!(installed_growth["plugin"]["status"], json!("active"));

    write_plugin_package(
        &growth_source,
        &declarative_plugin_manifest(
            "growth",
            "1.1.0",
            json!(["settings:own", "notifications:show"]),
        ),
    );
    let (status, blocked) = rig
        .http(
            "POST",
            &format!("/api/plugins/{growth_key}/update"),
            Some(json!({ "approve_access_growth": false })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{blocked}");
    assert!(
        blocked["message"]
            .as_str()
            .unwrap_or_default()
            .contains("access_growth"),
        "{blocked}"
    );
    let (status, approved) = rig
        .http(
            "POST",
            &format!("/api/plugins/{growth_key}/update"),
            Some(json!({ "approve_access_growth": true })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["plugin"]["version"], json!("1.1.0"), "{approved}");
    let (status, rolled) = rig
        .http("POST", &format!("/api/plugins/{growth_key}/rollback"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{rolled}");
    assert_eq!(rolled["plugin"]["version"], json!("1.0.0"), "{rolled}");

    // Enable and disable toggle hot state.
    let (status, disabled) = rig
        .http("POST", "/api/plugins/braid.workspace-notes/disable", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    assert_eq!(disabled["plugin"]["status"], json!("disabled"));
    let (status, enabled) = rig
        .http("POST", "/api/plugins/braid.workspace-notes/enable", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{enabled}");
    assert_eq!(enabled["plugin"]["status"], json!("active"));

    // Uninstall preserves plugin data unless purge_data=true removes it.
    let growth_data = rig.data_dir.join("plugins-data").join(growth_key);
    assert!(growth_data.is_dir(), "plugin data dir exists after install");
    std::fs::write(growth_data.join("storage.json"), "{\"note\":\"keep\"}\n")
        .expect("storage fixture");
    let (status, invalid_purge) = rig
        .http(
            "DELETE",
            &format!("/api/plugins/{growth_key}?purge_data=maybe"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_purge}");
    let (status, uninstalled) = rig
        .http(
            "DELETE",
            &format!("/api/plugins/{growth_key}?purge_data=false"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{uninstalled}");
    assert!(
        growth_data.is_dir(),
        "uninstall without purge must preserve plugin data"
    );

    let (status, reinstalled) = rig
        .http(
            "POST",
            "/api/plugins/install",
            Some(json!({
                "source": {
                    "kind": "local-path",
                    "location": growth_source.to_string_lossy()
                },
                "approve_access_growth": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{reinstalled}");
    assert!(growth_data.is_dir());
    let (status, purged) = rig
        .http(
            "DELETE",
            &format!("/api/plugins/{growth_key}?purge_data=true"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{purged}");
    assert!(
        !growth_data.exists(),
        "uninstall with purge_data=true must remove plugin data"
    );

    // Unknown plugin errors map to 404 while an invalid state maps to 409.
    let (status, missing) = rig
        .http("POST", "/api/plugins/missing.plugin/enable", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["code"], json!("not_found"), "{missing}");
    let (status, invalid_limit) = rig.http("GET", "/api/plugins/audit?limit=bad", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_limit}");
}

#[tokio::test]
async fn disabling_agent_team_hot_gates_rpc_http_and_mcp_then_restores() {
    let rig = Rig::new().await;
    let (status, listed) = rig.http("GET", "/api/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let initial_revision = listed["revision"].as_u64().expect("revision");

    let mut events = rig.state.runtime.events();
    let controller_token = rig
        .issue_mcp_token(main_token_binding(&rig, "turn-main"))
        .await;
    assert!(
        tool_names(&rig, &controller_token)
            .await
            .iter()
            .any(|name| name == "agent_team_list_agents"),
        "active plugin must list agent_team tools"
    );

    let (status, disabled) = rig
        .http(
            "POST",
            &format!("/api/plugins/{AGENT_TEAM_KEY}/disable"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    let disabled_revision = disabled["revision"].as_u64().expect("revision");
    assert!(disabled_revision > initial_revision);
    let (revision, reason) = recv_plugins_changed(&mut events).await;
    assert_eq!(reason, "disable");
    assert!(revision > initial_revision);

    let rpc = rig
        .runtime
        .submit(envelope(
            "agent-team-agent-list-disabled",
            Command::AgentTeamAgentList(AgentTeamAgentListParams::default()),
        ))
        .await
        .expect("rpc answered");
    assert_eq!(rpc.status, CommandStatus::Rejected, "{rpc:?}");
    assert!(
        rpc.error
            .as_ref()
            .map(|error| error.message.contains("plugin_disabled"))
            .unwrap_or(false),
        "{rpc:?}"
    );

    let (status, roles_body) = rig.http("GET", "/api/agent_team/agents", None).await;
    assert!(!status.is_success(), "{roles_body}");
    assert!(
        roles_body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("plugin_disabled"),
        "{roles_body}"
    );

    let names = tool_names(&rig, &controller_token).await;
    assert!(
        !names.iter().any(|name| name.starts_with("agent_team_")),
        "disabled plugin must hide every agent_team tool: {names:?}"
    );
    let denied = call_tool(&rig, &controller_token, "agent_team_list_agents", json!({})).await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(result_text(&denied).contains("plugin_disabled"), "{denied}");

    let (status, enabled) = rig
        .http(
            "POST",
            &format!("/api/plugins/{AGENT_TEAM_KEY}/enable"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{enabled}");
    let enabled_revision = enabled["revision"].as_u64().expect("revision");
    assert!(enabled_revision > disabled_revision);
    let (revision, reason) = recv_plugins_changed(&mut events).await;
    assert_eq!(reason, "enable");
    assert!(revision >= enabled_revision);

    let rpc = rig
        .runtime
        .submit(envelope(
            "agent-team-agent-list-enabled",
            Command::AgentTeamAgentList(AgentTeamAgentListParams::default()),
        ))
        .await
        .expect("rpc answered");
    assert_eq!(rpc.status, CommandStatus::Accepted, "{rpc:?}");

    let (status, roles_body) = rig.http("GET", "/api/agent_team/agents", None).await;
    assert_eq!(status, StatusCode::OK, "{roles_body}");
    assert!(
        roles_body["agents"]
            .as_array()
            .is_some_and(|roles| !roles.is_empty())
    );

    let names = tool_names(&rig, &controller_token).await;
    assert!(
        names.iter().any(|name| name == "agent_team_list_agents"),
        "re-enabled plugin must restore agent_team tool listing: {names:?}"
    );
    let listed = call_tool(&rig, &controller_token, "agent_team_list_agents", json!({})).await;
    assert_eq!(listed["isError"], json!(false), "{listed}");

    rig.runtime.shutdown().await;
}

fn orchestrator_target() -> AgentTeamWorkerSpawnTarget {
    AgentTeamWorkerSpawnTarget {
        agent_id: Some("orchestrator".to_owned()),
        provider: Some("alpha".to_owned()),
        model: Some("model-a".to_owned()),
        reasoning_effort: None,
        permission_policy: Some(AgentTeamPermissionPolicy::ReadOnly),
        isolation_mode: None,
        title: Some("Root orchestrator".to_owned()),
        auto_feedback: None,
        task_packet: AgentTeamTaskPacket {
            goal: "coordinate child work".to_owned(),
            read_scope: vec!["crates/braid-server".to_owned()],
            expected_verdict: Some("done".to_owned()),
            ..Default::default()
        },
    }
}

fn scout_target(goal: &str) -> AgentTeamWorkerSpawnTarget {
    AgentTeamWorkerSpawnTarget {
        agent_id: Some("scout".to_owned()),
        provider: Some("alpha".to_owned()),
        model: Some("model-a".to_owned()),
        reasoning_effort: None,
        permission_policy: Some(AgentTeamPermissionPolicy::ReadOnly),
        isolation_mode: None,
        title: None,
        auto_feedback: None,
        task_packet: AgentTeamTaskPacket {
            goal: goal.to_owned(),
            ..Default::default()
        },
    }
}

async fn spawn_run(
    rig: &Rig,
    command_id: &str,
    target: AgentTeamWorkerSpawnTarget,
) -> braid_protocol::agent_team::AgentTeamWorkerSummary {
    let response = rig
        .runtime
        .submit(envelope(
            command_id,
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: rig.thread_id.clone(),
                parent_turn_id: None,
                trigger_source: braid_protocol::agent_team::AgentTeamTriggerSource::LeadMcp,
                permission_mode: None,
                targets: vec![target],
            }),
        ))
        .await
        .expect("spawn answered");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let mut result: AgentTeamWorkerSpawnResult =
        serde_json::from_value(response.data).expect("spawn result");
    result.workers.remove(0)
}

async fn wait_run_running(rig: &Rig, worker_id: &str) {
    let running = wait_until(|| {
        let storage = rig.storage.clone();
        let worker_id = worker_id.to_owned();
        async move {
            storage
                .get_agent_team_worker(&worker_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|worker| {
                    worker.status == braid_protocol::agent_team::AgentTeamWorkerStatus::Running
                })
        }
    })
    .await;
    assert!(running, "agent_team worker {worker_id} must become running");
}

#[tokio::test]
async fn orchestrator_mcp_token_scopes_agent_team_tools_to_its_child_subtree() {
    let rig = Rig::new().await;
    let held = || MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    };

    // Root orchestrator run held active.
    rig.provider.queue_turn(held());
    let root = spawn_run(&rig, "spawn-root-orchestrator", orchestrator_target()).await;
    assert_eq!(root.depth, 0);
    assert!(root.parent_worker_id.is_none());
    wait_run_running(&rig, &root.worker_id).await;

    let orchestrator_token = rig
        .issue_mcp_token(BrowserMcpBinding {
            provider: "alpha".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(rig.thread_id.clone()),
            turn_id: Some(format!("turn-{}", root.worker_id)),
            project_id: Some(rig.project_id.clone()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: false,
            agent_team_run_id: Some(root.worker_id.clone()),
            agent_team_depth: 0,
            agent_team_can_delegate: true,
            agent_team_max_child_depth: 1,
        })
        .await;

    let names = tool_names(&rig, &orchestrator_token).await;
    for expected in [
        "agent_team_list_agents",
        "agent_team_spawn",
        "agent_team_wait",
        "agent_team_status",
        "agent_team_steer",
        "agent_team_cancel",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "orchestrator must list {expected}: {names:?}"
        );
    }
    assert!(
        !names.iter().any(|name| name == "agent_team_merge_worktree"),
        "orchestrator must not list agent_team_merge_worktree: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "background_task_notify"),
        "orchestrator must not list background_task_notify: {names:?}"
    );

    let merge = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_merge_worktree",
        json!({ "worker_id": root.worker_id }),
    )
    .await;
    assert_eq!(merge["isError"], json!(true), "{merge}");
    assert!(result_text(&merge).contains("policy_denied"), "{merge}");
    let notify = call_tool(
        &rig,
        &orchestrator_token,
        "background_task_notify",
        json!({}),
    )
    .await;
    assert_eq!(notify["isError"], json!(true), "{notify}");
    assert!(result_text(&notify).contains("policy_denied"), "{notify}");

    // Delegated direct child.
    rig.provider.queue_turn(held());
    let spawned = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "agent_id": "scout",
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "goal": "child work"
            }]
        }),
    )
    .await;
    assert_eq!(spawned["isError"], json!(false), "{spawned}");
    let child = &spawned["structuredContent"]["workers"][0];
    assert_eq!(
        child["parent_worker_id"],
        json!(root.worker_id),
        "child must point at the orchestrator run: {spawned}"
    );
    assert_eq!(child["depth"], json!(1), "{spawned}");
    let child_id = child["worker_id"].as_str().expect("child id").to_owned();
    wait_run_running(&rig, &child_id).await;

    // An outside lead root run is invisible to the orchestrator subtree.
    rig.provider.queue_turn(held());
    let outside = spawn_run(&rig, "spawn-outside-root", scout_target("outside")).await;
    assert!(outside.parent_worker_id.is_none());
    wait_run_running(&rig, &outside.worker_id).await;

    let outside_status = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_status",
        json!({ "worker_ids": [outside.worker_id.clone()] }),
    )
    .await;
    assert_eq!(outside_status["isError"], json!(true), "{outside_status}");
    assert!(
        result_text(&outside_status).contains("not_found"),
        "{outside_status}"
    );

    let scoped_status = call_tool(&rig, &orchestrator_token, "agent_team_status", json!({})).await;
    assert_eq!(scoped_status["isError"], json!(false), "{scoped_status}");
    let runs = scoped_status["structuredContent"]["workers"]
        .as_array()
        .expect("runs");
    assert_eq!(
        runs.len(),
        1,
        "only direct children belong to the subtree: {scoped_status}"
    );
    assert_eq!(runs[0]["worker_id"], json!(child_id));

    let steered = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_steer",
        json!({ "worker_id": child_id, "text": "scoped steer" }),
    )
    .await;
    assert_eq!(steered["isError"], json!(false), "{steered}");

    let cancelled = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_cancel",
        json!({ "worker_id": child_id }),
    )
    .await;
    assert_eq!(cancelled["isError"], json!(false), "{cancelled}");

    let waited = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_wait",
        json!({ "worker_ids": [child_id], "timeout_ms": 10_000 }),
    )
    .await;
    assert_eq!(waited["isError"], json!(false), "{waited}");
    assert_eq!(
        waited["structuredContent"]["workers"][0]["status"],
        json!("cancelled"),
        "{waited}"
    );

    let outside_cancel = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_cancel",
        json!({ "worker_id": outside.worker_id }),
    )
    .await;
    assert_eq!(outside_cancel["isError"], json!(true), "{outside_cancel}");
    assert!(
        result_text(&outside_cancel).contains("not_found"),
        "{outside_cancel}"
    );
    let outside_wait = call_tool(
        &rig,
        &orchestrator_token,
        "agent_team_wait",
        json!({ "worker_ids": [outside.worker_id], "timeout_ms": 500 }),
    )
    .await;
    assert_eq!(outside_wait["isError"], json!(true), "{outside_wait}");
    assert!(
        result_text(&outside_wait).contains("not_found"),
        "{outside_wait}"
    );

    // A leaf child token has no agent_team tooling at all.
    let leaf_token = rig
        .issue_mcp_token(BrowserMcpBinding {
            provider: "alpha".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(rig.thread_id.clone()),
            turn_id: Some(format!("turn-{}", child_id)),
            project_id: Some(rig.project_id.clone()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: true,
            agent_team_run_id: Some(child_id.clone()),
            agent_team_depth: 1,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 1,
        })
        .await;
    let record = rig
        .gateway
        .verify_token(&leaf_token)
        .expect("leaf token stored");
    assert_eq!(record.role, "agent_team_leaf");
    let leaf_names = tool_names(&rig, &leaf_token).await;
    assert!(
        !leaf_names
            .iter()
            .any(|name| name.starts_with("agent_team_")),
        "leaf token must not list agent_team tools: {leaf_names:?}"
    );
    let leaf_denied = call_tool(&rig, &leaf_token, "agent_team_list_agents", json!({})).await;
    assert_eq!(leaf_denied["isError"], json!(true), "{leaf_denied}");
    assert!(
        result_text(&leaf_denied).contains("policy_denied"),
        "{leaf_denied}"
    );

    rig.provider.release_start();
    rig.provider.release_cancel();
    rig.runtime.shutdown().await;
}

#[tokio::test]
async fn plugin_command_route_serves_declarative_and_sidecar_commands() {
    let rig = Rig::new().await;

    let source = rig._dir.path().join("commander-source");
    let manifest = json!({
        "schema": "braid-plugin",
        "id": "commander",
        "publisher": "acme",
        "name": "Commander",
        "version": "1.0.0",
        "execution": "declarative",
        "engines": { "braid": format!(">={}", host_version()) },
        "capabilities": [],
        "contributes": {
            "panels": [],
            "settings": [],
            "settingsSections": [{
                "id": "commander-section",
                "title": "Commander",
                "mode": "form"
            }],
            "composerMentions": [],
            "commands": [{
                "id": "commander.open",
                "title": "Open Commander",
                "description": "Jump to commander settings",
                "icon": "blocks",
                "surfaces": ["palette", "session_context"],
                "action": {
                    "kind": "open_settings_section",
                    "sectionId": "commander-section",
                    "scope": "project"
                }
            }],
            "mcpServers": []
        }
    });
    write_plugin_package(&source, &manifest);
    let (status, installed) = rig
        .http(
            "POST",
            "/api/plugins/install",
            Some(json!({
                "source": {
                    "kind": "local-path",
                    "location": source.to_string_lossy()
                },
                "approve_access_growth": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    let key = "acme.commander";
    assert_eq!(
        installed["plugin"]["status"],
        json!("active"),
        "{installed}"
    );

    // Empty body defaults to an empty invoke request and declarative navigation needs no sidecar.
    let (status, invoked) = rig
        .http(
            "POST",
            &format!("/api/plugins/{key}/commands/commander.open"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{invoked}");
    assert_eq!(invoked["ok"], json!(true), "{invoked}");
    assert_eq!(invoked["close_dialog"], json!(false), "{invoked}");
    assert!(invoked["dialog"].is_null(), "{invoked}");
    assert_eq!(
        invoked["navigation"]["kind"],
        json!("open_settings_section"),
        "{invoked}"
    );
    assert_eq!(
        invoked["navigation"]["section_id"],
        json!("commander-section"),
        "{invoked}"
    );
    assert_eq!(
        invoked["navigation"]["scope"],
        json!("project"),
        "{invoked}"
    );

    // A non-empty invoke request body is accepted for the same command.
    let (status, invoked_with_body) = rig
        .http(
            "POST",
            &format!("/api/plugins/{key}/commands/commander.open"),
            Some(json!({
                "payload": { "source": "palette" },
                "project_id": rig.project_id,
                "scope": "project"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{invoked_with_body}");
    assert_eq!(invoked_with_body["ok"], json!(true), "{invoked_with_body}");

    // Unknown command ids map to 404.
    let (status, missing) = rig
        .http(
            "POST",
            &format!("/api/plugins/{key}/commands/commander.missing"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["code"], json!("not_found"), "{missing}");

    // The command route sits behind the authenticated API subtree.
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/plugins/{key}/commands/commander.open"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .expect("request");
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // Declarative commands resolve in the host and return navigation without a sidecar round-trip.
    let (status, agent_team) = rig
        .http(
            "POST",
            &format!("/api/plugins/{AGENT_TEAM_KEY}/commands/agent-team.open_settings"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{agent_team}");
    assert_eq!(agent_team["ok"], json!(true), "{agent_team}");
    assert_eq!(agent_team["close_dialog"], json!(false), "{agent_team}");
    assert_eq!(agent_team["result"], json!(null), "{agent_team}");
    assert_eq!(
        agent_team["navigation"],
        json!({
            "kind": "open_settings_section",
            "section_id": "agent-team",
            "panel_id": null,
            "scope": null,
            "tab": null
        }),
        "{agent_team}"
    );

    rig.runtime.shutdown().await;
}

#[tokio::test]
async fn catalog_refresh_endpoint_fetches_latest_catalog_commit_and_returns_fresh_list() {
    let rig = Rig::new().await;

    let (status, initial) = rig.http("GET", "/api/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    let initial_status = &initial["catalog_status"];
    assert_eq!(initial_status["url"], json!(rig.catalog.url), "{initial}");
    assert_eq!(initial_status["git_ref"], json!("main"), "{initial}");
    assert_eq!(initial_status["cached"], json!(true), "{initial}");
    assert_eq!(initial_status["error"], json!(null), "{initial}");
    let initial_commit = initial_status["commit"]
        .as_str()
        .expect("initial catalog commit")
        .to_owned();
    assert_eq!(initial_commit.len(), 40, "{initial}");

    // Publishing a new catalog commit after review must be picked up by the refresh route.
    let catalog_path = rig.catalog.root.join("braid-catalog.json");
    let mut catalog: Value = serde_json::from_str(
        &std::fs::read_to_string(&catalog_path).expect("fixture catalog readable"),
    )
    .expect("fixture catalog JSON");
    let notes = catalog["plugins"]
        .as_array_mut()
        .expect("catalog plugins")
        .iter_mut()
        .find(|plugin| plugin["id"] == json!("braid.workspace-notes"))
        .expect("workspace-notes entry");
    notes["description"] = json!("Refreshed workspace notes description");
    std::fs::write(
        &catalog_path,
        serde_json::to_string_pretty(&catalog).expect("catalog JSON"),
    )
    .expect("updated catalog written");
    let new_commit = rig.catalog.commit("update catalog description");
    assert_ne!(new_commit, initial_commit);

    let (status, refreshed) = rig.http("POST", "/api/plugins/refresh", None).await;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_eq!(
        refreshed["catalog_status"]["commit"],
        json!(new_commit),
        "{refreshed}"
    );
    assert_eq!(refreshed["catalog_status"]["cached"], json!(true));
    assert_eq!(refreshed["catalog_status"]["error"], json!(null));
    let refreshed_notes = refreshed["plugins"]
        .as_array()
        .expect("plugins")
        .iter()
        .find(|plugin| plugin["qualified_key"] == json!("braid.workspace-notes"))
        .expect("workspace-notes listed");
    assert_eq!(
        refreshed_notes["description"],
        json!("Refreshed workspace notes description"),
        "{refreshed}"
    );

    // The refresh route sits behind the authenticated API subtree.
    let request = Request::builder()
        .method("POST")
        .uri("/api/plugins/refresh")
        .body(Body::empty())
        .expect("request");
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    rig.runtime.shutdown().await;
}

#[tokio::test]
async fn catalog_refresh_failure_reports_error_and_keeps_cached_catalog() {
    let rig = Rig::new().await;

    let (status, before) = rig.http("GET", "/api/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{before}");
    let cached_commit = before["catalog_status"]["commit"].clone();
    assert!(cached_commit.is_string(), "{before}");

    let hidden = rig.catalog.root.with_extension("hidden");
    std::fs::rename(&rig.catalog.root, &hidden).expect("hide fixture catalog repo");

    let (status, failed) = rig.http("POST", "/api/plugins/refresh", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{failed}");
    assert_eq!(failed["code"], json!("invalid_state"), "{failed}");
    assert!(
        failed["message"]
            .as_str()
            .unwrap_or_default()
            .contains("git"),
        "{failed}"
    );

    let (status, after) = rig.http("GET", "/api/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["catalog_status"]["commit"], cached_commit, "{after}");
    assert_eq!(after["catalog_status"]["cached"], json!(true), "{after}");
    assert!(
        after["catalog_status"]["error"].as_str().is_some(),
        "failed refresh must record the error beside the cached snapshot: {after}"
    );
    assert!(
        after["plugins"]
            .as_array()
            .expect("plugins")
            .iter()
            .any(|plugin| plugin["qualified_key"] == json!("braid.workspace-notes")),
        "cached catalog plugins must survive a failed refresh: {after}"
    );

    std::fs::rename(&hidden, &rig.catalog.root).expect("restore fixture catalog repo");
    rig.runtime.shutdown().await;
}

#[tokio::test]
async fn marketplace_install_and_update_reject_stale_expected_catalog_commit() {
    let rig = Rig::new().await;
    let stale_commit = "0".repeat(40);

    let (status, rejected) = rig
        .http(
            "POST",
            "/api/plugins/install",
            Some(json!({
                "source": { "kind": "catalog", "location": "braid.workspace-notes" },
                "approve_access_growth": false,
                "expected_catalog_commit": stale_commit
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
    assert_eq!(rejected["code"], json!("invalid_state"), "{rejected}");
    assert!(
        rejected["message"]
            .as_str()
            .unwrap_or_default()
            .contains("catalog changed"),
        "{rejected}"
    );

    let (status, listed) = rig.http("GET", "/api/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let catalog_commit = listed["catalog_status"]["commit"]
        .as_str()
        .expect("catalog commit")
        .to_owned();
    let (status, installed) = rig
        .http(
            "POST",
            "/api/plugins/install",
            Some(json!({
                "source": { "kind": "catalog", "location": "braid.workspace-notes" },
                "approve_access_growth": false,
                "expected_catalog_commit": catalog_commit
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(
        installed["plugin"]["status"],
        json!("active"),
        "{installed}"
    );

    let (status, rejected_update) = rig
        .http(
            "POST",
            "/api/plugins/braid.workspace-notes/update",
            Some(json!({
                "approve_access_growth": false,
                "expected_catalog_commit": stale_commit
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{rejected_update}");
    assert!(
        rejected_update["message"]
            .as_str()
            .unwrap_or_default()
            .contains("catalog changed"),
        "{rejected_update}"
    );

    rig.runtime.shutdown().await;
}
