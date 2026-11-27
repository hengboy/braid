//! Git adapter failure types and their mapping onto the host port contract.

use braid_core::ports::PortError;
use braid_protocol::error::ErrorCode;

/// A Git adapter failure carrying the wire classification the runtime must surface.
///
/// The adapter runs the `git` executable directly, so an unclassified spawn or command failure is
/// reported as [`ErrorCode::GitUnavailable`]; callers that can distinguish a conflict, a dirty
/// working tree or an invalid request construct the specific code instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitError {
    code: ErrorCode,
    message: String,
}

impl GitError {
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

    pub(crate) fn validation(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationFailed, message)
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub(crate) fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidState, message)
    }

    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, message)
    }

    pub(crate) fn dirty_worktree(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::DirtyWorktree, message)
    }

    pub(crate) fn worktree_conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::WorktreeConflict, message)
    }

    pub(crate) fn git_unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::GitUnavailable, message)
    }
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for GitError {}

impl From<std::io::Error> for GitError {
    fn from(error: std::io::Error) -> Self {
        Self::git_unavailable(format!("git process: {error}"))
    }
}

impl From<GitError> for PortError {
    fn from(error: GitError) -> Self {
        PortError::new(error.code, error.message)
    }
}
