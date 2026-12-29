//! Braid desktop sidecar host.
//!
//! The sidecar binary runs the same embedded local Braid server the headless CLI runs, holds its
//! loopback endpoint and in-memory credential in process, and exposes a stdin/stdout NDJSON
//! control channel to the Electron shell. During a desktop update the shell detaches the sidecar,
//! which stays alive without a client until the replacement Electron process reattaches over its
//! owner-only loopback control port. Persistence, authentication, provider dispatch and the wire
//! protocol all stay in the shared crates.

pub mod commands;
pub mod control;
pub mod logging;
pub mod notifications;
pub mod secret;
pub mod shell_path;

use braid_core::sync::MutexRecovery;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use braid_browser::{ElectronBridge, ElectronBrowserEngine};
use braid_core::auth::TokenService;
use braid_core::host_identity::HostIdentity;
use braid_core::host_registry::HostRegistry;
use braid_core::ports::{ProviderRegistry, QuickActionRunnerPort, SecretStore};
use braid_core::runtime::{Runtime, RuntimeHandle};
use braid_core::storage::{Storage, default_data_dir};
use braid_git::{GitDiffService, WorkspaceWatcher};
use braid_protocol::browser::BrowserCapabilities;
use braid_protocol::host::{HostCapabilities, HostDescriptor, HostKind};
use braid_protocol::{MIN_COMPATIBLE_PROTOCOL, PROTOCOL_VERSION};
use braid_pty::PtyManager;
use braid_server::assembly::{self, HostLimits, OpenedHostState};
use braid_server::{ServerCollaborators, ServerConfig, ServerHandle, ServerState, serve};
use serde::{Deserialize, Serialize};

/// Upper bound on embedded startup, including database migration and provider probing.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Browser origin the Electron renderer presents to the control channel.
const APP_ORIGINS: [&str; 1] = ["app://braid"];

/// Everything the renderer needs to reach the embedded host.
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
    /// Loopback HTTP relay all non-loopback renderer requests must use.
    #[serde(default)]
    pub proxy_url: String,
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
    let origins: Vec<String> = APP_ORIGINS
        .iter()
        .map(|origin| (*origin).to_owned())
        .collect();
    #[cfg(debug_assertions)]
    let origins = {
        let mut origins = origins;
        origins.push("http://localhost:5173".to_owned());
        origins.push("http://127.0.0.1:5173".to_owned());
        origins
    };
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

/// Apply an application-exit event, asking `confirm` before stopping work.
///
/// Every operator-initiated exit asks once through a native dialog, passing whether a turn or
/// terminal is still running. A declined prompt keeps the host serving, so a later attempt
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
    F: Fn(bool) -> bool + ?Sized,
{
    if handle.runtime_is_shutdown() {
        return ExitAction::Allow;
    }
    let busy = has_active_turn || handle.has_running_pty().await;
    tracing::debug!(busy, "desktop exit requested");
    if !confirm(busy) {
        return ExitAction::Block;
    }
    handle.shutdown().await;
    ExitAction::Allow
}

/// Shutdown signal and worker thread of one embedded host.
struct HostService {
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<Result<()>>>,
}

/// Everything the parent thread needs to expose the started host.
struct StartedHost {
    data_dir: PathBuf,
    endpoint: LocalHostEndpoint,
    descriptor: HostDescriptor,
    limits: HostLimits,
    origins: Vec<String>,
    storage: Storage,
    pty: Arc<PtyManager>,
    runtime: RuntimeHandle,
    browser_bridge: ElectronBridge,
}

/// Handle to the embedded local host started for this process.
pub struct LocalHostHandle {
    data_dir: PathBuf,
    endpoint: LocalHostEndpoint,
    descriptor: HostDescriptor,
    limits: HostLimits,
    origins: Vec<String>,
    storage: Storage,
    pty: Arc<PtyManager>,
    runtime: RuntimeHandle,
    browser_bridge: ElectronBridge,
    secret_store: Arc<dyn SecretStore>,
    runtime_shutdown: AtomicBool,
    service: Mutex<Option<HostService>>,
}

impl LocalHostHandle {
    /// Data directory this host was started with.
    pub fn data_dir(&self) -> &PathBuf {
        &self.data_dir
    }

    /// The endpoint and in-memory credential the renderer should use.
    pub fn endpoint(&self) -> LocalHostEndpoint {
        self.endpoint.clone()
    }

    /// Host identity and capabilities the embedded server advertises.
    pub fn descriptor(&self) -> HostDescriptor {
        self.descriptor.clone()
    }

    /// Interval and timeout budgets applied to this host.
    pub fn runtime_limits(&self) -> HostLimits {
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

    /// Cloneable runtime surface the desktop shell observes for native notifications.
    pub fn runtime(&self) -> RuntimeHandle {
        self.runtime.clone()
    }

    /// Shared bridge registration used by the Electron main process browser hub.
    pub fn browser_bridge(&self) -> ElectronBridge {
        self.browser_bridge.clone()
    }

    /// Host storage the shell reads for notification context labels.
    pub fn storage(&self) -> Storage {
        self.storage.clone()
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
    /// Calling it more than once is a no-op, so a repeated shutdown request and an EOF race
    /// cannot double-join the host thread.
    pub async fn shutdown(&self) {
        let service = {
            let mut slot = self.service.lock_or_recover();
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

/// Desktop notification surface handed to plugin sidecars.
///
/// A plugin `notifications:show` request becomes one `notification` event line on the stdio
/// control channel, which the Electron main process renders as a native notification.
struct DesktopNotificationSink {
    output: control::Output,
}

#[async_trait::async_trait]
impl braid_plugins::HostNotificationSink for DesktopNotificationSink {
    async fn notify(&self, _plugin_key: &str, title: &str, body: &str) -> Result<(), String> {
        let draft = notifications::NotificationDraftWire {
            title: title.to_owned(),
            body: body.to_owned(),
            sound: None,
        };
        self.output
            .write_value(&control::notification_event(&draft))
            .map_err(|error| format!("write notification event: {error}"))
    }
}

/// Start the embedded host in `data_dir` and return once its loopback listener is bound.
///
/// The host runs on its own worker thread and runtime, so this function can be called from a
/// plain `main` or an async test without requiring any shell. Startup reconciliation of turns that
/// survived a crash completes before the listener accepts a client. A malformed or zero-interval
/// `config.toml` fails closed before the listener binds.
pub fn start_local_host(data_dir: PathBuf) -> std::result::Result<LocalHostHandle, String> {
    start_local_host_with_notification_sink(data_dir, None)
}

/// Start the embedded host with a host notification sink for plugin sidecars.
pub fn start_local_host_with_notification_sink(
    data_dir: PathBuf,
    sink: Option<Arc<dyn braid_plugins::HostNotificationSink>>,
) -> std::result::Result<LocalHostHandle, String> {
    let store = secret::native_store()
        .map(|store| Arc::new(store) as Arc<dyn SecretStore>)
        .map_err(|error| format!("initialize the desktop credential store: {error}"))?;
    start_local_host_with_secret_store_and_sink(data_dir, store, sink)
}

/// Start the embedded host with an explicit credential store.
///
/// The injected store is the one reachable through the returned handle; it is not consulted for
/// the ephemeral session token, which is generated fresh for this process.
pub fn start_local_host_with_secret_store(
    data_dir: PathBuf,
    secret_store: Arc<dyn SecretStore>,
) -> std::result::Result<LocalHostHandle, String> {
    start_local_host_with_secret_store_and_sink(data_dir, secret_store, None)
}

/// Start the embedded host with an explicit credential store and optional notification sink.
fn start_local_host_with_secret_store_and_sink(
    data_dir: PathBuf,
    secret_store: Arc<dyn SecretStore>,
    notification_sink: Option<Arc<dyn braid_plugins::HostNotificationSink>>,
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
                let (started, server, runtime_handle, pty, watcher, bridge, catalog_forwarder) =
                    match start_host(data_dir, host_secrets, notification_sink).await {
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
                // Ordered teardown: stop publishers first, then the listener, the runtime, the
                // terminals and finally the workspace watcher.
                bridge.abort();
                catalog_forwarder.abort();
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
            data_dir: started.data_dir,
            endpoint: started.endpoint,
            descriptor: started.descriptor,
            limits: started.limits,
            origins: started.origins,
            storage: started.storage,
            pty: started.pty,
            runtime: started.runtime,
            browser_bridge: started.browser_bridge,
            secret_store,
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
    notification_sink: Option<Arc<dyn braid_plugins::HostNotificationSink>>,
) -> Result<(
    StartedHost,
    ServerHandle,
    RuntimeHandle,
    Arc<PtyManager>,
    Arc<WorkspaceWatcher>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
)> {
    let OpenedHostState {
        config,
        storage,
        pairing,
        blobs,
        identity,
        hooks,
        proxy,
    } = assembly::open_host_state(&data_dir).await?;
    let limits = HostLimits::from_config(&config);
    let max_attachment_bytes = config.max_attachment_bytes;
    let default_projects_dir = config.projects_directory.clone();
    let pairing_allowed_hosts = config.pairing_allowed_hosts.clone();
    let lightweight_generation_timeout =
        Duration::from_secs(config.lightweight_generation_timeout_secs);

    // The desktop credential never touches disk: a fresh 256-bit token is generated for this
    // process and handed to the Electron main process through the stdio handshake.
    let session_token = TokenService::generate_token();
    let tokens = TokenService::with_memory_token(storage.clone(), &session_token);

    let providers = assembly::build_providers(&config, &data_dir, limits, &proxy).await;

    // Provider maintenance shares the registry the runtime dispatches through, so a post-update
    // probe observes the CLI that was just replaced.
    let provider_maintenance = Arc::clone(&providers.maintenance);

    let trust_store_path = data_dir.join("trusted_actions.json");
    let pty = assembly::pty_manager(&config, &proxy);
    let watcher = assembly::workspace_watcher(&config);
    let ports = assembly::runtime_ports(&config, Arc::clone(&pty), Arc::clone(&watcher), &proxy);

    let cli_env = Arc::new(std::sync::RwLock::new(
        None::<braid_core::runtime::HostCliEnv>,
    ));
    let bridge_slots = assembly::plugin_host_bridge(storage.clone(), notification_sink);
    let bridge: Arc<dyn braid_plugins::HostBridge> = bridge_slots.bridge.clone();
    // Providers are ready before the plugin service is prepared, so a sidecar activate callback
    // can always reach `host.providers.list`.
    let _ = bridge_slots.providers.set(Arc::clone(&providers.providers));
    let plugin_service = assembly::prepare_plugin_service_with_bridge(&data_dir, None, bridge)
        .await
        .context("prepare the plugin service")?;
    let plugin_gate = Arc::new(assembly::PluginServiceGate::deferred());
    let mut runtime_config = assembly::runtime_config(
        &config,
        limits,
        &data_dir,
        identity.host_id.clone(),
        hooks,
        &proxy,
    );
    runtime_config.cli_env = Some(Arc::clone(&cli_env));
    runtime_config.plugin_gate = plugin_gate.clone();
    let runtime_handle = Runtime::spawn_with_ports(
        storage.clone(),
        Arc::clone(&providers.providers),
        blobs.clone(),
        runtime_config,
        ports.clone(),
    )
    .await
    .context("start the turn runtime")?;
    // Fill the runtime slot and bind the gate before starting sidecar activation, so activate
    // callbacks observe a ready bridge.
    let _ = bridge_slots.runtime.set(runtime_handle.clone());
    plugin_gate.bind(Arc::clone(&plugin_service));
    plugin_service
        .start()
        .await
        .context("start the plugin service")?;

    // A client must never observe a turn that no process is running any more; the combined pass
    // also restarts the newest turn of every thread that reconciliation marked interrupted.
    runtime_handle
        .reconcile_and_resume()
        .await
        .context("reconcile turns that survived a crash")?;

    // The embedded host mirrors disk changes onto every thread bound to the changed workspace.
    // Shutdown aborts the bridge before the runtime it publishes to stops.
    let bridge =
        assembly::spawn_workspace_bridge(storage.clone(), runtime_handle.clone(), &watcher);

    let origins = merge_origins(&config.allowed_origins);
    let config = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        web_dist: None,
        allowed_origins: origins.clone(),
        allow_non_loopback: false,
        pairing_required: false,
        host_kind: HostKind::LocalEmbedded,
        ws_delta_coalesce_ms: braid_server::config::DEFAULT_WS_DELTA_COALESCE_MS,
    };
    let host_id = identity.host_id.clone();
    // Every committed catalog change reaches the renderer as a host-scoped push, using the same
    // forwarder the headless entry point runs.
    let catalog_forwarder = assembly::spawn_catalog_forwarder(
        runtime_handle.clone(),
        Arc::clone(&providers.providers),
        host_id.clone(),
        providers.catalog_updates,
    );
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
        Arc::clone(&providers.providers),
        identity,
        config,
        ServerCollaborators {
            pty: Arc::clone(&pty),
            diff: GitDiffService::new(),
            ports,
            trust_store_path,
            max_attachment_bytes,
            host_registry: Some(host_registry),
            pairing_allowed_hosts,
            default_projects_dir: default_projects_dir.clone(),
            data_dir: data_dir.clone(),
            supports_sdk_bridge: providers.supports_sdk_bridge,
            lightweight_generation_timeout,
            provider_maintenance: Some(provider_maintenance),
            proxy: Some(Arc::clone(&proxy)),
            plugin_service: Some(Arc::clone(&plugin_service)),
            ..ServerCollaborators::default()
        },
    );
    let _cleanup_scheduler = braid_server::spawn_worktree_cleanup_scheduler(Arc::clone(&state));
    let _archived_session_cleanup_scheduler =
        braid_server::spawn_archived_session_cleanup_scheduler(Arc::clone(&state));
    let browser_bridge = ElectronBridge::new();
    let browser_engine = Arc::new(ElectronBrowserEngine::new(browser_bridge.clone()));
    let gateway = braid_server::mcp::BrowserGateway::with_engine(&state, browser_engine);
    state.install_browser_gateway(gateway);
    let browser = assembly::browser_gateway(&state);
    let descriptor = host_descriptor(
        &state.identity,
        state.providers.as_ref(),
        max_attachment_bytes,
        providers.supports_sdk_bridge,
        browser.service().capabilities(),
    );
    let server = serve(state)
        .await
        .context("bind the embedded host listener")?;
    let addr = server.addr();
    if let Ok(mut slot) = cli_env.write() {
        *slot = Some(braid_core::runtime::HostCliEnv {
            host_url: format!("http://{addr}"),
            token: session_token.clone(),
        });
    }
    let endpoint = LocalHostEndpoint {
        host_id,
        ws_url: format!("ws://{addr}/ws/rpc"),
        http_url: format!("http://{addr}"),
        session_token,
        proxy_url: proxy.relay_url().to_owned(),
    };
    let started = StartedHost {
        data_dir: data_dir.clone(),
        endpoint,
        descriptor,
        limits,
        origins,
        storage,
        pty: pty.clone(),
        runtime: runtime_handle.clone(),
        browser_bridge,
    };
    Ok((
        started,
        server,
        runtime_handle,
        pty,
        watcher,
        bridge,
        catalog_forwarder,
    ))
}

/// Describe the embedded host the same way the WebSocket handshake does.
fn host_descriptor(
    identity: &HostIdentity,
    providers: &dyn ProviderRegistry,
    max_attachment_bytes: u64,
    supports_sdk_bridge: bool,
    browser: BrowserCapabilities,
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
            supports_remote_fs: true,
            supports_diagnostics: true,
            supports_pr_sync: true,
            supports_issue_sync: true,
            supports_handoff: true,
            supports_workspace_reopen: true,
            supports_background_tasks: true,
            supports_worktree_bootstrap: true,
            supports_review_notes: true,
            supports_worktree_resources: true,
            supports_cli_control: true,
            supports_browser: browser.supports_browser,
            supports_native_browser_window: browser.supports_native_browser_window,
            supports_browser_screencast: browser.supports_browser_screencast,
            supports_browser_downloads: browser.supports_browser_downloads,
            supports_browser_devtools: browser.supports_browser_devtools,
            supports_cft_download: browser.supports_cft_download,
            browser_engine: browser.browser_engine,
            supports_plugins: true,
        },
    }
}

/// Run the sidecar: initialize logging and preferences, start the embedded host, announce the
/// ready handshake and serve the stdio control channel until shutdown, stdin EOF or a signal. A
/// sidecar detached for an application update keeps running across stdin EOF until the replacement
/// desktop process reattaches (and later shuts it down), or a signal stops it.
pub async fn run() -> std::result::Result<(), String> {
    let data_dir = default_data_dir();
    if let Err(error) = logging::init_for_data_dir(&data_dir) {
        eprintln!("desktop file logging is unavailable: {error}");
    }
    let preferences = notifications::NotificationPreferencesHandle::load(
        data_dir.join("desktop-preferences.json"),
    );
    let output = control::Output::stdio();
    let sink: Arc<dyn braid_plugins::HostNotificationSink> = Arc::new(DesktopNotificationSink {
        output: output.clone(),
    });
    let host = start_local_host_with_notification_sink(data_dir, Some(sink))?;
    let window_focused = Arc::new(AtomicBool::new(false));
    output
        .write_value(&control::ready_message(&host, preferences.get()))
        .map_err(|error| format!("write ready handshake: {error}"))?;

    let event_output = output.clone();
    let consumer = notifications::spawn(
        host.runtime(),
        host.storage(),
        preferences.clone(),
        Arc::clone(&window_focused),
        move |draft| {
            let _ = event_output.write_value(&control::notification_event(&draft));
        },
    );
    let served = control::serve(&host, &preferences, &window_focused, &output).await;
    consumer.abort();
    host.shutdown().await;
    served
}
