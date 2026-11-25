//! Headless Braid host.
//!
//! The binary serves the same HTTP and WebSocket surfaces as the desktop shell but owns no window:
//! it opens the local database, reconciles turns that survived a crash, runs the turn runtime and
//! binds a listener that prints one operator banner. The remaining commands mint pairing codes and
//! administer paired devices against that same data directory.

mod logging;
mod secret_file;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use braid_adapters::registry::AdapterRegistry;
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::{ProviderRegistry, SecretStore};
use braid_core::runtime::{ActiveRunSupervisor, Runtime, RuntimeConfig};
use braid_core::storage::{Storage, StorageConfig, default_data_dir};
use braid_server::{ServerConfig, ServerState, serve as serve_host};
use clap::{Parser, Subcommand};

use crate::secret_file::FileSecretStore;

/// Upper bound on provider probing before the listener is announced.
///
/// A provider probe runs an installed CLI, which can be arbitrarily slow; the host must still
/// become reachable, so a probe that overruns this budget continues in the background instead.
const PROBE_BUDGET: Duration = Duration::from_secs(4);

/// Command-line surface of the host.
#[derive(Debug, Parser)]
#[command(name = "braid", version, about = "Local multi-agent workbench host")]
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
    logging::init_logging();
    match Cli::parse().command {
        Command::Serve(args) => run_serve(args).await,
        Command::Pair => run_pair().await,
        Command::Auth { action } => run_auth(action).await,
    }
}

/// Serve the local host until the process is asked to stop.
async fn run_serve(args: ServeArgs) -> Result<()> {
    let data_dir = default_data_dir();

    // The binding rule is checked before any state is opened, so an unauthenticated remote bind
    // never reaches the listener and fails within the operator's short timeout. No extra origin is
    // allow-listed: a browser reaches the host through the same authority it was served from.
    let listener = ServerConfig {
        bind: args.bind,
        web_dist: args.web_dist.clone(),
        allowed_origins: Vec::new(),
        allow_non_loopback: false,
        pairing_required: args.pair,
    };
    listener.validate().context("refusing to bind")?;

    let storage = Storage::open(storage_config(data_dir.clone()))
        .await
        .context("open the host database")?;
    let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
    let blobs = BlobStore::new(data_dir.join("blobs"));
    let identity = HostIdentity::load_or_create(&data_dir.join("host.json"))
        .context("load the host identity")?;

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

    let registry = Arc::new(AdapterRegistry::default());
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

    let runtime = Runtime::spawn(
        storage.clone(),
        Arc::clone(&providers),
        blobs.clone(),
        RuntimeConfig::default(),
    )
    .await
    .context("start the turn runtime")?;

    // Reconciliation must complete before the listener accepts a client; otherwise a client could
    // observe a turn that no process is running any more.
    ActiveRunSupervisor::reconcile_startup(&storage, &runtime.bus())
        .await
        .context("reconcile turns that survived a crash")?;

    let state = ServerState::new(
        storage,
        tokens,
        pairing.clone(),
        blobs,
        runtime.clone(),
        providers,
        identity,
        listener,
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
    server.shutdown().await;
    runtime.shutdown().await;
    Ok(())
}

/// Mint a pairing code that a running host can redeem.
async fn run_pair() -> Result<()> {
    let pairing = PairingStore::new(default_data_dir().join("pairing_codes.json"));
    let code = pairing
        .mint(braid_core::now_ms())
        .context("mint a pairing code")?;
    println!("pairing code: {code}");
    Ok(())
}

/// List or revoke persisted device tokens.
async fn run_auth(action: AuthAction) -> Result<()> {
    let data_dir = default_data_dir();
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
fn storage_config(data_dir: PathBuf) -> StorageConfig {
    StorageConfig {
        data_dir,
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
