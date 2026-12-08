//! Headless Braid host.
//!
//! The binary serves the same HTTP and WebSocket surfaces as the desktop shell but owns no window:
//! it opens the local database, reconciles turns that survived a crash, runs the turn runtime and
//! binds a listener that prints one operator banner. The remaining commands mint pairing codes and
//! administer paired devices against that same data directory.

mod embedded_web;
mod logging;
mod secret_file;
mod tools;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use braid_adapters::acp::AcpAdapter;
use braid_adapters::maintenance::ProviderMaintenanceService;
use braid_adapters::opencode::OpenCodeAdapter;
use braid_adapters::process::WatchdogTimeouts;
use braid_adapters::registry::{AdapterRegistry, RuntimeLimits};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::config::HostConfig;
use braid_core::host_identity::HostIdentity;
use braid_core::host_registry::HostRegistry;
use braid_core::ports::{ProviderAdapter, ProviderMaintenance, ProviderRegistry, SecretStore};
use braid_core::runtime::{ActiveRunSupervisor, Runtime, RuntimeConfig, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig, default_data_dir};
use braid_git::{
    GitDiffService, GitForgeReadService, GitPullRequestService, GitWorkspace, GitWorkspaceConfig,
    WorkspaceWatcher, WorkspaceWatcherConfig,
};
use braid_protocol::host::HostKind;
use braid_pty::{PtyManager, PtyManagerConfig};
use braid_server::{
    ServerCollaborators, ServerConfig, ServerState, StaticAssets, serve as serve_host,
};
use clap::{Parser, Subcommand};

use crate::secret_file::FileSecretStore;

/// Upper bound on provider probing before the listener is announced.
///
/// A provider probe runs an installed CLI, which can be arbitrarily slow; the host must still
/// become reachable, so a probe that overruns this budget continues in the background instead.
const PROBE_BUDGET: Duration = Duration::from_secs(4);

/// Location of the optional SDK bridge executable inside the host data directory.
const SDK_BRIDGE_RELATIVE_PATH: &str = "tools/sdk-bridge/braid-sdk-bridge";

/// Command-line surface of the host.
#[derive(Debug, Parser)]
#[command(
    name = "braid",
    version,
    about = "Local cross-harness orchestration host"
)]
struct Cli {
    /// Subcommand to run.
    #[command(subcommand)]
    command: Command,
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
enum Command {
    /// Serve the local HTTP and WebSocket host.
    Serve(ServeArgs),
    /// Mint a one-time pairing code for a running host.
    Pair,
    /// Inspect or revoke paired devices.
    Auth {
        /// Device administration action.
        #[command(subcommand)]
        action: AuthAction,
    },
    /// Install, list or remove registry tools.
    Tools {
        /// Tool administration action.
        #[command(subcommand)]
        action: tools::ToolsAction,
    },
}

/// Options of `braid serve`.
#[derive(Debug, clap::Args)]
struct ServeArgs {
    /// Address the listener binds to.
    #[arg(long, default_value = "127.0.0.1:7420")]
    bind: SocketAddr,
    /// Directory containing a built web client to host.
    #[arg(long)]
    web_dist: Option<PathBuf>,
    /// Mint a pairing code at startup and permit a non-loopback bind.
    #[arg(long)]
    pair: bool,
    /// Boot the loopback-only embedded host that may administer federated peers.
    #[arg(long)]
    local_embedded: bool,
}

/// Device administration actions.
#[derive(Debug, Subcommand)]
enum AuthAction {
    /// Print one JSON object per paired device.
    List,
    /// Revoke the device token with the given id.
    Revoke {
        /// Identifier printed by `braid auth list`.
        token_id: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let command = Cli::parse().command;
    // Every subcommand resolves the same data directory, so administration always targets the
    // database, secret and pairing state the host itself uses.
    let data_dir = default_data_dir();
    let log_handle = logging::init_logging(&data_dir);
    let result = match command {
        Command::Serve(args) => run_serve(args, data_dir).await,
        Command::Pair => run_pair(&data_dir).await,
        Command::Auth { action } => run_auth(action, &data_dir).await,
        Command::Tools { action } => tools::run_tools(action, &data_dir).await,
    };
    log_handle.flush();
    result
}

/// Serve the local host until the process is asked to stop.
async fn run_serve(args: ServeArgs, data_dir: PathBuf) -> Result<()> {
    // The embedded host owns the federation registry and the local credentials, so it must never be
    // reachable from another machine; the check runs before any state is opened or listener bound.
    if args.local_embedded && !args.bind.ip().is_loopback() {
        bail!(
            "`braid serve --local-embedded` requires a loopback bind address, but the requested \
             address {} is not loopback",
            args.bind
        );
    }

    // The configuration is resolved before any state is opened: a malformed document or a zero
    // interval must stop startup rather than leave a half-configured host running.
    let config = HostConfig::load_from(&HostConfig::path_in(&data_dir))
        .context("load the host configuration")?;

    let storage = Storage::open(storage_config(&data_dir))
        .await
        .context("open the host database")?;
    let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
    let blobs = BlobStore::new(data_dir.join("blobs"));
    let mut identity = HostIdentity::load_or_create(&data_dir.join("host.json"))
        .context("load the host identity")?;
    if let Some(display_name) = &config.display_name {
        identity.display_name = display_name.clone();
    }

    let secrets = FileSecretStore::new(data_dir.join("secret"));
    // A credential inherited from the environment belongs to this process only: it authorizes the
    // current run and is never written into the data directory. The file remains a read fallback
    // for an operator-supplied secret.
    let memory_token = match secret_file::environment_token() {
        Some(token) => Some(token),
        None => secrets
            .get(secret_file::AUTH_TOKEN_KEY)
            .await
            .ok()
            .flatten(),
    };
    let tokens = match &memory_token {
        Some(token) => TokenService::with_memory_token(storage.clone(), token),
        None => TokenService::new(storage.clone()),
    };

    // The decision runs after the database is open so a host paired in an earlier run can bind
    // remotely again without repeating `--pair`.
    ensure_bindable(args.bind, args.pair, &tokens, &secrets)
        .await
        .context("refusing to bind")?;

    // Only the embedded host administers peers; a remote headless host leaves the registry absent
    // so its `/api/hosts` routes stay refused. Peer tokens share the host-local secret document.
    let host_registry = args.local_embedded.then(|| {
        let secrets: Arc<dyn SecretStore> = Arc::new(FileSecretStore::new(data_dir.join("secret")));
        Arc::new(HostRegistry::new(storage.clone(), secrets))
    });

    let listener = ServerConfig {
        bind: args.bind,
        web_dist: args.web_dist.clone(),
        allowed_origins: config.allowed_origins.clone(),
        allow_non_loopback: !args.bind.ip().is_loopback(),
        pairing_required: args.pair,
        host_kind: if args.local_embedded {
            HostKind::LocalEmbedded
        } else {
            HostKind::RemoteHeadless
        },
    };
    listener.validate().context("refusing to bind")?;

    // Optional providers are registered only when they are configured, so a host without OpenCode,
    // ACP agents or the SDK bridge still reports exactly the built-in Codex and Claude providers.
    // The explicitly built adapters get the same configured per-turn budgets as the registry's.
    let watchdog = WatchdogTimeouts {
        streaming: Duration::from_secs(config.watchdog_streaming_timeout_secs),
        reasoning: Duration::from_secs(config.watchdog_reasoning_timeout_secs),
        tool_running: Duration::from_secs(config.watchdog_tool_timeout_secs),
    };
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
        // The registry keys a provider by a `'static` id, so each configured agent id is interned
        // once for the lifetime of the host instead of being rebuilt per registration.
        let provider_id: &'static str = Box::leak(agent.agent_id.clone().into_boxed_str());
        adapters.push(Arc::new(
            AcpAdapter::new(provider_id, agent.clone()).with_watchdog_timeouts(
                watchdog.streaming,
                watchdog.reasoning,
                watchdog.tool_running,
            ),
        ));
    }
    let sdk_bridge_path = config
        .sdk_bridge_path
        .clone()
        .unwrap_or_else(|| data_dir.join(SDK_BRIDGE_RELATIVE_PATH));
    // An enabled bridge that is not installed stays absent, and the advertised capability follows
    // the same condition so it never claims a provider the registry did not register.
    let supports_sdk_bridge = config.sdk_bridge_enabled && sdk_bridge_path.is_file();

    let registry = Arc::new(
        AdapterRegistry::with_providers(adapters)
            .with_sdk_bridge(config.sdk_bridge_enabled, Some(sdk_bridge_path))
            .with_runtime_limits(RuntimeLimits {
                watchdog,
                idle_reap: Duration::from_secs(config.idle_process_reap_secs),
            }),
    );
    match tokio::time::timeout(PROBE_BUDGET, registry.discover()).await {
        Ok(_) => {}
        Err(_) => {
            let registry = Arc::clone(&registry);
            tokio::spawn(async move {
                registry.discover().await;
            });
            tracing::warn!(
                "provider probing exceeded its startup budget; the descriptor will refresh in the background"
            );
        }
    }
    let providers: Arc<dyn ProviderRegistry> = registry;

    // Provider maintenance shares the same registry the runtime dispatches through, so a
    // post-update probe observes the CLI that was just replaced.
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

    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        Arc::clone(&providers),
        blobs.clone(),
        RuntimeConfig {
            outbox_poll_interval: Duration::from_millis(config.outbox_poll_interval_ms),
            maintenance_interval: Duration::from_secs(config.maintenance_interval_secs),
            checkpoint_max_file_bytes: config.checkpoint_max_file_bytes,
            checkpoint_max_untracked: config.checkpoint_max_untracked,
            checkpoint_max_count: config.checkpoint_max_count,
            checkpoint_max_age_days: config.checkpoint_max_age_days,
            trust_store_path: trust_store_path.clone(),
            lightweight_generation_timeout: Duration::from_secs(
                config.lightweight_generation_timeout_secs,
            ),
            ..RuntimeConfig::default()
        },
        ports.clone(),
    )
    .await
    .context("start the turn runtime")?;

    // Reconciliation must complete before the listener accepts a client; otherwise a client could
    // observe a turn that no process is running any more.
    ActiveRunSupervisor::reconcile_startup(&storage, &runtime.bus())
        .await
        .context("reconcile turns that survived a crash")?;

    // A disk edit reaches the workbench as a transient workspace event on every thread bound to
    // the changed workspace. The bridge stops with the host, before the runtime it publishes to.
    let bridge = {
        let storage = storage.clone();
        let bus = runtime.bus();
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

    // Without an explicit directory the compiled-in client is served, so a standalone binary needs
    // no `dist/` on disk; an explicit `--web-dist` keeps its override priority in the router.
    let embedded_web = args
        .web_dist
        .is_none()
        .then(|| Arc::new(embedded_web::EmbeddedWeb) as Arc<dyn StaticAssets>);

    let state = ServerState::with_collaborators(
        storage,
        tokens,
        pairing.clone(),
        blobs,
        runtime.clone(),
        providers,
        identity,
        listener,
        ServerCollaborators {
            pty: pty.clone(),
            diff: GitDiffService::new(),
            ports,
            trust_store_path,
            max_attachment_bytes: config.max_attachment_bytes,
            host_registry,
            allowed_project_roots: config.allowed_project_roots.clone(),
            default_projects_dir: config.projects_directory.clone(),
            data_dir: data_dir.clone(),
            supports_sdk_bridge,
            lightweight_generation_timeout: Duration::from_secs(
                config.lightweight_generation_timeout_secs,
            ),
            embedded_web,
            provider_maintenance: Some(provider_maintenance),
            ..ServerCollaborators::default()
        },
    );
    let server = serve_host(state).await.context("bind the host listener")?;
    println!("braid listening on http://{}", server.addr());

    if args.pair {
        let code = pairing
            .mint(braid_core::now_ms())
            .context("mint a pairing code")?;
        println!("pairing code: {code}");
    }

    wait_for_shutdown().await;
    bridge.abort();
    server.shutdown().await;
    pty.shutdown().await;
    runtime.shutdown().await;
    Ok(())
}

/// Refuse a non-loopback bind that no credential could authenticate.
///
/// A loopback listener is always allowed because the operating system keeps it local. A remote
/// listener is accepted when the host already holds an unrevoked device token, a per-run
/// `BRAID_AUTH_TOKEN`, a stored auth secret or the operator asked for `--pair`.
async fn ensure_bindable(
    bind: SocketAddr,
    pair: bool,
    tokens: &TokenService,
    secrets: &FileSecretStore,
) -> Result<()> {
    if bind.ip().is_loopback() || pair {
        return Ok(());
    }
    // The environment credential authorizes this run only, so it is checked beside the stored file
    // secret instead of being written into the data directory.
    if secret_file::environment_token().is_some() {
        return Ok(());
    }
    if secrets
        .get(secret_file::AUTH_TOKEN_KEY)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        return Ok(());
    }
    let paired = tokens
        .list_tokens()
        .await
        .context("read device tokens")?
        .iter()
        .any(|token| token.revoked_at.is_none());
    if paired {
        return Ok(());
    }
    bail!(
        "binding a non-loopback address requires a paired device, an auth token or an active \
         pairing flow; run `braid serve --pair` to pair a client"
    )
}

/// Mint a pairing code that a running host can redeem.
async fn run_pair(data_dir: &Path) -> Result<()> {
    let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
    let code = pairing
        .mint(braid_core::now_ms())
        .context("mint a pairing code")?;
    println!("pairing code: {code}");
    Ok(())
}

/// List or revoke persisted device tokens.
async fn run_auth(action: AuthAction, data_dir: &Path) -> Result<()> {
    let storage = Storage::open(storage_config(data_dir))
        .await
        .context("open the host database")?;
    let tokens = TokenService::new(storage);

    match action {
        AuthAction::List => {
            for token in tokens.list_tokens().await.context("list device tokens")? {
                println!(
                    "{}",
                    serde_json::json!({
                        "token_id": token.token_id,
                        "device_name": token.device_name,
                        "created_at": token.created_at,
                        "revoked_at": token.revoked_at,
                    })
                );
            }
        }
        AuthAction::Revoke { token_id } => {
            tokens
                .revoke(&token_id)
                .await
                .with_context(|| format!("revoke device token {token_id}"))?;
            println!("revoked {token_id}");
        }
    }
    Ok(())
}

/// Storage configuration rooted at the host data directory.
fn storage_config(data_dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: data_dir.to_path_buf(),
        ..StorageConfig::default()
    }
}

/// Resolve when the process receives `SIGINT` or, on Unix, `SIGTERM`.
async fn wait_for_shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let terminate = signal(SignalKind::terminate());
        match terminate {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "cannot observe SIGTERM; waiting for SIGINT only");
            }
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
