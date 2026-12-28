//! Axum host server: a JSON-RPC WebSocket control plane at `/ws/rpc`, an authenticated HTTP
//! data plane under `/api`, and optional static hosting of a built web client.
//!
//! The crate is a transport layer only. Persistence, authentication, blob storage and turn
//! scheduling stay in [`braid_core`]; this crate turns their APIs into the wire contract defined
//! by [`braid_protocol`] and enforces the CSWSH, Origin, pairing and fail-closed binding rules.
//! [`assembly`] additionally owns the startup sequence both entry points share, so neither
//! restates configuration projection, provider registration, runtime ports or workspace bridging.

mod api_agent_team;
mod api_archived_session_cleanup;
mod api_attachments;
mod api_auth;
mod api_blobs;
mod api_browser;
mod api_cli_control;
mod api_diagnostics;
mod api_extensions;
mod api_files;
mod api_forge;
mod api_fs;
mod api_git;
mod api_health;
mod api_hooks;
mod api_hosts;
mod api_network_proxy;
mod api_plugins;
mod api_preview;
mod api_projects;
mod api_provider_quota;
mod api_review_notes;
mod api_thread_artifacts;
mod api_threads;
mod api_usage;
mod api_worktree_config;
mod api_worktree_resources;
pub mod assembly;
pub mod config;
mod download;
mod forge_analysis;
pub mod mcp;
pub mod router;
pub mod state;
mod ws_browser;
pub mod ws_pty;
pub mod ws_rpc;

pub use api_archived_session_cleanup::{
    run_archived_session_cleanup_once, spawn_archived_session_cleanup_scheduler,
};
pub use api_worktree_resources::spawn_worktree_cleanup_scheduler;
pub use assembly::PluginServiceGate;
pub use config::ServerConfig;
pub use router::{ServerHandle, build_router, serve};
pub use state::{ServerCollaborators, ServerState, StaticAssets};
