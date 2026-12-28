//! Unified error type for the browser control plane.

use braid_core::error::CoreError;
use braid_protocol::browser::BrowserErrorCode;
use thiserror::Error;

/// Failure surfaced by storage, CDP, engine, policy, lease and action execution.
#[derive(Debug, Error)]
pub enum BrowserError {
    /// The caller presented a fencing token that no longer owns the session.
    #[error(
        "browser control lease revoked; call browser_control with action 'wait' or 'acquire' to obtain a fresh fencing_token (or action 'status' to inspect the owner), and call browser_request_human if a human still controls the page"
    )]
    ControlRevoked,
    /// A snapshot reference is stale or the page changed since the snapshot was captured.
    #[error(
        "browser snapshot reference is stale; call browser_snapshot to capture fresh refs and retry"
    )]
    StaleSnapshot,
    /// The URL/action policy denied the operation.
    #[error("policy denied: {0}")]
    PolicyDenied(String),
    /// A sensitive page or interactive challenge requires a human operator.
    #[error("human handoff required: {0}")]
    HumanHandoffRequired(String),
    /// The operation requires an explicit approval decision before continuing.
    #[error("approval required: {0}")]
    ApprovalRequired(String),
    /// The browser session was closed or crashed.
    #[error(
        "browser session is closed; call browser_session_open to open a new session (or reopen the page with browser_session_open url)"
    )]
    SessionClosed,
    /// Staged uploads were cleared after a cross-domain navigation.
    #[error("staged uploads were cleared after crossing to another domain")]
    UploadClearedOnCrossDomain,
    /// A per-space or per-host resource quota was exceeded.
    #[error("browser resource limit exceeded: {0}")]
    ResourceLimitExceeded(String),
    /// No local browser runtime is installed and CfT has not been prepared.
    #[error("browser runtime is not installed")]
    BrowserNotInstalled,
    /// The requested browser row does not exist.
    #[error("browser resource not found: {0}")]
    NotFound(String),
    /// The control lease expired before the operation completed.
    #[error(
        "browser control lease expired; call browser_control with action 'acquire' or 'wait' to obtain a new lease and fencing_token, or browser_request_human if a human must take over the page"
    )]
    LeaseExpired,
    /// A caller supplied an invalid request.
    #[error("invalid browser request: {0}")]
    InvalidRequest(String),
    /// The host does not support the requested capability.
    #[error("unsupported browser capability: {0}")]
    Unsupported(String),
    /// The CDP transport or protocol reported a failure.
    #[error("CDP error: {0}")]
    Cdp(String),
    /// Persistence failed.
    #[error("storage error: {0}")]
    Storage(#[from] CoreError),
    /// Local filesystem operation failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    /// An invariant was violated.
    #[error("internal browser error: {0}")]
    Internal(String),
}

impl BrowserError {
    /// Stable machine-readable code shared with HTTP, WS and MCP clients.
    pub fn code(&self) -> BrowserErrorCode {
        match self {
            Self::ControlRevoked => BrowserErrorCode::ControlRevoked,
            Self::StaleSnapshot => BrowserErrorCode::StaleSnapshot,
            Self::PolicyDenied(_) => BrowserErrorCode::PolicyDenied,
            Self::HumanHandoffRequired(_) => BrowserErrorCode::HumanHandoffRequired,
            Self::ApprovalRequired(_) => BrowserErrorCode::ApprovalRequired,
            Self::SessionClosed => BrowserErrorCode::SessionClosed,
            Self::UploadClearedOnCrossDomain => BrowserErrorCode::UploadClearedOnCrossDomain,
            Self::ResourceLimitExceeded(_) => BrowserErrorCode::ResourceLimitExceeded,
            Self::BrowserNotInstalled => BrowserErrorCode::BrowserNotInstalled,
            Self::NotFound(_) => BrowserErrorCode::NotFound,
            Self::LeaseExpired => BrowserErrorCode::LeaseExpired,
            Self::InvalidRequest(_) | Self::Unsupported(_) | Self::Io(_) => {
                BrowserErrorCode::InvalidRequest
            }
            Self::Storage(CoreError::InvalidState(_)) => BrowserErrorCode::ControlRevoked,
            Self::Storage(_) | Self::Cdp(_) | Self::Serialization(_) | Self::Internal(_) => {
                BrowserErrorCode::Internal
            }
        }
    }
}

/// Convenience result alias for the browser crate.
pub type BrowserResult<T> = Result<T, BrowserError>;

#[cfg(test)]
mod tests {
    use super::BrowserError;

    #[test]
    fn control_errors_include_actionable_recovery_hints() {
        let revoked = BrowserError::ControlRevoked.to_string();
        assert!(revoked.contains("browser_control"), "{revoked}");
        assert!(
            revoked.contains("wait") && revoked.contains("acquire"),
            "{revoked}"
        );
        assert!(revoked.contains("fencing_token"), "{revoked}");
        assert!(revoked.contains("browser_request_human"), "{revoked}");

        let expired = BrowserError::LeaseExpired.to_string();
        assert!(!expired.contains("renew"), "{expired}");
        assert!(expired.contains("browser_control"), "{expired}");
        assert!(expired.contains("fencing_token"), "{expired}");
        assert!(
            expired.contains("wait") && expired.contains("acquire"),
            "{expired}"
        );
        assert!(expired.contains("browser_request_human"), "{expired}");

        let stale = BrowserError::StaleSnapshot.to_string();
        assert!(stale.contains("browser_snapshot"), "{stale}");

        let closed = BrowserError::SessionClosed.to_string();
        assert!(closed.contains("browser_session_open"), "{closed}");
    }
}
