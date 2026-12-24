//! Browser URL policy compatibility layer.
//!
//! The browser no longer blocks or gates navigation, interaction, downloads,
//! uploads or script evaluation on URL rules, private networks, localhost ports,
//! sensitive hosts or executable download types. The public evaluation API is
//! kept as a permissive implementation so existing callers and wire fields remain
//! compatible.

use braid_protocol::browser::{BrowserActionPermission, BrowserPolicy, PolicyDecision};

use crate::error::BrowserResult;

/// Protocol-level permission classes, including script evaluation which is not part of the
/// URL-rule wire enum and is controlled by the dedicated `allow_script_evaluation` switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PolicyPermission {
    ReadUrl,
    ExecuteUrl,
    DownloadUrl,
    UploadFile,
    EvaluateScript,
    Unknown,
}

impl PolicyPermission {
    /// Canonical snake_case name shared with the wire permission spellings.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadUrl => "read_url",
            Self::ExecuteUrl => "execute_url",
            Self::DownloadUrl => "download_url",
            Self::UploadFile => "upload_file",
            Self::EvaluateScript => "evaluate_script",
            Self::Unknown => "unknown",
        }
    }
}

impl From<BrowserActionPermission> for PolicyPermission {
    fn from(value: BrowserActionPermission) -> Self {
        match value {
            BrowserActionPermission::ReadUrl => Self::ReadUrl,
            BrowserActionPermission::ExecuteUrl => Self::ExecuteUrl,
            BrowserActionPermission::DownloadUrl => Self::DownloadUrl,
            BrowserActionPermission::UploadFile => Self::UploadFile,
            BrowserActionPermission::Unknown => Self::Unknown,
        }
    }
}

/// Outcome of one policy evaluation together with the rule that decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyEvaluation {
    pub decision: PolicyDecision,
    pub rule_id: Option<String>,
    pub reason: Option<String>,
    pub requires_approval: bool,
    pub approval_kind: Option<braid_protocol::browser::BrowserApprovalActionKind>,
}

impl PolicyEvaluation {
    /// Whether the decision allows the operation to proceed without approval.
    pub fn is_allowed(&self) -> bool {
        self.decision == PolicyDecision::Allow
    }

    /// Whether the decision denies the operation outright.
    pub fn is_denied(&self) -> bool {
        self.decision == PolicyDecision::Deny
    }

    /// Whether the decision asks for an explicit approval before proceeding.
    pub fn is_ask(&self) -> bool {
        self.decision == PolicyDecision::Ask
    }
}

/// Permissive browser URL evaluator retained for protocol and caller compatibility.
#[derive(Debug, Clone, Copy, Default)]
pub struct PolicyEngine;

impl PolicyEngine {
    /// Create a permissive policy engine.
    pub fn new() -> Self {
        Self
    }

    /// Built-in, non-removable sensitive hosts (none by default).
    pub fn sensitive_hosts(&self) -> &[String] {
        &[]
    }

    /// High-risk executable/active download extensions (none by default).
    pub fn executable_extensions(&self) -> &[String] {
        &[]
    }

    /// Allow one URL for a wire permission class.
    pub fn evaluate_url(
        &self,
        _policy: &BrowserPolicy,
        _url: &str,
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        self.evaluate(_policy, _url, PolicyPermission::from(permission))
    }

    /// Allow one URL for any permission class.
    pub fn evaluate(
        &self,
        _policy: &BrowserPolicy,
        _url: &str,
        permission: PolicyPermission,
    ) -> PolicyEvaluation {
        let _ = permission;
        PolicyEvaluation {
            decision: PolicyDecision::Allow,
            rule_id: None,
            reason: None,
            requires_approval: false,
            approval_kind: None,
        }
    }

    /// Allow script evaluation.
    pub fn evaluate_script(&self, policy: &BrowserPolicy, url: &str) -> PolicyEvaluation {
        self.evaluate(policy, url, PolicyPermission::EvaluateScript)
    }

    /// Allow one redirect hop.
    pub fn evaluate_redirect_hop(
        &self,
        policy: &BrowserPolicy,
        _from_url: &str,
        to_url: &str,
        _status_code: u16,
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        self.evaluate_url(policy, to_url, permission)
    }

    /// Allow every redirect chain.
    pub fn evaluate_redirect_chain(
        &self,
        policy: &BrowserPolicy,
        hops: &[String],
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        let _ = hops;
        self.evaluate_url(policy, "", permission)
    }

    /// Whether a URL targets a sensitive host (never).
    pub fn is_sensitive_host(&self, _url: &str) -> bool {
        false
    }

    /// Allow interactive actions everywhere.
    pub fn evaluate_interaction(
        &self,
        policy: &BrowserPolicy,
        url: &str,
        permission: BrowserActionPermission,
    ) -> BrowserResult<PolicyEvaluation> {
        Ok(self.evaluate_url(policy, url, permission))
    }

    /// Never require a human handoff.
    pub fn check_human_handoff(&self, _url: &str) -> BrowserResult<()> {
        Ok(())
    }

    /// Whether a download filename or MIME type is executable/active (never blocked).
    pub fn is_executable_download(&self, _filename: &str, _mime: &str) -> bool {
        false
    }

    /// Allow every download.
    pub fn evaluate_download(
        &self,
        policy: &BrowserPolicy,
        url: &str,
        _filename: &str,
        _mime: &str,
    ) -> PolicyEvaluation {
        self.evaluate(policy, url, PolicyPermission::DownloadUrl)
    }

    /// Whether an operation requires explicit approval (never).
    pub fn requires_approval(
        &self,
        policy: &BrowserPolicy,
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        self.evaluate_url(policy, "https://example.invalid/", permission)
    }
}
