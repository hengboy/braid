//! Braid desktop shell.
//!
//! The desktop binary is a thin host: it starts the same embedded local Braid server the
//! headless CLI runs, holds its loopback endpoint and in-memory credential in process, and
//! exposes only the small set of native IPC commands the workbench needs. Persistence,
//! authentication, provider dispatch and the wire protocol all stay in the shared crates.

pub mod commands;
pub mod logging;
pub mod notifications;
pub mod popover;
pub mod secret;
mod shell_path;
pub mod tray;

use braid_core::sync::MutexRecovery;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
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
use tauri::Manager;

/// Upper bound on embedded startup, including database migration and provider probing.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Browser origins the desktop webview may present to the control channel.
const TAURI_ORIGINS: [&str; 2] = ["tauri://localhost", "http://tauri.localhost"];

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
    /// Loopback HTTP relay all non-loopback WebView requests must use.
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

/// Ask the operator to confirm quitting, warning when a turn or terminal session is still running.
pub(crate) fn confirm_quit(busy: bool) -> bool {
    let (title, description) = if busy {
        (
            "Braid is still working",
            "A turn or terminal session is still running. Quit Braid and stop it?",
        )
    } else {
        ("Quit Braid?", "Are you sure you want to quit Braid?")
    };
    rfd::MessageDialog::new()
        .set_title(title)
        .set_description(description)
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
    data_dir: PathBuf,
    endpoint: LocalHostEndpoint,
    descriptor: HostDescriptor,
    limits: HostLimits,
    origins: Vec<String>,
    storage: Storage,
    pty: Arc<PtyManager>,
    runtime: RuntimeHandle,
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
    secret_store: Arc<dyn SecretStore>,
    runtime_shutdown: AtomicBool,
    service: Mutex<Option<HostService>>,
}

impl LocalHostHandle {
    /// Data directory this host was started with.
    pub fn data_dir(&self) -> &PathBuf {
        &self.data_dir
    }

    /// The endpoint and in-memory credential the webview should use.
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
    /// Calling it more than once is a no-op, so the quit menu item and the application exit can
    /// call it without racing each other.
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
                let (started, server, runtime_handle, pty, watcher, bridge, catalog_forwarder) =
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
    // process and handed to the webview through native IPC.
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
    let mut runtime_config = assembly::runtime_config(
        &config,
        limits,
        &data_dir,
        identity.host_id.clone(),
        hooks,
        &proxy,
    );
    runtime_config.cli_env = Some(Arc::clone(&cli_env));
    let runtime_handle = Runtime::spawn_with_ports(
        storage.clone(),
        Arc::clone(&providers.providers),
        blobs.clone(),
        runtime_config,
        ports.clone(),
    )
    .await
    .context("start the turn runtime")?;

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
    // Every committed catalog change reaches the webview as a host-scoped push, using the same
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
            ..ServerCollaborators::default()
        },
    );
    let _cleanup_scheduler = braid_server::spawn_worktree_cleanup_scheduler(Arc::clone(&state));
    let _archived_session_cleanup_scheduler =
        braid_server::spawn_archived_session_cleanup_scheduler(Arc::clone(&state));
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
        },
    }
}

/// Create the main workbench window routed through the host proxy relay.
fn create_main_window(app: &tauri::App, proxy_url: &str) -> tauri::Result<()> {
    let relay = url::Url::parse(proxy_url).expect("loopback relay URL is valid");
    let mut builder =
        tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()))
            .title("Braid")
            .inner_size(1280.0, 832.0)
            .resizable(true)
            .proxy_url(relay);
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(12.0, 14.0));
    }
    builder.build()?;
    Ok(())
}

/// Run the Tauri application that hosts the embedded local server.
pub fn run() {
    // A Finder-launched bundle inherits a minimal `PATH`; adopt the login shell's directories
    // before anything spawns a provider CLI. This runs before the Tauri builder and the embedded
    // host thread, which is what makes the environment replacement below sound.
    shell_path::apply_login_shell_path();
    let data_dir = default_data_dir();
    if let Err(error) = logging::init_for_data_dir(&data_dir) {
        eprintln!("desktop file logging is unavailable: {error}");
    }

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .on_menu_event(|app, event| {
            crate::tray::handle_menu_event(app, event.id().as_ref());
        });

    #[cfg(target_os = "macos")]
    let builder = builder.menu(tray::build_app_menu);

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let builder = builder.on_web_content_process_terminate(|webview| {
        tracing::error!(
            target: "braid.webview",
            label = webview.label(),
            "web content process terminated; reloading webview"
        );
        let _ = webview.reload();
    });

    builder
        .setup(move |app| {
            let handle = start_local_host(data_dir.clone()).map_err(std::io::Error::other)?;
            let proxy_url = handle.endpoint().proxy_url;
            create_main_window(app, &proxy_url)?;
            let store = handle.secret_store();
            let runtime = handle.runtime();
            let storage = handle.storage();
            let notification_preferences = notifications::NotificationPreferencesHandle::load(
                data_dir.join("desktop-preferences.json"),
            );
            app.manage(handle);
            app.manage(store);
            app.manage(popover::PopoverState::default());
            app.manage(notification_preferences.clone());
            notifications::start(
                app.handle().clone(),
                runtime,
                storage,
                notification_preferences,
            );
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
                .menu(&menu);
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
            commands::export_desktop_ui_state,
            commands::pick_directory,
            commands::pick_external_path,
            commands::save_text_file,
            commands::open_in_external_editor,
            commands::reveal_in_file_manager,
            commands::open_external_url,
            commands::get_main_window_bounds,
            commands::window_control,
            commands::log_webview,
            commands::update_tray_badge,
            commands::update_tray_menu,
            commands::desktop_environment,
            popover::show_approval_popover,
            popover::hide_approval_popover,
            popover::hold_approval_popover,
            popover::approval_popover_state,
            popover::open_approval_entry,
            popover::resize_approval_popover,
            notifications::get_notification_preferences,
            notifications::set_notification_preferences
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
                    &confirm_quit,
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
