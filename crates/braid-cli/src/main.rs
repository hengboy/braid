//! Headless Braid host.
//!
//! The binary serves the same HTTP and WebSocket surfaces as the desktop shell but owns no window:
//! it opens the local database, reconciles turns that survived a crash, runs the turn runtime and
//! binds a listener that prints one operator banner. The remaining commands mint pairing codes and
//! administer paired devices against that same data directory.

mod client;
mod commands;
mod embedded_web;
mod hooks;
mod logging;
mod mcp;
mod plugins;
mod secret_file;
mod skills;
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
use braid_protocol::host::HostKind;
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
    /// Inspect registered projects on a running host.
    Project {
        #[command(subcommand)]
        action: commands::ProjectAction,
    },
    /// Create, inspect, message or wait for running-host threads.
    Thread {
        #[command(subcommand)]
        action: commands::ThreadAction,
    },
    /// List or remove running-host worktrees.
    Worktree {
        #[command(subcommand)]
        action: commands::WorktreeAction,
    },
    /// Read a running thread's workspace diff.
    Diff {
        #[command(subcommand)]
        action: commands::DiffAction,
    },
    /// List checkpoints of a running thread.
    Checkpoint {
        #[command(subcommand)]
        action: commands::CheckpointAction,
    },
    /// Inspect or install the Braid agent skill.
    Skills {
        #[command(subcommand)]
        action: skills::SkillsAction,
    },
    /// Manage Agent Team agents, playbooks and workers on a running-host thread.
    AgentTeam {
        #[command(subcommand)]
        action: commands::AgentTeamAction,
    },
    /// Manage hot-pluggable plugins and marketplaces.
    Plugin {
        /// Plugin administration action.
        #[command(subcommand)]
        action: plugins::PluginAction,
    },
    /// Run a stdio MCP proxy forwarding to the host's `/mcp` endpoint.
    Mcp,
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
    let code = match command {
        Command::Serve(args) => {
            run_serve(args, data_dir).await?;
            0
        }
        Command::Pair => {
            run_pair(&data_dir).await?;
            0
        }
        Command::Auth { action } => {
            run_auth(action, &data_dir).await?;
            0
        }
        Command::Tools { action } => {
            tools::run_tools(action, &data_dir).await?;
            0
        }
        Command::Hooks { action } => {
            hooks::run_hooks(action, &data_dir).await?;
            0
        }
        Command::Project { action } => {
            commands::run(commands::ClientAction::Project { action }, &data_dir).await
        }
        Command::Thread { action } => {
            commands::run(commands::ClientAction::Thread { action }, &data_dir).await
        }
        Command::Worktree { action } => {
            commands::run(commands::ClientAction::Worktree { action }, &data_dir).await
        }
        Command::Diff { action } => {
            commands::run(commands::ClientAction::Diff { action }, &data_dir).await
        }
        Command::Checkpoint { action } => {
            commands::run(commands::ClientAction::Checkpoint { action }, &data_dir).await
        }
        Command::Skills { action } => {
            commands::run(commands::ClientAction::Skills { action }, &data_dir).await
        }
        Command::AgentTeam { action } => {
            commands::run(commands::ClientAction::AgentTeam { action }, &data_dir).await
        }
        Command::Plugin { action } => plugins::run(action, &data_dir).await?,
        Command::Mcp => {
            mcp::run_mcp()?;
            0
        }
    };
    log_handle.flush();
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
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
        proxy,
    } = assembly::open_host_state(&data_dir).await?;

    let secrets = FileSecretStore::new(data_dir.join("secret"));
    // A credential inherited from the environment belongs to this process only: it authorizes the
    // current run and is never written into the data directory. The file remains a read fallback
    // for an operator-supplied secret.
    let memory_token = match secret_file::environment_token() {
        Some(token) => token,
        None => secrets
            .get(secret_file::AUTH_TOKEN_KEY)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(TokenService::generate_token),
    };
    let tokens = TokenService::with_memory_token(storage.clone(), &memory_token);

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
    let providers = assembly::build_providers(&config, &data_dir, limits, &proxy).await;

    let trust_store_path = data_dir.join("trusted_actions.json");
    let pty = assembly::pty_manager(&config, &proxy);
    let watcher = assembly::workspace_watcher(&config);
    let ports = assembly::runtime_ports(&config, Arc::clone(&pty), Arc::clone(&watcher), &proxy);

    let cli_env = Arc::new(std::sync::RwLock::new(
        None::<braid_core::runtime::HostCliEnv>,
    ));
    let bridge_slots = assembly::plugin_host_bridge(storage.clone(), None);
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
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        Arc::clone(&providers.providers),
        blobs.clone(),
        runtime_config,
        ports.clone(),
    )
    .await
    .context("start the turn runtime")?;
    // The bridge answers plugin sidecar `host.*` calls once the runtime exists: fill the runtime
    // slot and bind the gate before starting sidecar activation.
    let _ = bridge_slots.runtime.set(runtime.clone());
    plugin_gate.bind(Arc::clone(&plugin_service));
    plugin_service
        .start()
        .await
        .context("start the plugin service")?;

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
            default_projects_dir: config.projects_directory.clone(),
            data_dir: data_dir.clone(),
            supports_sdk_bridge: providers.supports_sdk_bridge,
            lightweight_generation_timeout: Duration::from_secs(
                config.lightweight_generation_timeout_secs,
            ),
            embedded_web,
            provider_maintenance: Some(provider_maintenance),
            proxy: Some(Arc::clone(&proxy)),
            plugin_service: Some(Arc::clone(&plugin_service)),
            ..ServerCollaborators::default()
        },
    );

    // A degraded startup probe repairs itself through the registry's bounded re-discovery, and
    // every committed catalog change reaches clients as a host-scoped push so a client that saw
    // only the neutral placeholder can pick the real model list up without reopening the picker.
    let catalog_forwarder = assembly::spawn_catalog_forwarder(
        state.runtime.clone(),
        Arc::clone(&state.providers),
        state.identity.host_id.clone(),
        providers.catalog_updates,
    );
    let cleanup_scheduler = braid_server::spawn_worktree_cleanup_scheduler(Arc::clone(&state));
    let archived_session_cleanup_scheduler =
        braid_server::spawn_archived_session_cleanup_scheduler(Arc::clone(&state));

    let server = serve_host(state).await.context("bind the host listener")?;
    let bound = server.addr();
    let env_addr = if bound.ip().is_unspecified() {
        format!("127.0.0.1:{}", bound.port())
    } else {
        bound.to_string()
    };
    if let Ok(mut slot) = cli_env.write() {
        *slot = Some(braid_core::runtime::HostCliEnv {
            host_url: format!("http://{env_addr}"),
            token: memory_token.clone(),
        });
    }
    println!("braid listening on http://{bound}");

    if args.pair {
        let code = pairing
            .mint(braid_core::now_ms())
            .context("mint a pairing code")?;
        println!("pairing code: {code}");
    }

    wait_for_shutdown().await;
    bridge.abort();
    catalog_forwarder.abort();
    cleanup_scheduler.abort();
    archived_session_cleanup_scheduler.abort();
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

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use crate::commands::AgentTeamAction;
    use crate::hooks::HooksAction;
    use crate::plugins::PluginAction;
    use clap::Parser;

    fn parse_hooks(args: &[&str]) -> HooksAction {
        let mut argv = vec!["braid", "hooks"];
        argv.extend_from_slice(args);
        let cli = Cli::try_parse_from(argv).expect("hooks args should parse");
        match cli.command {
            Command::Hooks { action } => action,
            other => panic!("expected hooks command, got {other:?}"),
        }
    }

    #[test]
    fn parses_hooks_events_list_test_and_log_flags() {
        assert!(matches!(parse_hooks(&["events"]), HooksAction::Events));
        assert!(matches!(parse_hooks(&["list"]), HooksAction::List));
        match parse_hooks(&["check"]) {
            HooksAction::Check { file } => assert!(file.is_none()),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_hooks(&["check", "--file", "/tmp/candidate.toml"]) {
            HooksAction::Check { file } => {
                assert_eq!(
                    file.as_deref(),
                    Some(std::path::Path::new("/tmp/candidate.toml"))
                );
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_hooks(&["reload"]) {
            HooksAction::Reload { url, token } => {
                assert!(url.is_none());
                assert!(token.is_none());
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_hooks(&[
            "reload",
            "--url",
            "http://127.0.0.1:7420",
            "--token",
            "secret",
        ]) {
            HooksAction::Reload { url, token } => {
                assert_eq!(url.as_deref(), Some("http://127.0.0.1:7420"));
                assert_eq!(token.as_deref(), Some("secret"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_hooks(&["test", "approval.waiting"]) {
            HooksAction::Test { event } => assert_eq!(event, "approval.waiting"),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_hooks(&["log", "--limit", "5", "--status", "dead_letter"]) {
            HooksAction::Log { limit, status } => {
                assert_eq!(limit, 5);
                assert_eq!(status.as_deref(), Some("dead_letter"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_hooks(&["log"]) {
            HooksAction::Log { limit, status } => {
                assert_eq!(limit, 20);
                assert!(status.is_none());
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    fn parse_agent_team(args: &[&str]) -> AgentTeamAction {
        let mut argv = vec!["braid", "agent-team"];
        argv.extend_from_slice(args);
        let cli = Cli::try_parse_from(argv).expect("agent_team args should parse");
        match cli.command {
            Command::AgentTeam { action } => action,
            other => panic!("expected agent_team command, got {other:?}"),
        }
    }

    #[test]
    fn parses_agent_team_agents_and_playbooks() {
        match parse_agent_team(&["agents", "--json"]) {
            AgentTeamAction::Agents { json } => assert!(json),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&["agents"]) {
            AgentTeamAction::Agents { json } => assert!(!json),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&["playbooks", "--json"]) {
            AgentTeamAction::Playbooks { json } => assert!(json),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&["playbooks"]) {
            AgentTeamAction::Playbooks { json } => assert!(!json),
            other => panic!("unexpected action: {other:?}"),
        }
        assert!(Cli::try_parse_from(["braid", "agent-team", "roles"]).is_err());
        assert!(
            Cli::try_parse_from(["braid", "agent-team", "agents", "--project", "proj-1"]).is_err()
        );
        assert!(
            Cli::try_parse_from(["braid", "agent-team", "agents", "--thread", "thread-1"]).is_err()
        );
    }

    #[test]
    fn parses_agent_team_spawn_agent_and_provider_forms() {
        match parse_agent_team(&[
            "spawn",
            "--thread",
            "thread-1",
            "--agent",
            "scout",
            "--goal",
            "inspect the scheduler",
            "--title",
            "Scheduler scout",
            "--model",
            "model-a",
            "--effort",
            "high",
            "--permission",
            "read_only",
            "--isolation",
            "shared_read",
            "--wait",
        ]) {
            AgentTeamAction::Spawn {
                thread,
                agent,
                provider,
                goal,
                title,
                model,
                effort,
                permission,
                isolation,
                wait,
                ..
            } => {
                assert_eq!(thread, "thread-1");
                assert_eq!(agent.as_deref(), Some("scout"));
                assert!(provider.is_none());
                assert_eq!(goal, "inspect the scheduler");
                assert_eq!(title.as_deref(), Some("Scheduler scout"));
                assert_eq!(model.as_deref(), Some("model-a"));
                assert_eq!(effort.as_deref(), Some("high"));
                assert_eq!(permission.as_deref(), Some("read_only"));
                assert_eq!(isolation.as_deref(), Some("shared_read"));
                assert!(wait);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&[
            "spawn",
            "--thread",
            "thread-1",
            "--provider",
            "codex",
            "--goal",
            "fix tests",
            "--permission",
            "isolated_write",
            "--isolation",
            "isolated_worktree",
        ]) {
            AgentTeamAction::Spawn {
                agent,
                provider,
                isolation,
                ..
            } => {
                assert!(agent.is_none());
                assert_eq!(provider.as_deref(), Some("codex"));
                assert_eq!(isolation.as_deref(), Some("isolated_worktree"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
        assert!(
            Cli::try_parse_from([
                "braid",
                "agent-team",
                "spawn",
                "--thread",
                "thread-1",
                "--goal",
                "missing target",
            ])
            .is_err(),
            "spawn requires --agent or --provider"
        );
        assert!(
            Cli::try_parse_from([
                "braid",
                "agent-team",
                "spawn",
                "--thread",
                "thread-1",
                "--agent",
                "scout",
                "--provider",
                "codex",
                "--goal",
                "both targets",
            ])
            .is_err(),
            "spawn rejects --agent together with --provider"
        );
        assert!(
            Cli::try_parse_from([
                "braid",
                "agent-team",
                "spawn",
                "--thread",
                "thread-1",
                "--role",
                "scout",
                "--goal",
                "legacy role",
            ])
            .is_err(),
            "spawn rejects the removed --role flag"
        );
        assert!(
            Cli::try_parse_from([
                "braid",
                "agent-team",
                "spawn",
                "--thread",
                "thread-1",
                "--agent",
                "scout",
                "--goal",
                "bad permission",
                "--permission",
                "write_everything",
            ])
            .is_err(),
            "spawn rejects an unknown permission policy"
        );
    }

    #[test]
    fn parses_agent_team_full_access_spawn_permission() {
        match parse_agent_team(&[
            "spawn",
            "--thread",
            "thread-1",
            "--agent",
            "implementer",
            "--goal",
            "ship the change",
            "--permission",
            "full_access",
        ]) {
            AgentTeamAction::Spawn { permission, .. } => {
                assert_eq!(permission.as_deref(), Some("full_access"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn parses_agent_team_workers_steer_cancel_merge_and_discard() {
        match parse_agent_team(&["workers", "--thread", "thread-1", "--worker", "worker-1"]) {
            AgentTeamAction::Workers {
                thread,
                worker,
                json,
            } => {
                assert_eq!(thread, "thread-1");
                assert_eq!(worker.as_deref(), Some("worker-1"));
                assert!(!json);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&[
            "steer", "--thread", "thread-1", "--worker", "worker-1", "--text", "focus",
        ]) {
            AgentTeamAction::Steer {
                thread,
                worker,
                text,
                ..
            } => {
                assert_eq!(thread, "thread-1");
                assert_eq!(worker, "worker-1");
                assert_eq!(text, "focus");
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&["cancel", "--thread", "thread-1", "--worker", "worker-1"]) {
            AgentTeamAction::Cancel { thread, worker, .. } => {
                assert_eq!(thread, "thread-1");
                assert_eq!(worker, "worker-1");
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&[
            "merge", "--thread", "thread-1", "--worker", "worker-1", "--json",
        ]) {
            AgentTeamAction::Merge {
                thread,
                worker,
                json,
            } => {
                assert_eq!(thread, "thread-1");
                assert_eq!(worker, "worker-1");
                assert!(json);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_agent_team(&["discard", "--thread", "thread-1", "--worker", "worker-1"]) {
            AgentTeamAction::Discard { thread, worker, .. } => {
                assert_eq!(thread, "thread-1");
                assert_eq!(worker, "worker-1");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    fn parse_plugin(args: &[&str]) -> PluginAction {
        let mut argv = vec!["braid", "plugin"];
        argv.extend_from_slice(args);
        let cli = Cli::try_parse_from(argv).expect("plugin args should parse");
        match cli.command {
            Command::Plugin { action } => action,
            other => panic!("expected plugin command, got {other:?}"),
        }
    }

    #[test]
    fn parses_plugin_validate_list_and_install() {
        let temp = tempfile::tempdir().expect("temp dir");
        let plugin_dir = temp.path().join("fixtures").join("agent-team");
        std::fs::create_dir_all(&plugin_dir).expect("fixture dir");
        let plugin_dir_arg = plugin_dir.to_string_lossy().to_string();
        match parse_plugin(&["validate", plugin_dir_arg.as_str()]) {
            PluginAction::Validate { path } => {
                assert_eq!(path, plugin_dir);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        assert!(matches!(parse_plugin(&["list"]), PluginAction::List));
        match parse_plugin(&["install", "braid.agent-team"]) {
            PluginAction::Install {
                target,
                approve_access_growth,
            } => {
                assert_eq!(target, "braid.agent-team");
                assert!(!approve_access_growth);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&[
            "install",
            plugin_dir_arg.as_str(),
            "--approve-access-growth",
        ]) {
            PluginAction::Install {
                target,
                approve_access_growth,
            } => {
                assert_eq!(target, plugin_dir_arg);
                assert!(approve_access_growth);
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn parses_plugin_offline_authoring_commands() {
        match parse_plugin(&["release-entry", "plugin-dir", "--json"]) {
            PluginAction::ReleaseEntry { dir, json } => {
                assert_eq!(dir, std::path::PathBuf::from("plugin-dir"));
                assert!(json);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["inspect", "plugin-dir"]) {
            PluginAction::Inspect { path } => {
                assert_eq!(path, std::path::PathBuf::from("plugin-dir"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&[
            "create",
            "new-plugin",
            "--template",
            "sidecar",
            "--id",
            "new-plugin",
            "--name",
            "New Plugin",
            "--publisher",
            "acme",
        ]) {
            PluginAction::Create {
                dir,
                template,
                id,
                name,
                publisher,
            } => {
                assert_eq!(dir, std::path::PathBuf::from("new-plugin"));
                assert_eq!(template, "sidecar");
                assert_eq!(id.as_deref(), Some("new-plugin"));
                assert_eq!(name.as_deref(), Some("New Plugin"));
                assert_eq!(publisher.as_deref(), Some("acme"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["create", "new-plugin"]) {
            PluginAction::Create {
                template,
                id,
                name,
                publisher,
                ..
            } => {
                assert_eq!(template, "declarative");
                assert!(id.is_none() && name.is_none() && publisher.is_none());
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn parses_plugin_enable_disable_update_rollback_and_remove() {
        match parse_plugin(&["enable", "braid.agent-team"]) {
            PluginAction::Enable { key } => assert_eq!(key, "braid.agent-team"),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["disable", "braid.agent-team"]) {
            PluginAction::Disable { key } => assert_eq!(key, "braid.agent-team"),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["update", "braid.agent-team"]) {
            PluginAction::Update {
                key,
                approve_access_growth,
            } => {
                assert_eq!(key, "braid.agent-team");
                assert!(!approve_access_growth);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["update", "braid.agent-team", "--approve-access-growth"]) {
            PluginAction::Update {
                key,
                approve_access_growth,
            } => {
                assert_eq!(key, "braid.agent-team");
                assert!(approve_access_growth);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["rollback", "braid.agent-team"]) {
            PluginAction::Rollback { key } => assert_eq!(key, "braid.agent-team"),
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["remove", "braid.agent-team"]) {
            PluginAction::Remove { key, purge_data } => {
                assert_eq!(key, "braid.agent-team");
                assert!(!purge_data);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        match parse_plugin(&["remove", "braid.agent-team", "--purge-data"]) {
            PluginAction::Remove { key, purge_data } => {
                assert_eq!(key, "braid.agent-team");
                assert!(purge_data);
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }
}
