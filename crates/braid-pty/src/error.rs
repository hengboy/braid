//! Terminal adapter failure types and their mapping onto the host port contract.

use braid_core::ports::PortError;
use braid_protocol::error::ErrorCode;

/// A terminal adapter failure carrying the wire classification the runtime must surface.
///
/// Spawning, writing and resizing run through a platform terminal backend, so an unclassified
/// backend failure is reported as [`ErrorCode::Internal`]; callers that can distinguish a missing
/// session, an invalid size or a refused spawn build the specific code instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtyError {
    code: ErrorCode,
    message: String,
}

impl PtyError {
    /// Build a failure with an explicit wire code and human-readable explanation.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The wire classification of this failure.
    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// The human-readable explanation.
    pub fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub(crate) fn validation(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationFailed, message)
    }

    pub(crate) fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidState, message)
    }

    pub(crate) fn quota_exceeded(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::QuotaExceeded, message)
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

impl std::fmt::Display for PtyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PtyError {}

impl From<PtyError> for PortError {
    fn from(error: PtyError) -> Self {
        let code = match error.code {
            ErrorCode::NotFound
            | ErrorCode::ValidationFailed
            | ErrorCode::InvalidState
            | ErrorCode::QuotaExceeded => error.code,
            _ => ErrorCode::Internal,
        };
        PortError::new(code, error.message)
    }
}
