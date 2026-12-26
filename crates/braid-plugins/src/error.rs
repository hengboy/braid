//! Error type shared by plugin validation, storage, sidecar and service operations.

use thiserror::Error;

/// Failure surfaced by the plugin host runtime.
#[derive(Debug, Error)]
pub enum PluginError {
    /// A filesystem operation failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// A persisted JSON document could not be decoded or encoded.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    /// Strict manifest or package validation rejected the candidate.
    #[error("validation failed: {0}")]
    Validation(String),

    /// The requested plugin or version does not exist on this host.
    #[error("plugin not found: {0}")]
    NotFound(String),

    /// The requested lifecycle transition is not legal in the current state.
    #[error("invalid plugin state: {0}")]
    InvalidState(String),

    /// An update expands execution privileges or capabilities and needs explicit approval.
    #[error("access_growth: {0}")]
    AccessGrowth(String),

    /// A plugin archive could not be extracted or was unsafe.
    #[error("archive error: {0}")]
    Archive(String),

    /// Deterministic tree hashing failed.
    #[error("hash error: {0}")]
    Hash(String),

    /// A sidecar subprocess failed, exited or returned a protocol error.
    #[error("sidecar error: {0}")]
    Sidecar(String),
}

impl PluginError {
    /// Stable machine-readable error category for callers that do not inspect variants.
    pub fn category(&self) -> &'static str {
        match self {
            Self::Io(_) => "io",
            Self::Serialization(_) => "serialization",
            Self::Validation(_) => "validation",
            Self::NotFound(_) => "not_found",
            Self::InvalidState(_) => "invalid_state",
            Self::AccessGrowth(_) => "access_growth",
            Self::Archive(_) => "archive",
            Self::Hash(_) => "hash",
            Self::Sidecar(_) => "sidecar",
        }
    }
}

/// Convenience result alias.
pub type PluginResult<T> = Result<T, PluginError>;
