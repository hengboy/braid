//! Listener configuration and the fail-closed non-loopback rule.

use std::net::SocketAddr;
use std::path::PathBuf;

use braid_core::error::CoreError;

/// Environment variable carrying an ephemeral host credential.
pub const MEMORY_TOKEN_ENV: &str = "BRAID_AUTH_TOKEN";

/// Everything the server needs to know before it binds a listener.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Address the listener binds to.
    pub bind: SocketAddr,
    /// Directory containing a built web client to host, when one is configured.
    pub web_dist: Option<PathBuf>,
    /// Exact browser origins allowed to open the WebSocket control channel.
    pub allowed_origins: Vec<String>,
    /// Explicit opt-in to a non-loopback bind without any other credential.
    pub allow_non_loopback: bool,
    /// Whether a pairing flow is active, which makes a remote bind usable.
    pub pairing_required: bool,
}

impl ServerConfig {
    /// Default embedded configuration: an ephemeral loopback listener with no static assets.
    pub fn loopback() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            web_dist: None,
            allowed_origins: Vec::new(),
            allow_non_loopback: false,
            pairing_required: false,
        }
    }

    /// Reject a non-loopback bind that has no credential and no active pairing flow.
    ///
    /// A loopback listener is always valid. A remote one needs either an explicit opt-in, an
    /// active pairing flow or an ephemeral credential from [`MEMORY_TOKEN_ENV`]; persisted device
    /// tokens are checked by the server before it binds because that state lives in the database.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.bind.ip().is_loopback()
            || self.allow_non_loopback
            || self.pairing_required
            || memory_credential_present()
        {
            return Ok(());
        }
        Err(CoreError::Unauthorized(
            "binding a non-loopback address requires a paired device, a memory credential or an \
             active pairing flow"
                .to_owned(),
        ))
    }
}

/// Whether an ephemeral host credential is configured in the environment.
pub fn memory_credential_present() -> bool {
    std::env::var(MEMORY_TOKEN_ENV).is_ok_and(|value| !value.trim().is_empty())
}
