//! Stable machine-readable error codes shared by HTTP, JSON-RPC and CLI surfaces.

use std::fmt;

wire_enum! {
    /// Canonical error taxonomy for both transport and domain failures.
    #[ts(export_to = "../../packages/protocol-ts/src/error.d.ts")]
    ErrorCode {
        ValidationFailed => "validation_failed",
        InvalidRequest => "invalid_request",
        Unauthenticated => "unauthenticated",
        Forbidden => "forbidden",
        NotFound => "not_found",
        Conflict => "conflict",
        RateLimited => "rate_limited",
        ProviderNotInstalled => "provider_not_installed",
        ProviderUnauthenticated => "provider_unauthenticated",
        ProviderError => "provider_error",
        AuthRequired => "auth_required",
        InvalidState => "invalid_state",
        QueueHeld => "queue_held",
        GitUnavailable => "git_unavailable",
        WorktreeConflict => "worktree_conflict",
        DirtyWorktree => "dirty_worktree",
        RestoreBlocked => "restore_blocked",
        QuotaExceeded => "quota_exceeded",
        ApprovalAlreadyResolved => "approval_already_resolved",
        BlobInvalidHash => "blob_invalid_hash",
        PayloadTooLarge => "payload_too_large",
        Unsupported => "unsupported",
        Internal => "internal",
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for ErrorCode {}
