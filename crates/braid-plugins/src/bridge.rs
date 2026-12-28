//! Host bridge port consumed by plugin sidecars through `host.*` JSON-RPC methods.
//!
//! The port lives inside `braid-plugins` so this crate never depends on the server. The host
//! supplies an implementation through [`crate::PluginServiceConfig::with_host_bridge`].

use braid_protocol::plugin::PluginCapability;

/// JSON-RPC error code returned when a sidecar calls a method without the granted capability.
pub const CAPABILITY_DENIED_CODE: i64 = -32003;
/// Canonical message paired with [`CAPABILITY_DENIED_CODE`].
pub const CAPABILITY_DENIED_MESSAGE: &str = "capability_denied";
/// Maximum serialized size of one isolated KV value.
pub const MAX_KV_VALUE_BYTES: usize = 1024 * 1024;
/// Maximum total isolated KV storage per plugin.
pub const MAX_KV_TOTAL_BYTES: u64 = 16 * 1024 * 1024;

/// Structured host bridge failure that maps one-to-one onto a JSON-RPC error.
#[derive(Debug, Clone, PartialEq)]
pub struct HostBridgeError {
    pub code: i64,
    pub message: String,
    pub data: Option<serde_json::Value>,
}

impl HostBridgeError {
    /// Construct an error with an explicit JSON-RPC code.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Attach additional machine-readable data.
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }

    /// Invalid parameters (`-32602`).
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }

    /// Requested host object not found (`-32004`).
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(-32004, message)
    }

    /// Bridge temporarily unavailable (`-32000`).
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(-32000, message)
    }

    /// Generic host failure (`-32000`).
    pub fn host_error(message: impl Into<String>) -> Self {
        Self::new(-32000, message)
    }
}

/// Host notification delivery sink implemented by the server.
#[async_trait::async_trait]
pub trait HostNotificationSink: Send + Sync {
    async fn notify(&self, plugin_key: &str, title: &str, body: &str) -> Result<(), String>;
}

/// Host services reachable from plugin sidecars after capability gating.
#[async_trait::async_trait]
pub trait HostBridge: Send + Sync {
    async fn providers_list(&self) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host provider bridge unavailable",
        ))
    }

    async fn workspace_read_info(
        &self,
        _project_id: Option<&str>,
        _thread_id: Option<&str>,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host workspace bridge unavailable",
        ))
    }

    async fn agent_team_agents_list(
        &self,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn agent_team_agents_upsert(
        &self,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn agent_team_agents_reset(
        &self,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn agent_team_agents_delete(
        &self,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn agent_team_agents_preview_prompt(
        &self,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn agent_team_playbooks_list(
        &self,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn agent_team_policy_get(&self) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn agent_team_policy_update(
        &self,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Err(HostBridgeError::unavailable(
            "host agent_team bridge unavailable",
        ))
    }

    async fn notifications_show(
        &self,
        _plugin_key: &str,
        _title: &str,
        _body: &str,
    ) -> Result<serde_json::Value, HostBridgeError> {
        Ok(serde_json::json!({
            "delivered": false,
            "degraded": true,
            "reason": "no_notification_bridge",
        }))
    }
}

/// Capability lookup for one `host.*` bridge method.
///
/// `None` means the method is unknown, `Some(None)` means the method needs no capability and
/// `Some(Some(capability))` names the capability that must be granted.
pub fn required_capability(method: &str) -> Option<Option<PluginCapability>> {
    use PluginCapability::*;
    Some(match method {
        "host.settings.get" | "host.settings.set" => Some(SettingsOwn),
        "host.storage.get" | "host.storage.set" | "host.storage.delete" | "host.storage.list" => {
            Some(StorageOwn)
        }
        "host.notifications.show" => Some(NotificationsShow),
        "host.providers.list" => Some(ProvidersRead),
        "host.workspace.read_info" => Some(WorkspaceRead),
        "host.agent_team.agents.list"
        | "host.agent_team.agents.preview_prompt"
        | "host.agent_team.playbooks.list"
        | "host.agent_team.policy.get" => Some(AgentOrchestrate),
        "host.agent_team.agents.upsert"
        | "host.agent_team.agents.reset"
        | "host.agent_team.agents.delete"
        | "host.agent_team.policy.update" => Some(SettingsOwn),
        "host.ui.invalidate" => None,
        _ => return None,
    })
}
