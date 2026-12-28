//! Shared host assembly.
//!
//! `braid serve` and the desktop shell start the same host: they open the same
//! state, project the same configuration onto the runtime budgets, build the
//! same provider registry, spawn the same runtime with the same ports and
//! mirror the same workspace changes onto thread streams. This module owns that
//! sequence once. Each entry point supplies only what actually differs: bind
//! address, credential source, secret store, peer registry, static assets,
//! startup output and shutdown trigger.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use braid_adapters::acp::AcpAdapter;
use braid_adapters::antigravity::AntigravityAdapter;
use braid_adapters::maintenance::ProviderMaintenanceService;
use braid_adapters::opencode::OpenCodeAdapter;
use braid_adapters::registry::{AdapterRegistry, RuntimeLimits as AdapterRuntimeLimits};
use braid_core::auth::PairingStore;
use braid_core::blob_store::BlobStore;
use braid_core::config::HostConfig;
use braid_core::error::CoreError;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::{
    PluginRuntimeGate, ProviderAdapter, ProviderMaintenance, ProviderRegistry,
};
use braid_core::proxy::ProxyRuntime;
use braid_core::runtime::hooks::{HookSpec, hooks_path};
use braid_core::runtime::{RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_git::{
    GitForgeReadService, GitPullRequestService, GitWorkspace, GitWorkspaceConfig, WorkspaceWatcher,
    WorkspaceWatcherConfig, checkout_progress,
};
use braid_plugins::{
    HostBridge, HostBridgeError, HostNotificationSink, PluginService, PluginServiceConfig,
};
use braid_protocol::domain::{ServerEvent, WorkspaceKind, WorkspaceStatus};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderHealthStatus;
use braid_protocol::rpc::{
    AgentTeamAgentDeleteParams, AgentTeamAgentListParams, AgentTeamAgentPreviewPromptParams,
    AgentTeamAgentResetParams, AgentTeamAgentUpsertParams, AgentTeamPlaybookListParams,
    AgentTeamPolicyUpdateParams, Command, CommandEnvelope, CommandStatus,
};
use braid_pty::{PtyManager, PtyManagerConfig};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::mcp::BrowserGateway;
use crate::state::ServerState;

/// Live plugin gate backed by the host's single authoritative [`PluginService`].
///
/// The gate is late-bindable so the runtime can be spawned with a `plugin_gate` before the plugin
/// service exists; it answers `false` until [`PluginServiceGate::bind`] installs the service.
#[derive(Clone)]
pub struct PluginServiceGate {
    service: Arc<OnceLock<Arc<PluginService>>>,
}

impl PluginServiceGate {
    /// Wrap the shared plugin service as a runtime gate.
    pub fn new(service: Arc<PluginService>) -> Self {
        let gate = Self::deferred();
        gate.bind(service);
        gate
    }

    /// Create a gate that answers inactive until a plugin service is bound.
    pub fn deferred() -> Self {
        Self {
            service: Arc::new(OnceLock::new()),
        }
    }

    /// Bind the authoritative plugin service once it has been prepared.
    pub fn bind(&self, service: Arc<PluginService>) {
        let _ = self.service.set(service);
    }
}

impl PluginRuntimeGate for PluginServiceGate {
    fn is_plugin_active(&self, plugin_key: &str) -> bool {
        self.service
            .get()
            .is_some_and(|service| service.is_plugin_active(plugin_key))
    }
}

/// Whether a plugins root carries the official marketplace catalog.
fn has_official_catalog(root: &Path) -> bool {
    root.join("catalog").join("braid-catalog.json").is_file()
}

/// Resolve the official plugins root from explicit inputs so path discovery stays deterministic
/// and testable without mutating process-global state.
///
/// Priority order:
/// 1. explicit `workspace_plugins_dir_opt`
/// 2. `BRAID_PLUGINS_DIR` environment override
/// 3. `<cwd>/plugins`
/// 4. `<exe_dir>/plugins`
/// 5. `<exe_dir>/../plugins` (packaged `Braid.app/Contents/Resources/bin/braid-desktop-host`
///    -> `Braid.app/Contents/Resources/plugins`, or Unix `<prefix>/bin/<exe>` -> `<prefix>/plugins`)
/// 6. `<exe_dir>/../Resources/plugins` (`Braid.app/Contents/MacOS/Braid` -> `Contents/Resources/plugins`)
///
/// Auto-discovered roots are accepted only when they carry the official catalog, so an unrelated
/// `plugins/` directory in the working tree never shadows a bundled marketplace root.
fn resolve_plugins_root_from(
    workspace_plugins_dir_opt: Option<PathBuf>,
    env_plugins_dir: Option<PathBuf>,
    cwd: Option<PathBuf>,
    executable: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(explicit) = workspace_plugins_dir_opt {
        return Some(explicit);
    }
    if let Some(path) = env_plugins_dir
        && !path.as_os_str().is_empty()
        && path.is_dir()
        && has_official_catalog(&path)
    {
        return Some(path);
    }
    if let Some(cwd) = cwd {
        let candidate = cwd.join("plugins");
        if has_official_catalog(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(executable) = executable
        && let Some(parent) = executable.parent()
    {
        let sibling = parent.join("plugins");
        if has_official_catalog(&sibling) {
            return Some(sibling);
        }
        if let Some(grandparent) = parent.parent() {
            let bundled = grandparent.join("plugins");
            if has_official_catalog(&bundled) {
                return Some(bundled);
            }
            let resources = grandparent.join("Resources").join("plugins");
            if has_official_catalog(&resources) {
                return Some(resources);
            }
        }
    }
    None
}

/// Build the plugin service configuration from explicit discovery inputs.
fn plugin_service_config_from(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
    env_plugins_dir: Option<PathBuf>,
    cwd: Option<PathBuf>,
    executable: Option<PathBuf>,
) -> PluginServiceConfig {
    match resolve_plugins_root_from(workspace_plugins_dir_opt, env_plugins_dir, cwd, executable) {
        None => PluginServiceConfig::new(data_dir),
        Some(root) => {
            let catalog = root.join("catalog").join("braid-catalog.json");
            if catalog.is_file() {
                PluginServiceConfig::new(data_dir).with_catalog_paths(vec![catalog])
            } else {
                PluginServiceConfig::new(data_dir)
                    .with_catalog_paths(Vec::new())
                    .with_bootstrap_official(false)
            }
        }
    }
}

/// Build the plugin service configuration for one data directory and optional plugins root.
fn plugin_service_config(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
) -> PluginServiceConfig {
    plugin_service_config_from(
        data_dir,
        workspace_plugins_dir_opt,
        std::env::var_os("BRAID_PLUGINS_DIR").map(PathBuf::from),
        std::env::current_dir().ok(),
        std::env::current_exe().ok(),
    )
}

/// Late-bound provider registry slot shared with the host bridge.
///
/// Entry points build the provider registry before preparing the plugin service and fill this slot
/// before spawning the runtime or starting sidecars, so a sidecar `activate` callback can always
/// reach `host.providers.list`.
pub type ProviderRegistrySlot = Arc<std::sync::OnceLock<Arc<dyn ProviderRegistry>>>;

/// Late-bound runtime handle slot shared with the host bridge.
///
/// Entry points spawn the runtime, fill this slot, bind the plugin gate and only then call
/// [`PluginService::start`], so a sidecar `activate` callback can always reach the runtime.
pub type RuntimeHandleSlot = Arc<std::sync::OnceLock<RuntimeHandle>>;

/// Result future of one [`HostBridge`] call, matching its `async_trait` desugaring.
type BridgeFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, HostBridgeError>> + Send + 'a>>;

/// Controlled host bridge exposed to plugin sidecars.
///
/// The bridge is the only host surface a plugin reaches: provider summaries without credentials
/// or health detail, workspace context without secrets, Agent Team commands routed through the
/// single authoritative runtime and best-effort host notifications.
pub struct AssemblyHostBridge {
    storage: Storage,
    providers: ProviderRegistrySlot,
    runtime: RuntimeHandleSlot,
    notifications: Option<Arc<dyn HostNotificationSink>>,
}

impl AssemblyHostBridge {
    /// Create the bridge around its late-bound provider and runtime slots.
    pub fn new(
        storage: Storage,
        providers: ProviderRegistrySlot,
        runtime: RuntimeHandleSlot,
        notifications: Option<Arc<dyn HostNotificationSink>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            storage,
            providers,
            runtime,
            notifications,
        })
    }

    /// Provider registry, failing closed until the entry point has installed it.
    fn provider_registry(&self) -> Result<Arc<dyn ProviderRegistry>, HostBridgeError> {
        self.providers
            .get()
            .cloned()
            .ok_or_else(|| HostBridgeError::host_error("host provider registry is not ready"))
    }

    /// Runtime handle, failing closed until the entry point has spawned the runtime.
    fn runtime_handle(&self) -> Result<RuntimeHandle, HostBridgeError> {
        self.runtime
            .get()
            .cloned()
            .ok_or_else(|| HostBridgeError::host_error("host runtime is not ready"))
    }

    /// Submit one command to the single authoritative runtime and unwrap an accepted response.
    async fn submit_command(&self, command: Command) -> Result<Value, HostBridgeError> {
        let runtime = self.runtime_handle()?;
        let envelope = CommandEnvelope {
            command_id: uuid::Uuid::now_v7().to_string(),
            command,
        };
        let response = runtime.submit(envelope).await.map_err(map_core_error)?;
        if response.status == CommandStatus::Accepted {
            return Ok(response.data);
        }
        Err(match response.error {
            Some(body) if body.code == ErrorCode::NotFound => {
                HostBridgeError::not_found(body.message)
            }
            Some(body) => HostBridgeError::host_error(body.message),
            None => HostBridgeError::host_error("the runtime rejected the command"),
        })
    }

    async fn providers_list_value(&self) -> Result<Value, HostBridgeError> {
        let registry = self.provider_registry()?;
        let providers = registry
            .summaries()
            .into_iter()
            .map(|summary| {
                let models = summary
                    .models
                    .iter()
                    .map(|model| {
                        json!({
                            "model_id": model.model_id,
                            "display_name": model.display_name,
                            "reasoning_efforts": model.reasoning_efforts,
                            "default_reasoning_effort": model.default_reasoning_effort,
                        })
                    })
                    .collect::<Vec<_>>();
                json!({
                    "provider_id": summary.provider_id,
                    "display_name": summary.display_name,
                    "version": summary.version,
                    "health": summary.health.status.as_str(),
                    "models": models,
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({ "providers": providers }))
    }

    async fn workspace_read_info_value(
        &self,
        project_id: Option<&str>,
        thread_id: Option<&str>,
    ) -> Result<Value, HostBridgeError> {
        if project_id.is_none() && thread_id.is_none() {
            return Err(HostBridgeError::invalid_params(
                "project_id or thread_id is required",
            ));
        }
        let mut project_id_out = None;
        let mut project_name = None;
        let mut default_branch = None;
        let mut thread_id_out = None;
        let mut thread_title = None;
        let mut workspace_id_out = None;
        let mut branch = None;
        let mut working_directory = None;

        if let Some(thread_id) = thread_id {
            let thread = self
                .storage
                .get_thread(thread_id)
                .await
                .map_err(map_core_error)?
                .ok_or_else(|| {
                    HostBridgeError::not_found(format!("thread `{thread_id}` not found"))
                })?;
            if let Some(requested_project_id) = project_id
                && requested_project_id != thread.project_id.as_str()
            {
                return Err(HostBridgeError::invalid_params(format!(
                    "thread `{thread_id}` does not belong to project `{requested_project_id}`"
                )));
            }
            if let Some(project) = self
                .storage
                .get_project(&thread.project_id)
                .await
                .map_err(map_core_error)?
            {
                project_name = Some(project.name);
                default_branch = Some(project.default_branch);
            }
            if let Some(workspace) = self
                .storage
                .get_workspace(&thread.workspace_id)
                .await
                .map_err(map_core_error)?
            {
                branch = Some(workspace.branch_name);
                working_directory = Some(workspace.worktree_path);
            }
            project_id_out = Some(thread.project_id);
            thread_id_out = Some(thread.thread_id);
            thread_title = Some(thread.title);
            workspace_id_out = Some(thread.workspace_id);
        } else if let Some(project_id) = project_id {
            let project = self
                .storage
                .get_project(project_id)
                .await
                .map_err(map_core_error)?
                .ok_or_else(|| {
                    HostBridgeError::not_found(format!("project `{project_id}` not found"))
                })?;
            project_id_out = Some(project.project_id);
            project_name = Some(project.name);
            default_branch = Some(project.default_branch);
        }

        Ok(json!({
            "project_id": project_id_out,
            "project_name": project_name,
            "default_branch": default_branch,
            "thread_id": thread_id_out,
            "thread_title": thread_title,
            "workspace_id": workspace_id_out,
            "branch": branch,
            "working_directory": working_directory,
        }))
    }

    async fn agent_team_agents_list_value(&self, params: Value) -> Result<Value, HostBridgeError> {
        let params = deserialize_params::<AgentTeamAgentListParams>(params)?;
        self.submit_command(Command::AgentTeamAgentList(params))
            .await
    }

    async fn agent_team_agents_upsert_value(
        &self,
        params: Value,
    ) -> Result<Value, HostBridgeError> {
        let params = deserialize_params::<AgentTeamAgentUpsertParams>(params)?;
        self.submit_command(Command::AgentTeamAgentUpsert(params))
            .await
    }

    async fn agent_team_agents_reset_value(&self, params: Value) -> Result<Value, HostBridgeError> {
        let params = deserialize_params::<AgentTeamAgentResetParams>(params)?;
        self.submit_command(Command::AgentTeamAgentReset(params))
            .await
    }

    async fn agent_team_agents_delete_value(
        &self,
        params: Value,
    ) -> Result<Value, HostBridgeError> {
        let params = deserialize_params::<AgentTeamAgentDeleteParams>(params)?;
        self.submit_command(Command::AgentTeamAgentDelete(params))
            .await
    }

    async fn agent_team_agents_preview_prompt_value(
        &self,
        params: Value,
    ) -> Result<Value, HostBridgeError> {
        let params = deserialize_params::<AgentTeamAgentPreviewPromptParams>(params)?;
        self.submit_command(Command::AgentTeamAgentPreviewPrompt(params))
            .await
    }

    async fn agent_team_playbooks_list_value(
        &self,
        params: Value,
    ) -> Result<Value, HostBridgeError> {
        let params = deserialize_params::<AgentTeamPlaybookListParams>(params)?;
        self.submit_command(Command::AgentTeamPlaybookList(params))
            .await
    }

    async fn agent_team_policy_get_value(&self) -> Result<Value, HostBridgeError> {
        let policy = self
            .storage
            .get_agent_team_policy()
            .await
            .map_err(map_core_error)?;
        Ok(json!({ "policy": policy }))
    }

    async fn agent_team_policy_update_value(
        &self,
        params: Value,
    ) -> Result<Value, HostBridgeError> {
        let mut params = deserialize_params::<AgentTeamPolicyUpdateParams>(params)?;
        if let Some(max_concurrency) = params.max_concurrency {
            params.max_concurrency = Some(max_concurrency.clamp(1, 16));
        }
        if let Some(review_rounds_limit) = params.review_rounds_limit {
            params.review_rounds_limit = Some(review_rounds_limit.clamp(1, 10));
        }
        self.submit_command(Command::AgentTeamPolicyUpdate(params))
            .await
    }

    async fn notifications_show_value(
        &self,
        plugin_key: &str,
        title: &str,
        body: &str,
    ) -> Result<Value, HostBridgeError> {
        match &self.notifications {
            None => Ok(json!({
                "delivered": false,
                "degraded": true,
                "reason": "no_notification_bridge",
            })),
            Some(sink) => match sink.notify(plugin_key, title, body).await {
                Ok(()) => Ok(json!({ "delivered": true, "degraded": false })),
                Err(error) => Ok(json!({
                    "delivered": false,
                    "degraded": true,
                    "reason": error,
                })),
            },
        }
    }
}

impl HostBridge for AssemblyHostBridge {
    fn providers_list<'life0, 'async_trait>(&'life0 self) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.providers_list_value().await })
    }

    fn workspace_read_info<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        project_id: Option<&'life1 str>,
        thread_id: Option<&'life2 str>,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.workspace_read_info_value(project_id, thread_id).await })
    }

    fn agent_team_agents_list<'life0, 'async_trait>(
        &'life0 self,
        params: Value,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_agents_list_value(params).await })
    }

    fn agent_team_agents_upsert<'life0, 'async_trait>(
        &'life0 self,
        params: Value,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_agents_upsert_value(params).await })
    }

    fn agent_team_agents_reset<'life0, 'async_trait>(
        &'life0 self,
        params: Value,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_agents_reset_value(params).await })
    }

    fn agent_team_agents_delete<'life0, 'async_trait>(
        &'life0 self,
        params: Value,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_agents_delete_value(params).await })
    }

    fn agent_team_agents_preview_prompt<'life0, 'async_trait>(
        &'life0 self,
        params: Value,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_agents_preview_prompt_value(params).await })
    }

    fn agent_team_playbooks_list<'life0, 'async_trait>(
        &'life0 self,
        params: Value,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_playbooks_list_value(params).await })
    }

    fn agent_team_policy_get<'life0, 'async_trait>(&'life0 self) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_policy_get_value().await })
    }

    fn agent_team_policy_update<'life0, 'async_trait>(
        &'life0 self,
        params: Value,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.agent_team_policy_update_value(params).await })
    }

    fn notifications_show<'life0, 'life1, 'life2, 'life3, 'async_trait>(
        &'life0 self,
        plugin_key: &'life1 str,
        title: &'life2 str,
        body: &'life3 str,
    ) -> BridgeFuture<'async_trait>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.notifications_show_value(plugin_key, title, body).await })
    }
}

/// Map a core storage/runtime failure onto the bridge error taxonomy.
fn map_core_error(error: CoreError) -> HostBridgeError {
    match error {
        CoreError::NotFound => HostBridgeError::not_found("not found"),
        other => HostBridgeError::host_error(other.to_string()),
    }
}

/// Deserialize one plugin-supplied parameter document into a protocol RPC parameter type.
fn deserialize_params<T: DeserializeOwned>(params: Value) -> Result<T, HostBridgeError> {
    serde_json::from_value(params)
        .map_err(|error| HostBridgeError::invalid_params(format!("invalid parameters: {error}")))
}

/// The bridge and its unfilled late-bound slots, handed to an entry point that prepares the plugin
/// service, spawns the runtime and only then starts sidecars.
///
/// Ordering contract: the entry point fills `providers` before preparing the plugin service,
/// spawns the runtime, fills `runtime`, binds the late-bound [`PluginServiceGate`] and finally
/// calls [`PluginService::start`]. Activate callbacks therefore observe a ready bridge.
pub struct PluginHostBridgeSlots {
    /// Controlled host bridge passed into the plugin service configuration.
    pub bridge: Arc<AssemblyHostBridge>,
    /// Provider registry slot the entry point fills before preparing the plugin service.
    pub providers: ProviderRegistrySlot,
    /// Runtime handle slot the entry point fills before starting sidecars.
    pub runtime: RuntimeHandleSlot,
}

/// Create the controlled host bridge with empty provider and runtime slots.
///
/// Fill `providers` immediately after building the registry, fill `runtime` after spawning the
/// runtime, then bind the plugin gate and start the prepared plugin service.
pub fn plugin_host_bridge(
    storage: Storage,
    notifications: Option<Arc<dyn HostNotificationSink>>,
) -> PluginHostBridgeSlots {
    let providers: ProviderRegistrySlot = Arc::new(OnceLock::new());
    let runtime: RuntimeHandleSlot = Arc::new(OnceLock::new());
    let bridge = AssemblyHostBridge::new(
        storage,
        Arc::clone(&providers),
        Arc::clone(&runtime),
        notifications,
    );
    PluginHostBridgeSlots {
        bridge,
        providers,
        runtime,
    }
}

/// Prepare the host's single authoritative plugin service backed by a controlled host bridge
/// without starting sidecars or first-run seeding.
///
/// The caller spawns the runtime, fills the bridge slots, binds the gate and then calls
/// [`PluginService::start`].
pub async fn prepare_plugin_service_with_bridge(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
    bridge: Arc<dyn HostBridge>,
) -> braid_plugins::PluginResult<Arc<PluginService>> {
    let config =
        plugin_service_config(data_dir, workspace_plugins_dir_opt).with_host_bridge(bridge);
    PluginService::prepare(config).await
}

/// Build and start the host's single authoritative plugin service backed by a controlled host
/// bridge.
///
/// Entry points that spawn the runtime separately should prefer
/// [`prepare_plugin_service_with_bridge`] plus [`PluginService::start`] after filling the bridge
/// slots.
pub async fn build_plugin_service_with_bridge(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
    bridge: Arc<dyn HostBridge>,
) -> braid_plugins::PluginResult<Arc<PluginService>> {
    let config =
        plugin_service_config(data_dir, workspace_plugins_dir_opt).with_host_bridge(bridge);
    PluginService::new(config).await
}

/// Synchronously build the plugin service backed by a controlled host bridge.
pub fn build_plugin_service_sync_with_bridge(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
    bridge: Arc<dyn HostBridge>,
) -> Arc<PluginService> {
    let config =
        plugin_service_config(data_dir, workspace_plugins_dir_opt).with_host_bridge(bridge);
    build_plugin_service_sync_config(config, data_dir)
}

/// Build the default plugin service for a server state assembled with concrete collaborators.
pub fn build_plugin_service_for_state(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
    storage: Storage,
    providers: Arc<dyn ProviderRegistry>,
    runtime: RuntimeHandle,
    notifications: Option<Arc<dyn HostNotificationSink>>,
) -> Arc<PluginService> {
    let slots = plugin_host_bridge(storage, notifications);
    let _ = slots.providers.set(providers);
    let _ = slots.runtime.set(runtime);
    let bridge: Arc<dyn HostBridge> = slots.bridge.clone();
    build_plugin_service_sync_with_bridge(data_dir, workspace_plugins_dir_opt, bridge)
}

/// Build the host's single authoritative plugin service.
pub async fn build_plugin_service(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
) -> braid_plugins::PluginResult<Arc<PluginService>> {
    let config = plugin_service_config(data_dir, workspace_plugins_dir_opt);
    PluginService::new(config).await
}

/// Process-wide multi-thread runtime kept alive for plugin sidecar IO.
fn plugin_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("braid-plugins")
            .build()
            .expect("build the plugin runtime")
    })
}

/// Synchronously build the host's plugin service, safe inside a current-thread test runtime.
pub fn build_plugin_service_sync(
    data_dir: &Path,
    workspace_plugins_dir_opt: Option<PathBuf>,
) -> Arc<PluginService> {
    let config = plugin_service_config(data_dir, workspace_plugins_dir_opt);
    build_plugin_service_sync_config(config, data_dir)
}

/// Synchronously build one plugin service configuration on the dedicated plugin runtime.
fn build_plugin_service_sync_config(
    config: PluginServiceConfig,
    data_dir: &Path,
) -> Arc<PluginService> {
    let runtime = plugin_runtime();
    let outcome = std::thread::scope(|scope| {
        scope
            .spawn(move || runtime.handle().block_on(PluginService::new(config)))
            .join()
    });
    match outcome {
        Ok(Ok(service)) => service,
        Ok(Err(error)) => panic!(
            "cannot build the plugin service for {}: {error}",
            data_dir.display()
        ),
        Err(_) => panic!("the plugin service builder thread panicked"),
    }
}

/// Assemble the shared browser control plane and MCP gateway for one listener.
///
/// The resulting gateway owns the [`braid_browser::BrowserService`] used by REST, WebSocket and
/// MCP callers; [`crate::ServerHandle::shutdown`] calls its shutdown hook so every managed browser
/// process and pending approval is reclaimed when the host stops.
pub fn browser_gateway(state: &ServerState) -> Arc<BrowserGateway> {
    if let Some(gateway) = state.installed_browser_gateway() {
        return gateway;
    }
    let gateway = BrowserGateway::new(state);
    state.set_browser_gateway(gateway.clone());
    gateway
}

/// Upper bound on provider probing before the host is announced.
///
/// A provider probe runs an installed CLI, which can be arbitrarily slow; the
/// host must still become reachable, so a probe that overruns this budget
/// continues in the background instead.
const PROBE_BUDGET: Duration = Duration::from_secs(4);

/// File under the host data directory carrying the last discovered provider catalog.
///
/// The registry hydrates this file at construction, so a start serves the previous model list
/// immediately and only probes an installed CLI out of band.
const PROVIDER_CATALOG_FILE: &str = "provider_catalog.json";

/// Backoff between re-discoveries of a degraded provider catalog after startup.
///
/// A managed provider such as `opencode serve` can take tens of seconds to publish its real
/// catalog, so the first probe legitimately degrades to the neutral placeholder. The host retries
/// on this bounded schedule and stops after the last delay, which keeps convergence host-driven
/// without polling forever.
fn catalog_retry_delays() -> &'static [Duration] {
    const DELAYS: &[Duration] = &[
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(4),
        Duration::from_secs(8),
        Duration::from_secs(16),
    ];
    DELAYS
}

/// Whether every discovered installed provider reported its real catalog.
///
/// An empty catalog means no discovery has committed yet, so it is not converged and the caller
/// keeps re-probing on its bounded schedule. A provider that is not installed has no catalog to
/// converge.
fn catalog_converged(registry: &AdapterRegistry) -> bool {
    let summaries = registry.summaries();
    !summaries.is_empty()
        && summaries
            .iter()
            .filter(|summary| summary.health.status != ProviderHealthStatus::NotInstalled)
            .all(|summary| summary.catalog_is_authoritative)
}

/// Re-discovers a degraded catalog on the bounded backoff schedule until it converges.
async fn converge_catalog(registry: &AdapterRegistry) {
    for delay in catalog_retry_delays() {
        if catalog_converged(registry) {
            return;
        }
        tokio::time::sleep(*delay).await;
        if catalog_converged(registry) {
            return;
        }
        registry.discover().await;
    }
}

/// Re-discovers the catalog on a bounded schedule whenever a managed server becomes ready.
fn spawn_catalog_readiness_listener(
    registry: Arc<AdapterRegistry>,
    mut managed_ready: tokio::sync::watch::Receiver<u64>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if managed_ready.changed().await.is_err() {
                break;
            }
            let _ = *managed_ready.borrow_and_update();
            converge_catalog(&registry).await;
        }
    })
}

/// Location of the optional SDK bridge executable inside the host data directory.
const SDK_BRIDGE_RELATIVE_PATH: &str = "tools/sdk-bridge/braid-sdk-bridge";

/// Interval and timeout budgets the host applies to its background work.
///
/// The values come from `config.toml` and are mirrored into the runtime's
/// outbox and maintenance loops and into the adapter watchdog and
/// idle-subprocess reaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostLimits {
    /// Spacing between outbox worker polls in milliseconds.
    pub outbox_poll_interval_ms: u64,
    /// Spacing between background maintenance passes in seconds.
    pub maintenance_interval_secs: u64,
    /// Silence tolerated while a turn streams text, in seconds.
    pub watchdog_streaming_timeout_secs: u64,
    /// Silence tolerated while a turn only produces reasoning, in seconds.
    pub watchdog_reasoning_timeout_secs: u64,
    /// Runtime allowed for a single tool call, in seconds.
    pub watchdog_tool_timeout_secs: u64,
    /// Absolute deadline allowed for one provider-managed background wait, in seconds.
    pub background_wait_timeout_secs: u64,
    /// Age at which a completed idle subprocess is reaped, in seconds.
    pub idle_process_reap_secs: u64,
    /// Upper bound on exclusive provider subprocesses; `0` means unlimited.
    pub max_provider_processes: u64,
}

impl HostLimits {
    /// Project the host configuration onto the budgets both entries apply.
    pub fn from_config(config: &HostConfig) -> Self {
        Self {
            outbox_poll_interval_ms: config.outbox_poll_interval_ms,
            maintenance_interval_secs: config.maintenance_interval_secs,
            watchdog_streaming_timeout_secs: config.watchdog_streaming_timeout_secs,
            watchdog_reasoning_timeout_secs: config.watchdog_reasoning_timeout_secs,
            watchdog_tool_timeout_secs: config.watchdog_tool_timeout_secs,
            background_wait_timeout_secs: config.background_wait_timeout_secs,
            idle_process_reap_secs: config.idle_process_reap_secs,
            max_provider_processes: config.max_provider_processes,
        }
    }

    /// Project the budgets onto the shared adapter watchdog and reaper settings.
    fn adapter_limits(self) -> AdapterRuntimeLimits {
        AdapterRuntimeLimits {
            watchdog: braid_adapters::process::WatchdogTimeouts {
                streaming: Duration::from_secs(self.watchdog_streaming_timeout_secs),
                reasoning: Duration::from_secs(self.watchdog_reasoning_timeout_secs),
                tool_running: Duration::from_secs(self.watchdog_tool_timeout_secs),
            },
            idle_reap: Duration::from_secs(self.idle_process_reap_secs),
            background_wait: Duration::from_secs(self.background_wait_timeout_secs),
        }
    }
}

/// The state both entries open before they build anything else.
pub struct OpenedHostState {
    /// Resolved host configuration; a malformed document fails here.
    pub config: HostConfig,
    /// Database pools and schema migration handle.
    pub storage: Storage,
    /// One-time pairing codes beside the database.
    pub pairing: PairingStore,
    /// Content-addressed blobs beside the database.
    pub blobs: BlobStore,
    /// Stable host identity, carrying the configured display name.
    pub identity: HostIdentity,
    /// Host-level command hooks loaded from `<data dir>/hooks.toml`.
    pub hooks: Vec<HookSpec>,
    /// Host-wide outbound proxy relay and resolved upstream state.
    pub proxy: Arc<ProxyRuntime>,
}

/// The step of the host-state sequence that failed.
///
/// Every stage keeps the wording the entry points used before the sequence
/// moved here, so an operator still sees which file or database failed.
#[derive(Debug)]
pub enum HostStateError {
    /// The configuration document could not be read or validated.
    Configuration(CoreError),
    /// The database could not be opened or migrated.
    Database(CoreError),
    /// The persisted host identity could not be loaded or created.
    Identity(CoreError),
}

impl std::fmt::Display for HostStateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Configuration(error) => {
                write!(formatter, "load the host configuration: {error}")
            }
            Self::Database(error) => write!(formatter, "open the host database: {error}"),
            Self::Identity(error) => write!(formatter, "load the host identity: {error}"),
        }
    }
}

impl std::error::Error for HostStateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Configuration(error) | Self::Database(error) | Self::Identity(error) => error,
        })
    }
}

/// Open the persisted host state in one pass.
///
/// The configuration is resolved before any state is opened: a malformed
/// document or a zero interval must stop startup rather than leave a
/// half-configured host running.
pub async fn open_host_state(data_dir: &Path) -> Result<OpenedHostState, HostStateError> {
    let config = HostConfig::load_from(&HostConfig::path_in(data_dir))
        .map_err(HostStateError::Configuration)?;
    let hooks = braid_core::runtime::hooks::load_hooks(&hooks_path(data_dir))
        .map_err(HostStateError::Configuration)?;
    let proxy = ProxyRuntime::start(data_dir)
        .await
        .map_err(HostStateError::Configuration)?;
    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .map_err(HostStateError::Database)?;
    let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
    let blobs = BlobStore::new(data_dir.join("blobs"));
    let mut identity = HostIdentity::load_or_create(&data_dir.join("host.json"))
        .map_err(HostStateError::Identity)?;
    if let Some(display_name) = &config.display_name {
        identity.display_name = display_name.clone();
    }
    Ok(OpenedHostState {
        config,
        storage,
        pairing,
        blobs,
        identity,
        hooks,
        proxy,
    })
}

/// Build one managed-or-attached OpenCode adapter from the host configuration.
///
/// The MCP policy travels with the adapter so the managed server never starts the user's local
/// `npx` MCP servers unless the operator asked for `inherit`.
fn opencode_adapter(
    config: &HostConfig,
    managed_registry_dir: PathBuf,
    limits: AdapterRuntimeLimits,
    proxy: Option<&Arc<ProxyRuntime>>,
) -> OpenCodeAdapter {
    let adapter = OpenCodeAdapter::new();
    let adapter = match proxy {
        Some(proxy) => adapter.with_proxy(Arc::clone(proxy)),
        None => adapter,
    }
    .with_managed_registry_dir(managed_registry_dir)
    .with_mcp_policy(config.opencode_mcp)
    .with_watchdog_timeouts(
        limits.watchdog.streaming,
        limits.watchdog.reasoning,
        limits.watchdog.tool_running,
    )
    .with_idle_reap_secs(limits.idle_reap)
    .with_background_wait_timeout(limits.background_wait);
    match &config.opencode_server_url {
        Some(url) => adapter.with_server_url(url.clone()),
        None => adapter,
    }
}

/// The provider surface one host dispatches through.
pub struct ProviderAssembly {
    /// Registry serving descriptor summaries and maintenance lookups.
    pub providers: Arc<dyn ProviderRegistry>,
    /// Compiled provider maintenance service over the same registry.
    pub maintenance: Arc<dyn ProviderMaintenance>,
    /// Whether the SDK bridge was registered, so capabilities never overclaim.
    pub supports_sdk_bridge: bool,
    /// Changes when the registry commits a catalog that differs from the previous one.
    pub catalog_updates: tokio::sync::watch::Receiver<u64>,
}

/// Build the provider registry both entries run.
///
/// Optional providers are registered only when they are configured, so a host
/// without OpenCode, ACP agents or the SDK bridge still reports exactly the
/// built-in Codex and Claude providers.
pub async fn build_providers(
    config: &HostConfig,
    data_dir: &Path,
    limits: HostLimits,
    proxy: &Arc<ProxyRuntime>,
) -> ProviderAssembly {
    let managed_registry_dir = data_dir.join("managed");
    let reap_dir = managed_registry_dir.clone();
    if let Ok(reaped) = tokio::task::spawn_blocking(move || {
        braid_adapters::opencode::reap_registered_orphans(&reap_dir)
    })
    .await
        && reaped > 0
    {
        tracing::info!(
            reaped,
            dir = %managed_registry_dir.display(),
            "reaped orphaned managed opencode servers at startup"
        );
    }
    let adapter_limits = limits.adapter_limits();
    let watchdog = adapter_limits.watchdog;
    let background_wait = adapter_limits.background_wait;
    let opencode = Arc::new(opencode_adapter(
        config,
        managed_registry_dir,
        adapter_limits,
        Some(proxy),
    ));
    let managed_ready = opencode.watch_managed_ready();
    let mut adapters: Vec<Arc<dyn ProviderAdapter>> = vec![
        opencode,
        Arc::new(
            AntigravityAdapter::new()
                .with_proxy_env(&proxy.proxy_env())
                .with_watchdog_timeouts(
                    watchdog.streaming,
                    watchdog.reasoning,
                    watchdog.tool_running,
                )
                .with_background_wait_timeout(background_wait),
        ),
    ];
    for agent in &config.acp_agents {
        // The registry keys a provider by a `'static` id, so each configured
        // agent id is interned once for the lifetime of the host instead of
        // being rebuilt per registration.
        let provider_id: &'static str = Box::leak(agent.agent_id.clone().into_boxed_str());
        adapters.push(Arc::new(
            AcpAdapter::new(provider_id, agent.clone())
                .with_watchdog_timeouts(
                    watchdog.streaming,
                    watchdog.reasoning,
                    watchdog.tool_running,
                )
                .with_background_wait_timeout(background_wait),
        ));
    }
    let sdk_bridge_path = config
        .sdk_bridge_path
        .clone()
        .unwrap_or_else(|| data_dir.join(SDK_BRIDGE_RELATIVE_PATH));
    // An enabled bridge that is not installed stays absent, and the advertised
    // capability follows the same condition so it never claims a provider the
    // registry did not register.
    let supports_sdk_bridge = config.sdk_bridge_enabled && sdk_bridge_path.is_file();

    let registry = Arc::new(
        AdapterRegistry::with_providers(adapters)
            .with_proxy(Some(Arc::clone(proxy)))
            .with_sdk_bridge(config.sdk_bridge_enabled, Some(sdk_bridge_path))
            .with_runtime_limits(adapter_limits)
            .with_catalog_cache(data_dir.join(PROVIDER_CATALOG_FILE)),
    );
    if registry.hydrated_from_cache() {
        // The persisted catalog is served immediately, while the installed
        // CLIs are probed out of band. The probe stays outside `refresh_lock`,
        // like the startup-timeout continuation, so a slow or hung CLI can
        // never block a picker refresh or a maintenance check.
        let registry = Arc::clone(&registry);
        tokio::spawn(async move {
            registry.discover().await;
        });
    } else if tokio::time::timeout(PROBE_BUDGET, registry.discover())
        .await
        .is_err()
    {
        // The deadline dropped the bounded probe; start it over out of band.
        let registry = Arc::clone(&registry);
        tokio::spawn(async move {
            registry.discover().await;
        });
        tracing::warn!(
            "provider probing exceeded its startup budget; the descriptor will refresh in the background"
        );
    }

    // Provider maintenance shares the same registry the runtime dispatches
    // through, so a post-update probe observes the CLI that was just replaced.
    let providers: Arc<dyn ProviderRegistry> = registry.clone();

    // A degraded first probe is retried on a bounded schedule so a managed
    // provider that finishes starting after the host is announced converges
    // without the operator opening a model picker. `discover()` is used instead
    // of `refresh()` because the latter serves the cached catalog inside its
    // freshness window. The catalog change notification then pushes the
    // repaired list to clients.
    {
        let registry = Arc::clone(&registry);
        tokio::spawn(async move {
            converge_catalog(&registry).await;
        });
    }

    // A managed OpenCode server that a turn or fork starts after the startup
    // retry schedule has run still converges the catalog: the adapter bumps its
    // readiness generation when a fresh child can answer, and the listener
    // drives the same bounded re-discovery.
    spawn_catalog_readiness_listener(Arc::clone(&registry), managed_ready);

    let catalog_updates = registry.watch_catalog();
    ProviderAssembly {
        maintenance: Arc::new(ProviderMaintenanceService::production_with_proxy(
            Arc::clone(&providers),
            proxy,
        )),
        providers,
        supports_sdk_bridge,
        catalog_updates,
    }
}

/// Build the runtime tunables from the host configuration.
pub fn runtime_config(
    config: &HostConfig,
    limits: HostLimits,
    data_dir: &Path,
    host_id: String,
    hooks: Vec<HookSpec>,
    proxy: &Arc<ProxyRuntime>,
) -> RuntimeConfig {
    RuntimeConfig {
        proxy_env: proxy.proxy_env(),
        outbox_poll_interval: Duration::from_millis(limits.outbox_poll_interval_ms),
        maintenance_interval: Duration::from_secs(limits.maintenance_interval_secs),
        events_retention_days: config.events_retention_days,
        max_provider_processes: config.max_provider_processes,
        checkpoint_max_file_bytes: config.checkpoint_max_file_bytes,
        checkpoint_max_untracked: config.checkpoint_max_untracked,
        checkpoint_max_count: config.checkpoint_max_count,
        checkpoint_max_age_days: config.checkpoint_max_age_days,
        trust_store_path: data_dir.join("trusted_actions.json"),
        host_id: Some(host_id),
        data_dir: data_dir.to_path_buf(),
        hooks,
        lightweight_generation_timeout: Duration::from_secs(
            config.lightweight_generation_timeout_secs,
        ),
        ..RuntimeConfig::default()
    }
}

/// Build the terminal manager both entries serve interactive sessions from.
pub fn pty_manager(config: &HostConfig, proxy: &Arc<ProxyRuntime>) -> Arc<PtyManager> {
    Arc::new(PtyManager::new(PtyManagerConfig {
        max_sessions: usize::try_from(config.max_pty_sessions)
            .unwrap_or(usize::MAX)
            .max(1),
        proxy_env: proxy.proxy_env(),
        ..PtyManagerConfig::default()
    }))
}

/// Build the workspace watcher both entries mirror changes from.
pub fn workspace_watcher(config: &HostConfig) -> Arc<WorkspaceWatcher> {
    Arc::new(WorkspaceWatcher::new(WorkspaceWatcherConfig {
        max_watchers: usize::try_from(config.max_watchers)
            .unwrap_or(usize::MAX)
            .max(1),
    }))
}

/// Build the runtime ports over the concrete Git, terminal and forge services.
pub fn runtime_ports(
    config: &HostConfig,
    pty: Arc<PtyManager>,
    watcher: Arc<WorkspaceWatcher>,
    proxy: &Arc<ProxyRuntime>,
) -> RuntimePorts {
    RuntimePorts {
        git: Arc::new(GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: config.worktrees_directory.clone(),
            previous_worktrees_roots: config.previous_worktrees_directories.clone(),
        })),
        watcher,
        quick_action: pty,
        pull_request: Arc::new(GitPullRequestService::new().with_proxy_env(proxy.proxy_env())),
        forge: Arc::new(GitForgeReadService::new().with_proxy_env(proxy.proxy_env())),
    }
}

/// Forward every committed provider-catalog change to clients as a host-scoped push.
///
/// Both host entry points run this one forwarder so a repaired catalog reaches connected clients
/// as `ServerEvent::ProvidersUpdated` without reopening the model picker. The caller aborts the
/// returned task when the host shuts down.
pub fn spawn_catalog_forwarder(
    runtime: RuntimeHandle,
    providers: Arc<dyn ProviderRegistry>,
    host_id: String,
    mut catalog_updates: tokio::sync::watch::Receiver<u64>,
) -> tokio::task::JoinHandle<()> {
    let stream_id = format!("host:{host_id}");
    tokio::spawn(async move {
        while catalog_updates.changed().await.is_ok() {
            runtime
                .publish_observer_event(
                    &stream_id,
                    ServerEvent::ProvidersUpdated {
                        providers: providers.summaries(),
                    },
                )
                .await;
        }
    })
}

/// Mirror workspace changes onto every thread bound to the changed workspace and report the
/// commits and pushes those changes reveal to the host's session hooks.
///
/// A commit or a push writes only `.git` metadata, so the file change that announces it never
/// touches a content path; the bridge therefore reads the checkout's Git progress when a change
/// carries `git_metadata` and reports the resulting transition. The bridge stops with the host,
/// before the runtime it publishes to stops.
pub fn spawn_workspace_bridge(
    storage: Storage,
    runtime: RuntimeHandle,
    watcher: &WorkspaceWatcher,
) -> tokio::task::JoinHandle<()> {
    let mut changes = watcher.subscribe();
    let bus = runtime.bus();
    tokio::spawn(async move {
        let mut observed: HashMap<String, CheckoutObservation> = HashMap::new();
        loop {
            match changes.recv().await {
                Ok(change) => {
                    match storage
                        .list_thread_ids_by_workspace(&change.workspace_id)
                        .await
                    {
                        Ok(thread_ids) => {
                            bus.publish_workspace_files_changed(&change.workspace_id, &thread_ids);
                            if change.git_metadata {
                                observe_checkout(
                                    &storage,
                                    &runtime,
                                    &change.workspace_id,
                                    thread_ids.first().map(String::as_str),
                                    &mut observed,
                                )
                                .await;
                            }
                        }
                        Err(error) => tracing::debug!(
                            %error,
                            workspace_id = %change.workspace_id,
                            "resolving the threads bound to a changed workspace failed"
                        ),
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::debug!(skipped, "workspace change notifications lagged");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

/// One checkout observation, reduced to the fields that reveal a commit or a push.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CheckoutObservation {
    /// Full `HEAD` sha, `None` for an unborn checkout.
    head: Option<String>,
    /// Commits ahead of the ref `branch` would push to.
    ahead: u32,
    /// `HEAD` commit subject, `None` when `HEAD` is unborn.
    subject: Option<String>,
}

/// The session event that a change in its checkout reveals.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CheckoutTransition {
    /// `HEAD` moved to a new commit.
    Committed,
    /// The commits ahead of the push base dropped from a positive count to zero.
    Pushed,
}

/// Compare two observations; the first sighting of a workspace records only.
///
/// A head change is a commit, and commits ahead falling to zero is a push. Both can happen in one
/// observation — a commit that is already pushed — so `Committed` precedes `Pushed`.
fn checkout_transitions(
    previous: Option<&CheckoutObservation>,
    current: &CheckoutObservation,
) -> Vec<CheckoutTransition> {
    let Some(previous) = previous else {
        return Vec::new();
    };
    let mut transitions = Vec::new();
    if let Some(head) = &current.head
        && previous.head.as_ref() != Some(head)
    {
        transitions.push(CheckoutTransition::Committed);
    }
    if current.ahead == 0 && previous.ahead > 0 {
        transitions.push(CheckoutTransition::Pushed);
    }
    transitions
}

/// Read one session checkout and report a commit or a push to the host's session hooks.
///
/// Only an active main checkout or worktree with a branch has a session history to report. A Git
/// read or join failure is logged and dropped: an observation is an observer and never stops the
/// bridge.
async fn observe_checkout(
    storage: &Storage,
    runtime: &RuntimeHandle,
    workspace_id: &str,
    thread_id: Option<&str>,
    observed: &mut HashMap<String, CheckoutObservation>,
) {
    let workspace = match storage.get_workspace(workspace_id).await {
        Ok(Some(workspace)) => workspace,
        Ok(None) => return,
        Err(error) => {
            tracing::debug!(
                %error,
                workspace_id,
                "reading a workspace for its checkout progress failed"
            );
            return;
        }
    };
    if workspace.status != WorkspaceStatus::Active
        || !matches!(
            workspace.kind,
            WorkspaceKind::Main | WorkspaceKind::Worktree
        )
        || workspace.branch_name.is_empty()
    {
        return;
    }
    let root = PathBuf::from(&workspace.worktree_path);
    let branch = workspace.branch_name.clone();
    let progress = tokio::task::spawn_blocking(move || checkout_progress(&root, &branch)).await;
    let progress = match progress {
        Ok(Ok(progress)) => progress,
        Ok(Err(error)) => {
            tracing::debug!(
                %error,
                workspace_id,
                "reading a checkout's progress failed"
            );
            return;
        }
        Err(error) => {
            tracing::debug!(
                %error,
                workspace_id,
                "the checkout progress read did not finish"
            );
            return;
        }
    };
    let current = CheckoutObservation {
        head: progress.head,
        ahead: progress.ahead,
        subject: progress.subject,
    };
    let transitions = checkout_transitions(observed.get(workspace_id), &current);
    observed.insert(workspace_id.to_owned(), current.clone());
    for transition in transitions {
        let Some(head) = current.head.as_deref() else {
            continue;
        };
        match transition {
            CheckoutTransition::Committed => {
                runtime
                    .notify_checkout_committed(
                        workspace_id,
                        thread_id,
                        &workspace.branch_name,
                        head,
                        current.subject.as_deref(),
                    )
                    .await;
            }
            CheckoutTransition::Pushed => {
                runtime
                    .notify_checkout_pushed(workspace_id, thread_id, &workspace.branch_name, head)
                    .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use braid_core::config::{HostConfig, OpenCodeMcpPolicy};
    use braid_core::ports::AGENT_TEAM_PLUGIN_KEY;
    use braid_plugins::PluginService;
    use tempfile::tempdir;

    use super::{
        CheckoutObservation, CheckoutTransition, catalog_retry_delays, checkout_transitions,
        opencode_adapter, plugin_service_config_from, resolve_plugins_root_from,
    };

    fn create_catalog_marker(plugins_root: &Path) {
        let catalog_dir = plugins_root.join("catalog");
        fs::create_dir_all(&catalog_dir).expect("create catalog dir");
        fs::write(catalog_dir.join("braid-catalog.json"), "{}").expect("write catalog marker");
    }

    fn copy_dir_all(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create target dir");
        for entry in fs::read_dir(src).expect("read source dir") {
            let entry = entry.expect("dir entry");
            let from = entry.path();
            let to = dst.join(entry.file_name());
            let file_type = entry.file_type().expect("file type");
            if file_type.is_dir() {
                copy_dir_all(&from, &to);
            } else {
                fs::copy(&from, &to).expect("copy file");
                let permissions = fs::metadata(&from).expect("src metadata").permissions();
                fs::set_permissions(&to, permissions).expect("copy permissions");
            }
        }
    }

    #[test]
    fn catalog_retry_delays_are_bounded_and_increasing() {
        let delays = catalog_retry_delays();
        assert!(
            !delays.is_empty() && delays.len() <= 8,
            "the retry schedule must be bounded: {delays:?}"
        );
        assert!(
            delays.windows(2).all(|pair| pair[0] < pair[1]),
            "each retry must wait longer than the previous one: {delays:?}"
        );
        assert_eq!(delays.last().copied(), Some(Duration::from_secs(16)));
    }

    fn observation(head: Option<&str>, ahead: u32) -> CheckoutObservation {
        CheckoutObservation {
            head: head.map(str::to_owned),
            ahead,
            subject: None,
        }
    }

    #[test]
    fn first_sighting_only_records() {
        let current = observation(Some("aaa"), 2);
        assert_eq!(checkout_transitions(None, &current), Vec::new());
    }

    #[test]
    fn a_changed_head_is_a_commit() {
        let previous = observation(Some("aaa"), 2);
        let current = observation(Some("bbb"), 2);
        assert_eq!(
            checkout_transitions(Some(&previous), &current),
            vec![CheckoutTransition::Committed]
        );
    }

    #[test]
    fn commits_ahead_reaching_zero_is_a_push() {
        let previous = observation(Some("aaa"), 2);
        let current = observation(Some("aaa"), 0);
        assert_eq!(
            checkout_transitions(Some(&previous), &current),
            vec![CheckoutTransition::Pushed]
        );
    }

    #[test]
    fn a_commit_that_is_already_pushed_reports_both() {
        let previous = observation(Some("aaa"), 2);
        let current = observation(Some("bbb"), 0);
        assert_eq!(
            checkout_transitions(Some(&previous), &current),
            vec![CheckoutTransition::Committed, CheckoutTransition::Pushed]
        );
    }

    #[test]
    fn an_unchanged_observation_reports_nothing() {
        let previous = observation(Some("aaa"), 2);
        let current = observation(Some("aaa"), 2);
        assert_eq!(checkout_transitions(Some(&previous), &current), Vec::new());
    }

    #[test]
    fn the_opencode_adapter_carries_the_configured_mcp_policy() {
        for policy in [
            OpenCodeMcpPolicy::RemoteOnly,
            OpenCodeMcpPolicy::Inherit,
            OpenCodeMcpPolicy::Off,
        ] {
            let config = HostConfig {
                opencode_mcp: policy,
                ..HostConfig::default()
            };
            let adapter = opencode_adapter(
                &config,
                PathBuf::from("/tmp/braid-managed"),
                Default::default(),
                None,
            );
            assert_eq!(
                adapter.mcp_policy(),
                policy,
                "the assembly must pass the configured MCP policy to the adapter"
            );
        }
    }

    #[test]
    fn resolve_plugins_root_discovers_macos_bundled_resources_from_resources_bin_sidecar() {
        let tmp = tempdir().expect("tempdir");
        let resources = tmp
            .path()
            .join("Braid.app")
            .join("Contents")
            .join("Resources");
        let plugins_root = resources.join("plugins");
        create_catalog_marker(&plugins_root);
        let sidecar = resources.join("bin").join("braid-desktop-host");
        fs::create_dir_all(sidecar.parent().expect("bin dir")).expect("create bin dir");
        let empty_cwd = tmp.path().join("outside-cwd");
        fs::create_dir_all(&empty_cwd).expect("create cwd");

        let resolved = resolve_plugins_root_from(None, None, Some(empty_cwd), Some(sidecar));
        assert_eq!(resolved.as_deref(), Some(plugins_root.as_path()));
    }

    #[test]
    fn resolve_plugins_root_discovers_macos_bundled_resources_from_macos_executable() {
        let tmp = tempdir().expect("tempdir");
        let contents = tmp.path().join("Braid.app").join("Contents");
        let plugins_root = contents.join("Resources").join("plugins");
        create_catalog_marker(&plugins_root);
        let executable = contents.join("MacOS").join("Braid");
        fs::create_dir_all(executable.parent().expect("macos dir")).expect("create macos dir");

        let resolved = resolve_plugins_root_from(None, None, None, Some(executable));
        assert_eq!(resolved.as_deref(), Some(plugins_root.as_path()));
    }

    #[test]
    fn resolve_plugins_root_requires_official_catalog_file() {
        let tmp = tempdir().expect("tempdir");
        let resources = tmp
            .path()
            .join("Braid.app")
            .join("Contents")
            .join("Resources");
        fs::create_dir_all(resources.join("plugins")).expect("create plugins dir without catalog");
        let sidecar = resources.join("bin").join("braid-desktop-host");
        fs::create_dir_all(sidecar.parent().expect("bin dir")).expect("create bin dir");

        let resolved = resolve_plugins_root_from(None, None, None, Some(sidecar));
        assert_eq!(resolved, None);
    }

    #[test]
    fn resolve_plugins_root_respects_priority_and_falls_back_from_invalid_env() {
        let tmp = tempdir().expect("tempdir");
        let resources = tmp
            .path()
            .join("Braid.app")
            .join("Contents")
            .join("Resources");
        let bundled_plugins = resources.join("plugins");
        create_catalog_marker(&bundled_plugins);
        let sidecar = resources.join("bin").join("braid-desktop-host");
        fs::create_dir_all(sidecar.parent().expect("bin dir")).expect("create bin dir");

        let invalid_env = tmp.path().join("missing-env-plugins");
        let resolved_fallback =
            resolve_plugins_root_from(None, Some(invalid_env), None, Some(sidecar.clone()));
        assert_eq!(
            resolved_fallback.as_deref(),
            Some(bundled_plugins.as_path())
        );

        let valid_env = tmp.path().join("env-plugins");
        create_catalog_marker(&valid_env);
        let resolved_env =
            resolve_plugins_root_from(None, Some(valid_env.clone()), None, Some(sidecar));
        assert_eq!(resolved_env.as_deref(), Some(valid_env.as_path()));
    }

    #[tokio::test]
    async fn bundled_resources_plugins_bootstraps_agent_team_and_keeps_dismissed() {
        let tmp = tempdir().expect("tempdir");
        let resources = tmp
            .path()
            .join("Braid.app")
            .join("Contents")
            .join("Resources");
        let bundled_plugins = resources.join("plugins");
        let repo_plugins = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("plugins");
        copy_dir_all(&repo_plugins, &bundled_plugins);

        let sidecar = resources.join("bin").join("braid-desktop-host");
        fs::create_dir_all(sidecar.parent().expect("bin dir")).expect("create bin dir");
        let empty_cwd = tmp.path().join("isolated-cwd");
        fs::create_dir_all(&empty_cwd).expect("create cwd");
        let data_dir = tmp.path().join("data");

        let config = plugin_service_config_from(
            &data_dir,
            None,
            None,
            Some(empty_cwd.clone()),
            Some(sidecar.clone()),
        );
        let expected_catalog = bundled_plugins.join("catalog").join("braid-catalog.json");
        assert_eq!(config.catalog_paths, vec![expected_catalog.clone()]);

        let first = PluginService::new(config)
            .await
            .expect("boot plugin service from bundled resources");
        let listed = first.list_plugins().await.expect("list plugins");
        assert_eq!(
            listed.catalog_sources,
            vec![expected_catalog.to_string_lossy().to_string()]
        );
        assert_eq!(
            listed.plugins.len(),
            3,
            "expected 3 official marketplace plugins"
        );
        assert!(
            first.is_plugin_active(AGENT_TEAM_PLUGIN_KEY),
            "first startup must bootstrap and activate braid.agent-team"
        );

        first
            .uninstall(AGENT_TEAM_PLUGIN_KEY, false)
            .await
            .expect("uninstall agent-team");
        assert!(!first.is_plugin_active(AGENT_TEAM_PLUGIN_KEY));
        drop(first);

        let second_config =
            plugin_service_config_from(&data_dir, None, None, Some(empty_cwd), Some(sidecar));
        let second = PluginService::new(second_config)
            .await
            .expect("restart plugin service after uninstall");
        assert!(
            !second.is_plugin_active(AGENT_TEAM_PLUGIN_KEY),
            "uninstalled agent-team must remain dismissed on restart"
        );
        let after_restart = second
            .list_plugins()
            .await
            .expect("list plugins after restart");
        let agent_team = after_restart
            .plugins
            .iter()
            .find(|item| item.qualified_key == AGENT_TEAM_PLUGIN_KEY)
            .expect("agent-team stays listed in marketplace catalog");
        assert!(!agent_team.installed);
        assert!(!agent_team.enabled);
    }
}
