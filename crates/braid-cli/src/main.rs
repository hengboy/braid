//! Headless Braid host.
//!
//! The binary serves the same HTTP and WebSocket surfaces as the desktop shell but owns no window:
//! it opens the local database, reconciles turns that survived a crash, runs the turn runtime and
//! binds a listener that prints one operator banner. The remaining commands mint pairing codes and
//! administer paired devices against that same data directory.

mod embedded_web;
mod hooks;
mod logging;
mod secret_file;
mod tools;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::host_registry::HostRegistry;
use braid_core::ports::SecretStore;
use braid_core::runtime::Runtime;
use braid_core::storage::{Storage, StorageConfig, default_data_dir};
use braid_git::GitDiffService;
use braid_protocol::domain::ServerEvent;
use braid_protocol::host::HostKind;
use braid_protocol::rpc::EventEnvelope;
use braid_server::assembly::{self, HostLimits, OpenedHostState};
use braid_server::{
    ServerCollaborators, ServerConfig, ServerState, StaticAssets, serve as serve_host,
};
use clap::{Parser, Subcommand};

use crate::secret_file::FileSecretStore;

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
    /// Inspect, test or log host-level command hooks.
    Hooks {
        /// Hook administration action.
        #[command(subcommand)]
        action: hooks::HooksAction,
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
        Command::Hooks { action } => hooks::run_hooks(action, &data_dir).await,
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
    let OpenedHostState {
        config,
        storage,
        pairing,
        blobs,
        identity,
        hooks,
    } = assembly::open_host_state(&data_dir).await?;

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
        ws_delta_coalesce_ms: braid_server::config::DEFAULT_WS_DELTA_COALESCE_MS,
    };
    listener.validate().context("refusing to bind")?;

    let limits = HostLimits::from_config(&config);
    let providers = assembly::build_providers(&config, &data_dir, limits).await;

    let trust_store_path = data_dir.join("trusted_actions.json");
    let pty = assembly::pty_manager(&config);
    let watcher = assembly::workspace_watcher(&config);
    let ports = assembly::runtime_ports(&config, Arc::clone(&pty), Arc::clone(&watcher));

    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        Arc::clone(&providers.providers),
        blobs.clone(),
        assembly::runtime_config(&config, limits, &data_dir, identity.host_id.clone(), hooks),
        ports.clone(),
    )
    .await
    .context("start the turn runtime")?;

    // Provider maintenance shares the same registry the runtime dispatches through, so a
    // post-update probe observes the CLI that was just replaced.
    let provider_maintenance = Arc::clone(&providers.maintenance);

    // Reconciliation must complete before the listener accepts a client; otherwise a client could
    // observe a turn that no process is running any more.
    runtime
        .reconcile_and_resume()
        .await
        .context("reconcile turns that survived a crash")?;

    // A disk edit reaches the workbench as a transient workspace event on every thread bound to
    // the changed workspace.
    let bridge = assembly::spawn_workspace_bridge(storage.clone(), runtime.clone(), &watcher);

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
        Arc::clone(&providers.providers),
        identity,
        listener,
        ServerCollaborators {
            pty: Arc::clone(&pty),
            diff: GitDiffService::new(),
            ports,
            trust_store_path,
            max_attachment_bytes: config.max_attachment_bytes,
            host_registry,
            pairing_allowed_hosts: config.pairing_allowed_hosts.clone(),
            allowed_project_roots: config.allowed_project_roots.clone(),
            default_projects_dir: config.projects_directory.clone(),
            data_dir: data_dir.clone(),
            supports_sdk_bridge: providers.supports_sdk_bridge,
            lightweight_generation_timeout: Duration::from_secs(
                config.lightweight_generation_timeout_secs,
            ),
            embedded_web,
            provider_maintenance: Some(provider_maintenance),
            ..ServerCollaborators::default()
        },
    );

    // A degraded startup probe repairs itself through the registry's bounded re-discovery, and
    // every committed catalog change reaches clients as a host-scoped push so a client that saw
    // only the neutral placeholder can pick the real model list up without reopening the picker.
    let mut catalog_updates = providers.catalog_updates;
    let catalog_bus = state.runtime.bus();
    let catalog_providers = Arc::clone(&state.providers);
    let catalog_host_id = state.identity.host_id.clone();
    let catalog_forwarder = tokio::spawn(async move {
        while catalog_updates.changed().await.is_ok() {
            catalog_bus.broadcast(EventEnvelope {
                seq: 0,
                stream_id: format!("host:{catalog_host_id}"),
                event: ServerEvent::ProvidersUpdated {
                    providers: catalog_providers.summaries(),
                },
            });
        }
    });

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
    catalog_forwarder.abort();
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
