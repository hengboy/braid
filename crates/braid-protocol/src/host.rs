//! Host self-description and provider capability negotiation.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::PermissionMode;

wire_enum! {
    /// How a client reaches this host.
    #[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
    HostKind {
        LocalEmbedded => "local_embedded",
        RemoteHeadless => "remote_headless",
    }
}

wire_enum! {
    /// Result of probing a locally installed agent CLI.
    #[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
    ProviderHealthStatus {
        Ready => "ready",
        NotInstalled => "not_installed",
        Unauthenticated => "unauthenticated",
        Error => "error",
    }
}

/// Host identity and capabilities exchanged during `session.hello`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
pub struct HostDescriptor {
    pub host_id: String,
    pub display_name: String,
    pub kind: HostKind,
    pub os: String,
    pub arch: String,
    pub server_version: String,
    pub protocol_version: u32,
    pub min_compatible_protocol: u32,
    pub available_providers: Vec<ProviderSummary>,
    pub capabilities: HostCapabilities,
}

/// A probed agent provider with its health and capability bits.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
pub struct ProviderSummary {
    pub provider_id: String,
    pub display_name: String,
    pub version: Option<String>,
    pub health: ProviderHealth,
    pub capabilities: ProviderCapabilities,
    pub models: Vec<ModelDescriptor>,
    /// Whether `models` is the provider's real catalog instead of a neutral placeholder.
    ///
    /// A peer that predates this field omits it, which decodes as `true`: an older host never told
    /// clients that its catalog was degraded, so preserving that assumption is the compatible read.
    #[serde(default = "catalog_is_authoritative_default")]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub catalog_is_authoritative: bool,
}

/// Default of [`ProviderSummary::catalog_is_authoritative`] for a peer that omits the field.
fn catalog_is_authoritative_default() -> bool {
    true
}

impl Default for ProviderSummary {
    /// The same read as a peer that omits the field: a summary built locally describes the real
    /// catalog unless a discovery says otherwise, so `catalog_is_authoritative` starts `true`.
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            display_name: String::new(),
            version: None,
            health: ProviderHealth::default(),
            capabilities: ProviderCapabilities::default(),
            models: Vec::new(),
            catalog_is_authoritative: true,
        }
    }
}

/// Capability bits that decide how concurrently submitted messages are dispatched.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
pub struct ProviderCapabilities {
    pub supports_active_steering: bool,
    pub supports_queued_messages: bool,
    pub supports_interrupt_restart: bool,
    pub supports_active_approval: bool,
    pub supports_reasoning_effort: bool,
    pub supports_plan_mode: bool,
    pub supports_session_resume: bool,
    /// Whether the adapter streams provider-native subagent child events.
    #[serde(default)]
    pub supports_subagent_events: bool,
    /// Whether a live child run can be steered.
    #[serde(default)]
    pub supports_subagent_steer: bool,
    /// Whether a live child run can be cancelled.
    #[serde(default)]
    pub supports_subagent_cancel: bool,
    /// Whether a child run can raise an approval through the parent transport.
    #[serde(default)]
    pub supports_child_approval: bool,
    /// Whether a provider session can be forked.
    #[serde(default)]
    pub supports_session_fork: bool,
    /// Whether the provider loads skills or commands this host can list.
    #[serde(default)]
    pub supports_agent_extensions: bool,
    /// Permission modes the provider maps to native behavior.
    ///
    /// An empty list comes from a peer that predates the field and means only `supervised` and
    /// `full_access` are supported.
    #[serde(default)]
    pub permission_modes: Vec<PermissionMode>,
}

/// Host-wide capabilities advertised to clients.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
pub struct HostCapabilities {
    pub supports_pty: bool,
    pub supports_steering: bool,
    pub supports_queued_messages: bool,
    pub supports_paginated_diff: bool,
    pub supports_attachments: bool,
    pub max_attachment_bytes: u64,
    pub supports_sdk_bridge: bool,
    pub supports_remote_fs: bool,
    pub supports_diagnostics: bool,
    pub supports_pr_sync: bool,
    pub supports_issue_sync: bool,
    pub supports_handoff: bool,
    pub supports_workspace_reopen: bool,
    /// Whether this host projects long-running work as background tasks.
    #[serde(default)]
    pub supports_background_tasks: bool,
    /// Whether this host materializes worktree bootstrap config and serves its settings API.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub supports_worktree_bootstrap: bool,
    /// Whether this host persists line-anchored diff review notes.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub supports_review_notes: bool,
    /// Whether this host serves the worktree resource manager and cleanup rules.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub supports_worktree_resources: bool,
    /// Whether this host serves the local CLI control channel and Braid skill settings.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub supports_cli_control: bool,
    /// Whether this host serves the browser automation surface.
    #[serde(default)]
    pub supports_browser: bool,
    /// Whether this host can open a native browser window.
    #[serde(default)]
    pub supports_native_browser_window: bool,
    /// Whether this host streams browser screencast frames.
    #[serde(default)]
    pub supports_browser_screencast: bool,
    /// Whether this host tracks browser downloads.
    #[serde(default)]
    pub supports_browser_downloads: bool,
    /// Whether this host exposes browser developer tools.
    #[serde(default)]
    pub supports_browser_devtools: bool,
    /// Whether this host can download the managed browser runtime.
    #[serde(default)]
    pub supports_cft_download: bool,
    /// Managed browser engine name advertised by this host.
    #[serde(default)]
    pub browser_engine: String,
    /// Whether this host serves the plugin marketplace and plugin runtime surface.
    #[serde(default)]
    pub supports_plugins: bool,
}

/// A model offered by a provider, with its supported reasoning levels.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
pub struct ModelDescriptor {
    pub model_id: String,
    pub display_name: String,
    pub reasoning_efforts: Vec<String>,
    pub default_reasoning_effort: Option<String>,
}

/// Current health of one provider probe.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/host.d.ts")]
pub struct ProviderHealth {
    pub status: ProviderHealthStatus,
    pub detail: Option<String>,
}
