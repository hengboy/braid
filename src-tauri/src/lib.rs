//! Braid desktop shell.
//!
//! The desktop binary is a thin host: it starts the same embedded local Braid server the
//! headless CLI runs, holds its loopback endpoint and in-memory credential in process, and
//! exposes only the small set of native IPC commands the workbench needs. Persistence,
//! authentication, provider dispatch and the wire protocol all stay in the shared crates.

pub mod commands;
pub mod logging;
pub mod secret;
pub mod tray;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use braid_adapters::acp::AcpAdapter;
use braid_adapters::maintenance::ProviderMaintenanceService;
use braid_adapters::opencode::OpenCodeAdapter;
use braid_adapters::process::WatchdogTimeouts;
use braid_adapters::registry::{AdapterRegistry, RuntimeLimits as AdapterRuntimeLimits};
use braid_core::HostConfig;
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::host_registry::HostRegistry;
use braid_core::ports::{
    ProviderAdapter, ProviderMaintenance, ProviderRegistry, QuickActionRunnerPort, SecretStore,
};
use braid_core::runtime::{
    ActiveRunSupervisor, Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts,
};
use braid_core::storage::{Storage, StorageConfig, default_data_dir};
use braid_git::{
    GitDiffService, GitForgeReadService, GitPullRequestService, GitWorkspace, GitWorkspaceConfig,
    WorkspaceWatcher, WorkspaceWatcherConfig,
};
use braid_protocol::host::{HostCapabilities, HostDescriptor, HostKind};
use braid_protocol::{MIN_COMPATIBLE_PROTOCOL, PROTOCOL_VERSION};
use braid_pty::{PtyManager, PtyManagerConfig};
use braid_server::{ServerCollaborators, ServerConfig, ServerHandle, ServerState, serve};
use serde::{Deserialize, Serialize};
use tauri::Manager;

/// Upper bound on provider probing before the listener is announced.
const PROBE_BUDGET: Duration = Duration::from_secs(4);
/// Upper bound on embedded startup, including database migration and provider probing.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Browser origins the desktop webview may present to the control channel.
const TAURI_ORIGINS: [&str; 2] = ["tauri://localhost", "http://tauri.localhost"];
/// Installed location of the optional Claude Agent SDK bridge relative to the data directory.
const SDK_BRIDGE_RELATIVE_PATH: &str = "tools/sdk-bridge/braid-sdk-bridge";

/// Everything a webview needs to reach the embedded host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalHostEndpoint {
    /// Stable identifier of this host, persisted with its data directory.
    pub host_id: String,
    /// Authenticated JSON-RPC control channel URL.
    pub ws_url: String,
    /// HTTP data plane base URL.
    pub http_url: String,
    /// Ephemeral bearer credential; it lives only in process memory.
    pub session_token: String,
}

/// Interval and timeout budgets the embedded host applies to its background work.
///
/// The values come from `config.toml` and are mirrored into the runtime's outbox and
/// maintenance loops and into the adapter watchdog and idle-subprocess reaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeLimits {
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
    /// Age at which a completed idle subprocess is reaped, in seconds.
    pub idle_process_reap_secs: u64,
}

impl RuntimeLimits {
    fn from_config(config: &HostConfig) -> Self {
        Self {
            outbox_poll_interval_ms: config.outbox_poll_interval_ms,
            maintenance_interval_secs: config.maintenance_interval_secs,
            watchdog_streaming_timeout_secs: config.watchdog_streaming_timeout_secs,
            watchdog_reasoning_timeout_secs: config.watchdog_reasoning_timeout_secs,
            watchdog_tool_timeout_secs: config.watchdog_tool_timeout_secs,
            idle_process_reap_secs: config.idle_process_reap_secs,
        }
    }

    /// Project the configured budgets onto the shared watchdog and reaper settings.
    fn adapter_limits(self) -> AdapterRuntimeLimits {
        AdapterRuntimeLimits {
            watchdog: WatchdogTimeouts {
                streaming: Duration::from_secs(self.watchdog_streaming_timeout_secs),
                reasoning: Duration::from_secs(self.watchdog_reasoning_timeout_secs),
                tool_running: Duration::from_secs(self.watchdog_tool_timeout_secs),
            },
            idle_reap: Duration::from_secs(self.idle_process_reap_secs),
        }
    }
}

/// Whether an exit request may proceed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitAction {
    /// Keep the application running; the host stays serving.
    Block,
    /// Let the application exit; the host is shut down first.
    Allow,
}

/// Origins the embedded server accepts, including the Vite dev servers in debug builds.
pub fn allowed_origins() -> Vec<String> {
    let mut origins: Vec<String> = TAURI_ORIGINS
        .iter()
        .map(|origin| (*origin).to_owned())
        .collect();
    #[cfg(debug_assertions)]
    {
        origins.push("http://localhost:5173".to_owned());
        origins.push("http://127.0.0.1:5173".to_owned());
    }
    origins
}

/// Merge the built-in origins with the ones configured for this host, dropping duplicates.
fn merge_origins(configured: &[String]) -> Vec<String> {
    let mut origins = allowed_origins();
    for origin in configured {
        if !origins.contains(origin) {
            origins.push(origin.clone());
        }
    }
    origins
}

/// Decide whether an exit request is blocked by an active turn.
///
/// An active turn keeps the host alive unless the user explicitly confirmed the exit; an idle
/// host always allows the exit.
pub fn decide_exit_request(has_active_turn: bool, confirmed: bool) -> ExitAction {
    if has_active_turn && !confirmed {
        ExitAction::Block
    } else {
        ExitAction::Allow
    }
}

/// Apply an exit request to `handle`, shutting the embedded host down when the exit is allowed.
///
/// A live terminal blocks an unconfirmed exit exactly like an active turn, because closing the
/// window would otherwise kill a command the operator is still watching.
pub async fn handle_exit_request(
    handle: &LocalHostHandle,
    has_active_turn: bool,
    confirmed: bool,
) -> ExitAction {
    let busy = has_active_turn || handle.has_running_pty().await;
    let action = decide_exit_request(busy, confirmed);
    if action == ExitAction::Allow {
        handle.shutdown().await;
    }
    action
}

/// Apply an application-exit event, asking `confirm` before stopping busy work.
///
/// A host with no active turn and no live terminal shuts down without prompting. A busy host asks
/// the operator once per attempt: a declined prompt keeps the host serving, so a later attempt
/// prompts again. `confirm` is injected so tests can script the answer without a native dialog.
///
/// The shutdown itself remembers the decision, so a repeated request after a confirmed exit
/// passes through without prompting a second time.
pub async fn handle_exit_event<F>(
    handle: &LocalHostHandle,
    has_active_turn: bool,
    confirm: &F,
) -> ExitAction
where
    F: Fn() -> bool + ?Sized,
{
    if handle.runtime_is_shutdown() {
        return ExitAction::Allow;
    }
    let busy = has_active_turn || handle.has_running_pty().await;
    tracing::debug!(busy, "desktop exit requested");
    if busy && !confirm() {
        return ExitAction::Block;
    }
    handle.shutdown().await;
    ExitAction::Allow
}

/// Ask the operator to confirm leaving while a turn or terminal session is still running.
pub(crate) fn confirm_busy_exit() -> bool {
    rfd::MessageDialog::new()
        .set_title("Braid is still working")
        .set_description("A turn or terminal session is still running. Quit Braid and stop it?")
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

/// Shutdown signal and worker thread of one embedded host.
struct HostService {
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<Result<()>>>,
}

/// Everything the parent thread needs to expose the started host.
struct StartedHost {
    endpoint: LocalHostEndpoint,
    descriptor: HostDescriptor,
    limits: RuntimeLimits,
    origins: Vec<String>,
    storage: Storage,
    pty: Arc<PtyManager>,
    allowed_project_roots: Vec<PathBuf>,
    data_dir: PathBuf,
}

/// Handle to the embedded local host started for this process.
pub struct LocalHostHandle {
    endpoint: LocalHostEndpoint,
    descriptor: HostDescriptor,
    limits: RuntimeLimits,
    origins: Vec<String>,
    storage: Storage,
    pty: Arc<PtyManager>,
    secret_store: Arc<dyn SecretStore>,
    allowed_project_roots: Vec<PathBuf>,
    data_dir: PathBuf,
    runtime_shutdown: AtomicBool,
    service: Mutex<Option<HostService>>,
}

impl LocalHostHandle {
    /// The endpoint and in-memory credential the webview should use.
    pub fn endpoint(&self) -> LocalHostEndpoint {
        self.endpoint.clone()
    }

    /// Host identity and capabilities the embedded server advertises.
    pub fn descriptor(&self) -> HostDescriptor {
        self.descriptor.clone()
    }

    /// Interval and timeout budgets applied to this host.
    pub fn runtime_limits(&self) -> RuntimeLimits {
        self.limits
    }

    /// Origins the embedded server accepts, including any configured extras.
    pub fn allowed_origins(&self) -> Vec<String> {
        self.origins.clone()
    }

    /// Credential store injected into this host.
    ///
    /// The store is never used for the ephemeral desktop session token, which stays in memory.
    pub fn secret_store(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.secret_store)
    }

    /// Project roots and data directory that bound native editor launches.
    ///
    /// The native editor command resolves a requested path against this sandbox, so the webview
    /// can only hand the host paths it would also be allowed to browse and register.
    pub fn editor_sandbox(&self) -> (Vec<PathBuf>, PathBuf) {
        (self.allowed_project_roots.clone(), self.data_dir.clone())
    }

    /// Whether the turn runtime has been shut down.
    pub fn runtime_is_shutdown(&self) -> bool {
        self.runtime_shutdown.load(Ordering::SeqCst)
    }

    /// Whether any turn is currently preparing, running or waiting for an approval.
    pub async fn has_active_turn(&self) -> bool {
        self.storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM proj_turns \
                 WHERE status IN ('preparing', 'running', 'waiting_approval')",
            )
            .await
            .unwrap_or(0)
            > 0
    }

    /// Whether any workspace still has a terminal whose child is alive.
    ///
    /// A session that already exited keeps its replay buffer but no longer holds the exit guard,
    /// so closing a window never waits on a finished command.
    pub async fn has_running_pty(&self) -> bool {
        let workspaces = self
            .storage
            .read_string_column("SELECT workspace_id FROM proj_workspaces")
            .await
            .unwrap_or_default();
        for workspace_id in workspaces {
            if self
                .pty
                .has_running_pty(&workspace_id)
                .await
                .unwrap_or(false)
            {
                return true;
            }
        }
        false
    }

    /// Stop accepting requests, cancel supervised turns and release the listener.
    ///
    /// Calling it more than once is a no-op, so the quit menu item and the application exit can
    /// call it without racing each other.
    pub async fn shutdown(&self) {
        let service = {
            let mut slot = self
                .service
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            slot.take()
        };
        if let Some(mut service) = service {
            if let Some(signal) = service.shutdown.take() {
                let _ = signal.send(());
            }
            if let Some(thread) = service.thread.take() {
                if tokio::runtime::Handle::try_current().is_ok() {
                    let _ = tokio::task::spawn_blocking(move || thread.join()).await;
                } else {
                    let _ = thread.join();
                }
            }
        }
        self.runtime_shutdown.store(true, Ordering::SeqCst);
    }
}

/// Start the embedded host in `data_dir` and return once its loopback listener is bound.
///
/// The host runs on its own worker thread and runtime, so this function can be called from a
/// plain `main`, a Tauri setup hook or an async test without requiring a webview. Startup
/// reconciliation of turns that survived a crash completes before the listener accepts a client.
/// A malformed or zero-interval `config.toml` fails closed before the listener binds.
pub fn start_local_host(data_dir: PathBuf) -> std::result::Result<LocalHostHandle, String> {
    let store = secret::native_store()
        .map(|store| Arc::new(store) as Arc<dyn SecretStore>)
        .map_err(|error| format!("initialize the desktop credential store: {error}"))?;
    start_local_host_with_secret_store(data_dir, store)
}

/// Start the embedded host with an explicit credential store.
///
/// The injected store is the one reachable through the returned handle; it is not consulted for
/// the ephemeral session token, which is generated fresh for this process.
pub fn start_local_host_with_secret_store(
    data_dir: PathBuf,
    secret_store: Arc<dyn SecretStore>,
) -> std::result::Result<LocalHostHandle, String> {
    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<std::result::Result<StartedHost, String>>(1);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();

    let host_secrets = Arc::clone(&secret_store);
    let thread = std::thread::Builder::new()
        .name("braid-local-host".to_owned())
        .spawn(move || -> Result<()> {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("build the embedded host runtime")?;
            runtime.block_on(async move {
                let (started, server, runtime_handle, pty, watcher, bridge) =
                    match start_host(data_dir, host_secrets).await {
                        Ok(parts) => parts,
                        Err(error) => {
                            let _ = ready_tx.send(Err(format!("{error:#}")));
                            return Ok(());
                        }
                    };
                if ready_tx.send(Ok(started)).is_err() {
                    return Ok(());
                }
                let _ = shutdown_rx.await;
                bridge.abort();
                server.shutdown().await;
                runtime_handle.shutdown().await;
                pty.shutdown().await;
                drop(watcher);
                Ok(())
            })
        })
        .map_err(|error| format!("spawn embedded host thread: {error}"))?;

    match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
        Ok(Ok(started)) => Ok(LocalHostHandle {
            endpoint: started.endpoint,
            descriptor: started.descriptor,
            limits: started.limits,
            origins: started.origins,
            storage: started.storage,
            pty: started.pty,
            secret_store,
            allowed_project_roots: started.allowed_project_roots,
            data_dir: started.data_dir,
            runtime_shutdown: AtomicBool::new(false),
            service: Mutex::new(Some(HostService {
                shutdown: Some(shutdown_tx),
                thread: Some(thread),
            })),
        }),
        Ok(Err(message)) => {
            let _ = thread.join();
            Err(message)
        }
        Err(error) => {
            drop(shutdown_tx);
            let _ = thread.join();
            Err(format!("embedded host did not start: {error}"))
        }
    }
}

/// Assemble and bind the embedded host on the calling runtime.
async fn start_host(
    data_dir: PathBuf,
    secret_store: Arc<dyn SecretStore>,
) -> Result<(
    StartedHost,
    ServerHandle,
    RuntimeHandle,
    Arc<PtyManager>,
    Arc<WorkspaceWatcher>,
    tokio::task::JoinHandle<()>,
)> {
    let config = HostConfig::load_from(&HostConfig::path_in(&data_dir))
        .context("load the host configuration")?;
    let limits = RuntimeLimits::from_config(&config);
    let max_attachment_bytes = config.max_attachment_bytes;
    // The bridge is optional: an enabled setting without an installed executable keeps the
    // adapter unregistered, and the advertised capability follows the same condition so the
    // descriptor never claims a provider the registry does not own.
    let sdk_bridge_path = config
        .sdk_bridge_path
        .clone()
        .unwrap_or_else(|| data_dir.join(SDK_BRIDGE_RELATIVE_PATH));
    let supports_sdk_bridge = config.sdk_bridge_enabled && sdk_bridge_path.is_file();
    let allowed_project_roots = config.allowed_project_roots.clone();
    let default_projects_dir = config.projects_directory.clone();
    let lightweight_generation_timeout =
        Duration::from_secs(config.lightweight_generation_timeout_secs);

    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.clone(),
        ..StorageConfig::default()
    })
    .await
    .context("open the host database")?;
    let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
    let blobs = BlobStore::new(data_dir.join("blobs"));
    let mut identity =
        HostIdentity::load_or_create(&data_dir.join("host.json")).context("load host identity")?;
    if let Some(display_name) = config.display_name.clone() {
        identity.display_name = display_name;
    }

    // The desktop credential never touches disk: a fresh 256-bit token is generated for this
    // process and handed to the webview through native IPC.
    let session_token = TokenService::generate_token();
    let tokens = TokenService::with_memory_token(storage.clone(), &session_token);

    let registry = {
        // A configured server URL attaches OpenCode to a running server; without one the adapter
        // launches its own CLI and probes it like any other provider. The explicitly built adapters
        // receive the same configured per-turn budgets as the registry's own defaults.
        let adapter_limits = limits.adapter_limits();
        let watchdog = adapter_limits.watchdog;
        let mut adapters: Vec<Arc<dyn ProviderAdapter>> = vec![match &config.opencode_server_url {
            Some(url) => Arc::new(
                OpenCodeAdapter::new()
                    .with_server_url(url.clone())
                    .with_watchdog_timeouts(
                        watchdog.streaming,
                        watchdog.reasoning,
                        watchdog.tool_running,
                    ),
            ),
            None => Arc::new(OpenCodeAdapter::new().with_watchdog_timeouts(
                watchdog.streaming,
                watchdog.reasoning,
                watchdog.tool_running,
            )),
        }];
        for agent in &config.acp_agents {
            // The registry keys a provider by a `'static` id, so each configured agent id is
            // interned once for the lifetime of the host instead of being rebuilt per turn.
            let provider_id: &'static str = Box::leak(agent.agent_id.clone().into_boxed_str());
            adapters.push(Arc::new(
                AcpAdapter::new(provider_id, agent.clone()).with_watchdog_timeouts(
                    watchdog.streaming,
                    watchdog.reasoning,
                    watchdog.tool_running,
                ),
            ));
        }
        Arc::new(
            AdapterRegistry::with_providers(adapters)
                .with_sdk_bridge(config.sdk_bridge_enabled, Some(sdk_bridge_path.clone()))
                .with_runtime_limits(adapter_limits),
        )
    };
    if tokio::time::timeout(PROBE_BUDGET, registry.discover())
        .await
        .is_err()
    {
        let registry = Arc::clone(&registry);
        tokio::spawn(async move {
            registry.discover().await;
        });
        tracing::warn!(
            "provider probing exceeded its startup budget; the descriptor will refresh in the background"
        );
    }
    let providers: Arc<dyn ProviderRegistry> = registry;

    // Provider maintenance shares the registry the runtime dispatches through, so a post-update
    // probe observes the CLI that was just replaced.
    let provider_maintenance: Arc<dyn ProviderMaintenance> = Arc::new(
        ProviderMaintenanceService::production(Arc::clone(&providers)),
    );

    let trust_store_path = data_dir.join("trusted_actions.json");
    let pty = Arc::new(PtyManager::new(PtyManagerConfig {
        max_sessions: usize::try_from(config.max_pty_sessions)
            .unwrap_or(usize::MAX)
            .max(1),
        ..PtyManagerConfig::default()
    }));
    let watcher = Arc::new(WorkspaceWatcher::new(WorkspaceWatcherConfig {
        max_watchers: usize::try_from(config.max_watchers)
            .unwrap_or(usize::MAX)
            .max(1),
    }));
    let ports = RuntimePorts {
        git: Arc::new(GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: config.worktrees_directory.clone(),
            previous_worktrees_roots: config.previous_worktrees_directories.clone(),
        })),
        watcher: watcher.clone(),
        quick_action: pty.clone(),
        pull_request: Arc::new(GitPullRequestService::new()),
        forge: Arc::new(GitForgeReadService::new()),
    };

    let runtime_handle = Runtime::spawn_with_ports(
        storage.clone(),
        Arc::clone(&providers),
        blobs.clone(),
        RuntimeConfig {
            outbox_poll_interval: Duration::from_millis(limits.outbox_poll_interval_ms),
            maintenance_interval: Duration::from_secs(limits.maintenance_interval_secs),
            checkpoint_max_file_bytes: config.checkpoint_max_file_bytes,
            checkpoint_max_untracked: config.checkpoint_max_untracked,
            checkpoint_max_count: config.checkpoint_max_count,
            checkpoint_max_age_days: config.checkpoint_max_age_days,
            trust_store_path: trust_store_path.clone(),
            lightweight_generation_timeout,
            ..RuntimeConfig::default()
        },
        ports.clone(),
    )
    .await
    .context("start the turn runtime")?;

    // A client must never observe a turn that no process is running any more.
    ActiveRunSupervisor::reconcile_startup(&storage, &runtime_handle.bus())
        .await
        .context("reconcile turns that survived a crash")?;

    // The embedded host mirrors disk changes onto every thread bound to the changed workspace.
    // Shutdown aborts the bridge before the runtime it publishes to stops.
    let bridge = {
        let storage = storage.clone();
        let bus = runtime_handle.bus();
        let mut changes = watcher.subscribe();
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(change) => {
                        match storage
                            .list_thread_ids_by_workspace(&change.workspace_id)
                            .await
                        {
                            Ok(thread_ids) => bus
                                .publish_workspace_files_changed(&change.workspace_id, &thread_ids),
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
    };

    let origins = merge_origins(&config.allowed_origins);
    let descriptor = host_descriptor(
        &identity,
        providers.as_ref(),
        max_attachment_bytes,
        supports_sdk_bridge,
        !allowed_project_roots.is_empty(),
    );
    let config = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        web_dist: None,
        allowed_origins: origins.clone(),
        allow_non_loopback: false,
        pairing_required: false,
        host_kind: HostKind::LocalEmbedded,
    };
    let host_id = identity.host_id.clone();
    // Only the embedded desktop host administers the federation, so its peer registry is always
    // present and keeps tokens in the same keyring store as the rest of the shell.
    let host_registry = Arc::new(HostRegistry::new(
        storage.clone(),
        Arc::clone(&secret_store),
    ));
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens,
        pairing,
        blobs,
        runtime_handle.clone(),
        providers,
        identity,
        config,
        ServerCollaborators {
            pty: pty.clone(),
            diff: GitDiffService::new(),
            ports,
            trust_store_path,
            max_attachment_bytes,
            host_registry: Some(host_registry),
            allowed_project_roots: allowed_project_roots.clone(),
            default_projects_dir: default_projects_dir.clone(),
            data_dir: data_dir.clone(),
            supports_sdk_bridge,
            lightweight_generation_timeout,
            provider_maintenance: Some(provider_maintenance),
            ..ServerCollaborators::default()
        },
    );
    let server = serve(state)
        .await
        .context("bind the embedded host listener")?;
    let addr = server.addr();
    let endpoint = LocalHostEndpoint {
        host_id,
        ws_url: format!("ws://{addr}/ws/rpc"),
        http_url: format!("http://{addr}"),
        session_token,
    };
    let started = StartedHost {
        endpoint,
        descriptor,
        limits,
        origins,
        storage,
        pty: pty.clone(),
        allowed_project_roots,
        data_dir,
    };
    Ok((started, server, runtime_handle, pty, watcher, bridge))
}

/// Describe the embedded host the same way the WebSocket handshake does.
fn host_descriptor(
    identity: &HostIdentity,
    providers: &dyn ProviderRegistry,
    max_attachment_bytes: u64,
    supports_sdk_bridge: bool,
    supports_remote_fs: bool,
) -> HostDescriptor {
    HostDescriptor {
        host_id: identity.host_id.clone(),
        display_name: identity.display_name.clone(),
        kind: HostKind::LocalEmbedded,
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        server_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: PROTOCOL_VERSION,
        min_compatible_protocol: MIN_COMPATIBLE_PROTOCOL,
        available_providers: providers.summaries(),
        capabilities: HostCapabilities {
            supports_pty: true,
            supports_steering: true,
            supports_queued_messages: true,
            supports_paginated_diff: true,
            supports_attachments: true,
            max_attachment_bytes,
            supports_sdk_bridge,
            supports_remote_fs,
            supports_diagnostics: true,
            supports_pr_sync: true,
            supports_issue_sync: true,
            supports_handoff: true,
        },
    }
}

/// Run the Tauri application that hosts the embedded local server.
pub fn run() {
    let data_dir = default_data_dir();
    if let Err(error) = logging::init_for_data_dir(&data_dir) {
        eprintln!("desktop file logging is unavailable: {error}");
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(move |app| {
            let handle = start_local_host(data_dir.clone()).map_err(std::io::Error::other)?;
            let store = handle.secret_store();
            app.manage(handle);
            app.manage(store);
            // The tray is presentation only: it announces the pending-approval count the badge
            // command pushes and shows the status menu the workbench publishes, while providers,
            // credentials and persistence stay in the host.
            let empty_state = tray::TrayMenuState::default();
            let menu = tray::build_tray_menu(app.handle(), &empty_state)?;
            app.manage(tray::TrayMenuCache::seeded(tray::menu_signature(
                &empty_state.bounded(),
            )));
            let mut tray = tauri::tray::TrayIconBuilder::with_id("braid")
                .tooltip(commands::tray_badge(None).1)
                .menu(&menu)
                .on_menu_event(|app, event| {
                    crate::tray::handle_menu_event(app, event.id().as_ref());
                });
            #[cfg(target_os = "macos")]
            {
                // A template image is drawn by macOS in the current menu bar foreground color
                // (black on a light bar, white on a dark one), so the artwork stays white on a
                // transparent background here.
                let icon =
                    tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png"))
                        .map_err(|error| {
                        std::io::Error::other(format!(
                            "tray template icon could not be decoded: {error}"
                        ))
                    })?;
                tray = tray.icon(icon).icon_as_template(true);
            }
            #[cfg(not(target_os = "macos"))]
            {
                if let Some(icon) = app.default_window_icon().cloned() {
                    tray = tray.icon(icon);
                }
            }
            tray.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_local_host_endpoint,
            commands::pick_directory,
            commands::open_in_external_editor,
            commands::reveal_in_file_manager,
            commands::window_control,
            commands::update_tray_badge,
            commands::update_tray_menu,
            commands::desktop_environment
        ])
        .on_window_event(|window, event| {
            let tauri::WindowEvent::CloseRequested { api, .. } = event else {
                return;
            };
            // Closing the window only hides the shell: the host keeps serving, running turns keep
            // streaming and terminals stay listed, so the tray menu and Dock can reveal it again.
            api.prevent_close();
            let _ = window.hide();
        })
        .build(tauri::generate_context!())
        .expect("failed to build the Braid desktop shell")
        .run(|app_handle, event| match event {
            tauri::RunEvent::ExitRequested { api, code, .. } => {
                let Some(handle) = app_handle.try_state::<LocalHostHandle>() else {
                    return;
                };
                // A programmatic exit carries an exit code and already is an operator decision.
                if code.is_some() {
                    tauri::async_runtime::block_on(handle.shutdown());
                    return;
                }
                let has_active_turn = tauri::async_runtime::block_on(handle.has_active_turn());
                let action = tauri::async_runtime::block_on(handle_exit_event(
                    &handle,
                    has_active_turn,
                    &confirm_busy_exit,
                ));
                if action == ExitAction::Block {
                    api.prevent_exit();
                }
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => tray::show_main_window(app_handle),
            tauri::RunEvent::Exit => {
                if let Some(handle) = app_handle.try_state::<LocalHostHandle>() {
                    tauri::async_runtime::block_on(handle.shutdown());
                }
            }
            _ => {}
        });
}
