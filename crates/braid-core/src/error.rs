//! Error type shared by every fallible operation in the host core.

use thiserror::Error;

/// Failure surfaced by storage, host identity, blob storage and the turn runtime.
///
/// Variants stay explicit so callers can react to a timeout, a missing row or a rejected hash
/// without parsing error strings; the `#[from]` conversions keep lower-level failures from being
/// flattened into a single opaque message.
#[derive(Debug, Error)]
pub enum CoreError {
    /// SQLite rejected a statement or the connection failed.
    #[error("storage error: {0}")]
    Storage(#[from] sqlx::Error),

    /// An embedded migration could not be applied.
    #[error("migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    /// A filesystem operation failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// A persisted JSON document could not be decoded or encoded.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    /// The requested row, file or blob does not exist.
    #[error("not found")]
    NotFound,

    /// A content hash is not a lowercase SHA-256 hex digest.
    #[error("invalid hash")]
    InvalidHash,

    /// A caller supplied a value the operation cannot accept.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// A request is not allowed in the current state or context.
    #[error("invalid request: {0}")]
    InvalidRequest(String),

    /// A credential is missing, expired or revoked.
    #[error("unauthorized: {0}")]
    Unauthorized(String),

    /// A caller exceeded an attempt or cooldown budget.
    #[error("rate limited: {0}")]
    RateLimited(String),

    /// The requested transition is not legal for the current persisted state.
    #[error("invalid state: {0}")]
    InvalidState(String),

    /// A bounded operation exceeded its deadline.
    #[error("operation timed out")]
    Timeout,

    /// The provider subprocess or its protocol reported a failure.
    #[error("provider error: {0}")]
    Provider(String),

    /// An invariant was violated; this indicates a bug rather than caller error.
    #[error("internal error: {0}")]
    Internal(String),
}
