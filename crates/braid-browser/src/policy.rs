//! Three-layer browser security policy: URL rules, redirects, sensitive pages and downloads.
//!
//! Every decision is made on the host, never delegated to an LLM or the calling agent client.
//! Hard blocks (non-HTTP protocols, cloud metadata, unmasked link-local, private networks and
//! localhost ports that were not explicitly allowed, and sensitive identity/payment hosts)
//! cannot be overridden by space rules.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use braid_protocol::browser::{
    BrowserActionPermission, BrowserApprovalActionKind, BrowserPolicy, PolicyDecision,
    UrlPolicyRule,
};
use url::{Host, Url};

use crate::error::{BrowserError, BrowserResult};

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
    pub approval_kind: Option<BrowserApprovalActionKind>,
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

/// Host-enforced URL, redirect, upload, download and sensitive-page policy engine.
#[derive(Debug, Clone)]
pub struct PolicyEngine {
    sensitive_hosts: Vec<String>,
    executable_extensions: Vec<String>,
}

impl Default for PolicyEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PolicyEngine {
    /// Create a policy engine with the built-in hard-block lists.
    pub fn new() -> Self {
        Self {
            sensitive_hosts: BUILTIN_SENSITIVE_HOSTS
                .iter()
                .map(|host| (*host).to_owned())
                .collect(),
            executable_extensions: HIGH_RISK_DOWNLOAD_EXTENSIONS
                .iter()
                .map(|extension| (*extension).to_owned())
                .collect(),
        }
    }

    /// Built-in, non-removable sensitive hosts.
    pub fn sensitive_hosts(&self) -> &[String] {
        &self.sensitive_hosts
    }

    /// High-risk executable/active download extensions.
    pub fn executable_extensions(&self) -> &[String] {
        &self.executable_extensions
    }

    /// Evaluate one URL for a wire permission class.
    pub fn evaluate_url(
        &self,
        policy: &BrowserPolicy,
        url: &str,
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        self.evaluate(policy, url, PolicyPermission::from(permission))
    }

    /// Evaluate one URL for an extended permission class, including script evaluation.
    pub fn evaluate(
        &self,
        policy: &BrowserPolicy,
        url: &str,
        permission: PolicyPermission,
    ) -> PolicyEvaluation {
        let Ok(parsed) = Url::parse(url) else {
            return deny(None, "invalid URL");
        };
        let scheme = parsed.scheme().to_ascii_lowercase();

        if matches!(scheme.as_str(), "data" | "blob") {
            if permission == PolicyPermission::DownloadUrl {
                return evaluation(
                    PolicyDecision::Ask,
                    None,
                    Some("data/blob downloads require single confirmation"),
                    permission,
                );
            }
            return deny(None, "protocol is hard-blocked by the host");
        }
        if !matches!(scheme.as_str(), "http" | "https") {
            return deny(None, "protocol is hard-blocked by the host");
        }

        if let Some(reason) = self.hard_block_reason(policy, &parsed) {
            return deny(None, reason);
        }

        if self.is_sensitive_parsed(&parsed) && permission != PolicyPermission::ReadUrl {
            return deny(
                None,
                "sensitive identity or payment host requires human handoff",
            );
        }

        let origin = origin_of(&parsed);
        if policy
            .blocked_origins
            .iter()
            .any(|blocked| origin_pattern_matches(&parsed, blocked))
            || policy
                .blocked_origins
                .iter()
                .any(|blocked| origin_matches(&origin, blocked))
        {
            return deny(None, "origin is blocked by the space policy");
        }

        if permission == PolicyPermission::EvaluateScript {
            if !policy.allow_script_evaluation {
                return deny(None, "script evaluation is disabled by the space policy");
            }
            return evaluation(
                PolicyDecision::Ask,
                None,
                Some("script evaluation requires explicit approval"),
                permission,
            );
        }

        if permission == PolicyPermission::Unknown {
            return deny(None, "unknown permission class");
        }

        let wire_permission = match permission {
            PolicyPermission::ReadUrl => BrowserActionPermission::ReadUrl,
            PolicyPermission::ExecuteUrl => BrowserActionPermission::ExecuteUrl,
            PolicyPermission::DownloadUrl => BrowserActionPermission::DownloadUrl,
            PolicyPermission::UploadFile => BrowserActionPermission::UploadFile,
            PolicyPermission::EvaluateScript | PolicyPermission::Unknown => {
                BrowserActionPermission::Unknown
            }
        };
        let lowered_url = url.to_ascii_lowercase();

        let mut candidates: Vec<PolicyEvaluation> = policy
            .rules
            .iter()
            .filter(|rule| rule.action == wire_permission)
            .filter(|rule| url_matches(&lowered_url, &rule.url_pattern.to_ascii_lowercase()))
            .map(|rule| from_rule(rule, permission))
            .collect();

        if policy
            .allowed_origins
            .iter()
            .any(|allowed| origin_pattern_matches(&parsed, allowed))
            || (matches!(
                permission,
                PolicyPermission::ReadUrl | PolicyPermission::ExecuteUrl
            ) && policy
                .trusted_dev_origins
                .iter()
                .any(|origin| origin_pattern_matches(&parsed, origin)))
        {
            candidates.push(evaluation(PolicyDecision::Allow, None, None, permission));
        }

        if candidates.is_empty() {
            let decision = match permission {
                PolicyPermission::ReadUrl => policy.default_read,
                PolicyPermission::ExecuteUrl => policy.default_execute,
                PolicyPermission::DownloadUrl => policy.default_download,
                PolicyPermission::UploadFile => policy.default_upload,
                PolicyPermission::EvaluateScript => PolicyDecision::Deny,
                PolicyPermission::Unknown => PolicyDecision::Deny,
            };
            return evaluation(decision, None, None, permission);
        }

        select_highest_precedence(candidates)
    }

    /// Evaluate a script evaluation request; denied by default and strong-ask when enabled.
    pub fn evaluate_script(&self, policy: &BrowserPolicy, url: &str) -> PolicyEvaluation {
        self.evaluate(policy, url, PolicyPermission::EvaluateScript)
    }

    /// Evaluate one hop of a 3xx redirect chain independently.
    ///
    /// Both the hop status and the target URL are validated; a cross-origin redirect to a
    /// forbidden protocol, cloud metadata, private network, disallowed localhost port or blocked
    /// origin is intercepted before the browser follows it.
    pub fn evaluate_redirect_hop(
        &self,
        policy: &BrowserPolicy,
        from_url: &str,
        to_url: &str,
        status_code: u16,
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        if !(300..400).contains(&status_code) {
            return deny(None, "redirect hop status must be a 3xx response");
        }
        let Ok(from) = Url::parse(from_url) else {
            return deny(None, "invalid redirect source URL");
        };
        if !matches!(from.scheme(), "http" | "https") {
            return deny(None, "redirect source protocol is hard-blocked by the host");
        }
        if Url::parse(to_url).is_err() {
            return deny(None, "invalid redirect target URL");
        }
        if self.is_sensitive_host(from_url) && permission != BrowserActionPermission::ReadUrl {
            return deny(None, "redirect source is a sensitive host");
        }
        let mut result = self.evaluate_url(policy, to_url, permission);
        if result.decision != PolicyDecision::Allow && result.reason.is_none() {
            result.reason = Some(format!("redirect target blocked at hop {to_url}"));
        }
        result
    }

    /// Evaluate every hop of a redirect chain independently.
    pub fn evaluate_redirect_chain(
        &self,
        policy: &BrowserPolicy,
        hops: &[String],
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        for hop in hops {
            let result = self.evaluate_url(policy, hop, permission);
            if result.decision != PolicyDecision::Allow {
                return result;
            }
        }
        evaluation(
            PolicyDecision::Allow,
            None,
            None,
            PolicyPermission::from(permission),
        )
    }

    /// Whether a URL targets a built-in identity provider or payment page.
    pub fn is_sensitive_host(&self, url: &str) -> bool {
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        self.is_sensitive_parsed(&parsed)
    }

    /// Return `HumanHandoffRequired` when an interactive action targets a sensitive host.
    pub fn evaluate_interaction(
        &self,
        policy: &BrowserPolicy,
        url: &str,
        permission: BrowserActionPermission,
    ) -> BrowserResult<PolicyEvaluation> {
        if self.is_sensitive_host(url) && permission != BrowserActionPermission::ReadUrl {
            return Err(BrowserError::HumanHandoffRequired(format!(
                "sensitive identity or payment host: {}",
                Url::parse(url)
                    .ok()
                    .and_then(|parsed| parsed.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "unknown host".to_owned())
            )));
        }
        Ok(self.evaluate_url(policy, url, permission))
    }

    /// Whether a URL requires a human handoff without applying a policy.
    pub fn check_human_handoff(&self, url: &str) -> BrowserResult<()> {
        if self.is_sensitive_host(url) {
            Err(BrowserError::HumanHandoffRequired(url.to_owned()))
        } else {
            Ok(())
        }
    }

    /// Whether a download filename or MIME type is executable/active and hard-blocked for agents.
    pub fn is_executable_download(&self, filename: &str, mime: &str) -> bool {
        let trimmed = filename.trim().trim_end_matches('.').to_ascii_lowercase();
        let extension = trimmed.rsplit('.').next().unwrap_or_default();
        if self.executable_extensions.contains(&extension.to_owned()) {
            return true;
        }
        matches!(
            mime.trim().to_ascii_lowercase().as_str(),
            "text/html"
                | "application/xhtml+xml"
                | "image/svg+xml"
                | "text/xml"
                | "application/xml"
                | "application/wasm"
                | "application/x-msdownload"
                | "application/x-msdos-program"
                | "application/vnd.microsoft.portable-executable"
                | "application/x-executable"
                | "application/x-dosexec"
                | "application/x-mach-binary"
                | "application/x-sh"
                | "application/x-apple-diskimage"
        )
    }

    /// Evaluate a download request: executable/active downloads are hard-blocked, `data:` and
    /// `blob:` downloads require one explicit confirmation, other URLs follow `download_url`.
    pub fn evaluate_download(
        &self,
        policy: &BrowserPolicy,
        url: &str,
        filename: &str,
        mime: &str,
    ) -> PolicyEvaluation {
        if self.is_executable_download(filename, mime) {
            return deny(None, "executable or active download type is hard-blocked");
        }
        let scheme = Url::parse(url)
            .map(|parsed| parsed.scheme().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(scheme.as_str(), "data" | "blob") {
            return evaluation(
                PolicyDecision::Ask,
                None,
                Some("data/blob downloads require single confirmation"),
                PolicyPermission::DownloadUrl,
            );
        }
        self.evaluate(policy, url, PolicyPermission::DownloadUrl)
    }

    /// Whether an operation requires explicit approval.
    pub fn requires_approval(
        &self,
        policy: &BrowserPolicy,
        permission: BrowserActionPermission,
    ) -> PolicyEvaluation {
        let mut result = self.evaluate_url(policy, "https://example.invalid/", permission);
        result.requires_approval = result.decision == PolicyDecision::Ask;
        result
    }

    fn is_sensitive_parsed(&self, parsed: &Url) -> bool {
        let Some(host) = parsed.host_str() else {
            return false;
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.sensitive_hosts
            .iter()
            .any(|sensitive| host == *sensitive || host.ends_with(&format!(".{sensitive}")))
    }

    fn hard_block_reason(&self, policy: &BrowserPolicy, parsed: &Url) -> Option<&'static str> {
        let Some(host) = parsed.host() else {
            return Some("URL has no host");
        };
        match host {
            Host::Domain(domain) => {
                let domain = domain.trim_end_matches('.').to_ascii_lowercase();
                if is_metadata_domain(&domain) {
                    return Some("cloud metadata host is hard-blocked by the host");
                }
                if is_localhost_domain(&domain) {
                    if !localhost_explicitly_allowed(policy, parsed) {
                        return Some(
                            "localhost port is not explicitly allowed by the space policy",
                        );
                    }
                    return None;
                }
                None
            }
            Host::Ipv4(ip) => ip_hard_block_reason(policy, parsed, IpAddr::V4(ip)),
            Host::Ipv6(ip) => ip_hard_block_reason(policy, parsed, IpAddr::V6(ip)),
        }
    }
}

const BUILTIN_SENSITIVE_HOSTS: &[&str] = &[
    "accounts.google.com",
    "login.microsoftonline.com",
    "login.live.com",
    "appleid.apple.com",
    "okta.com",
    "auth0.com",
    "checkout.stripe.com",
    "billing.stripe.com",
    "paypal.com",
    "adyen.com",
    "braintreegateway.com",
    "pay.google.com",
    "alipay.com",
    "pay.weixin.qq.com",
];

const HIGH_RISK_DOWNLOAD_EXTENSIONS: &[&str] = &[
    "exe", "dmg", "pkg", "msi", "bat", "cmd", "ps1", "sh", "dll", "so", "dylib", "html", "htm",
    "svg", "xml", "wasm", "app", "command",
];

fn evaluation(
    decision: PolicyDecision,
    rule_id: Option<String>,
    reason: Option<&str>,
    permission: PolicyPermission,
) -> PolicyEvaluation {
    let requires_approval = decision == PolicyDecision::Ask;
    let approval_kind = requires_approval.then_some(match permission {
        PolicyPermission::UploadFile => BrowserApprovalActionKind::UploadFile,
        PolicyPermission::DownloadUrl => BrowserApprovalActionKind::DownloadFile,
        PolicyPermission::EvaluateScript => BrowserApprovalActionKind::ScriptEvaluation,
        _ => BrowserApprovalActionKind::RequestHuman,
    });
    PolicyEvaluation {
        decision,
        rule_id,
        reason: reason.map(str::to_owned),
        requires_approval,
        approval_kind,
    }
}

fn from_rule(rule: &UrlPolicyRule, permission: PolicyPermission) -> PolicyEvaluation {
    let requires_approval = rule.decision == PolicyDecision::Ask;
    let approval_kind = requires_approval.then_some(match permission {
        PolicyPermission::UploadFile => BrowserApprovalActionKind::UploadFile,
        PolicyPermission::DownloadUrl => BrowserApprovalActionKind::DownloadFile,
        PolicyPermission::EvaluateScript => BrowserApprovalActionKind::ScriptEvaluation,
        _ => BrowserApprovalActionKind::RequestHuman,
    });
    PolicyEvaluation {
        decision: rule.decision,
        rule_id: Some(rule.rule_id.clone()),
        reason: rule.reason.clone(),
        requires_approval,
        approval_kind,
    }
}

fn deny(rule_id: Option<String>, reason: &str) -> PolicyEvaluation {
    PolicyEvaluation {
        decision: PolicyDecision::Deny,
        rule_id,
        reason: Some(reason.to_owned()),
        requires_approval: false,
        approval_kind: None,
    }
}

fn decision_rank(decision: PolicyDecision) -> u8 {
    match decision {
        PolicyDecision::Allow => 0,
        PolicyDecision::Ask => 1,
        PolicyDecision::Deny | PolicyDecision::Unknown => 2,
    }
}

fn select_highest_precedence(candidates: Vec<PolicyEvaluation>) -> PolicyEvaluation {
    let mut best = candidates[0].clone();
    let mut best_rank = decision_rank(best.decision);
    for candidate in candidates.into_iter().skip(1) {
        let rank = decision_rank(candidate.decision);
        if rank > best_rank {
            best = candidate;
            best_rank = rank;
        }
    }
    best
}

fn is_metadata_domain(domain: &str) -> bool {
    matches!(
        domain,
        "metadata.google.internal"
            | "metadata.goog"
            | "metadata.azure.com"
            | "instance-data"
            | "instance-data.ec2.internal"
            | "metadata"
    )
}

fn is_localhost_domain(domain: &str) -> bool {
    domain == "localhost"
        || domain.ends_with(".localhost")
        || domain == "localhost.localdomain"
        || domain == "ip6-localhost"
}

fn ip_hard_block_reason(policy: &BrowserPolicy, parsed: &Url, ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => ipv4_hard_block_reason(policy, parsed, v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                if ipv4_is_metadata(v4) {
                    return Some("cloud metadata address is hard-blocked by the host");
                }
                if v4.is_loopback() {
                    if !localhost_explicitly_allowed(policy, parsed) {
                        return Some("loopback port is not explicitly allowed by the space policy");
                    }
                    return None;
                }
                return ipv4_hard_block_reason(policy, parsed, v4);
            }
            if v6.is_loopback() {
                if !localhost_explicitly_allowed(policy, parsed) {
                    return Some("loopback port is not explicitly allowed by the space policy");
                }
                return None;
            }
            if ipv6_is_link_local(v6) {
                return Some("IPv6 link-local address is hard-blocked by the host");
            }
            if ipv6_is_unique_local(v6) {
                if !origin_explicitly_allowed(policy, parsed) {
                    return Some(
                        "private IPv6 network is not explicitly allowed by the space policy",
                    );
                }
                return None;
            }
            if v6.is_unspecified() || v6.is_multicast() {
                return Some("non-routable IPv6 address is hard-blocked by the host");
            }
            None
        }
    }
}

fn ipv4_hard_block_reason(
    policy: &BrowserPolicy,
    parsed: &Url,
    ip: Ipv4Addr,
) -> Option<&'static str> {
    if ipv4_is_metadata(ip) {
        return Some("cloud metadata address is hard-blocked by the host");
    }
    if ip.is_link_local() {
        return Some("link-local address is hard-blocked by the host");
    }
    if ip.is_loopback() {
        if !localhost_explicitly_allowed(policy, parsed) {
            return Some("loopback port is not explicitly allowed by the space policy");
        }
        return None;
    }
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() || ip.octets()[0] == 0 {
        return Some("non-routable IPv4 address is hard-blocked by the host");
    }
    if ip.is_private() || ipv4_is_shared(ip) {
        if !origin_explicitly_allowed(policy, parsed) {
            return Some("private network is not explicitly allowed by the space policy");
        }
        return None;
    }
    None
}

fn ipv4_is_metadata(ip: Ipv4Addr) -> bool {
    matches!(
        ip.octets(),
        [169, 254, 169, 254] | [100, 100, 100, 200] | [192, 0, 0, 192] | [169, 254, 170, 2]
    )
}

fn ipv4_is_shared(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0xc0) == 64
}

fn ipv6_is_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn ipv6_is_unique_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn effective_port(parsed: &Url) -> Option<u16> {
    parsed.port_or_known_default()
}

fn localhost_explicitly_allowed(policy: &BrowserPolicy, parsed: &Url) -> bool {
    if let Some(port) = effective_port(parsed)
        && policy.allowed_localhost_ports.contains(&port)
    {
        return true;
    }
    origin_explicitly_allowed(policy, parsed)
}

fn origin_explicitly_allowed(policy: &BrowserPolicy, parsed: &Url) -> bool {
    policy
        .allowed_origins
        .iter()
        .any(|pattern| origin_pattern_matches(parsed, pattern))
        || policy
            .trusted_dev_origins
            .iter()
            .any(|pattern| origin_pattern_matches(parsed, pattern))
}

fn origin_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    match url.port() {
        Some(port) => format!("{}://{}:{}", url.scheme(), host, port),
        None => format!("{}://{}", url.scheme(), host),
    }
}

/// Exact scheme/host/effective-port origin matching, including `*.example.com` host wildcards.
/// Port ambiguity is never wildcarded, so `localhost:3000` never matches `localhost:8080`.
pub(crate) fn origin_pattern_matches(url: &Url, pattern: &str) -> bool {
    let pattern = pattern.trim().trim_end_matches('/').to_ascii_lowercase();
    if pattern.is_empty() {
        return false;
    }
    if let Ok(parsed) = Url::parse(&pattern) {
        return parsed.scheme().eq_ignore_ascii_case(url.scheme())
            && host_matches(
                url.host_str().unwrap_or_default(),
                parsed.host_str().unwrap_or_default(),
            )
            && effective_port(&parsed) == effective_port(url);
    }
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return false;
    };
    let (host_pattern, expected_port) = match rest.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|ch| ch.is_ascii_digit()) => {
            (host, port.parse::<u16>().unwrap_or(0))
        }
        _ => (rest, default_port(scheme)),
    };
    if !scheme.eq_ignore_ascii_case(url.scheme()) {
        return false;
    }
    if Some(expected_port) != effective_port(url) {
        return false;
    }
    host_matches(url.host_str().unwrap_or_default(), host_pattern)
}

fn default_port(scheme: &str) -> u16 {
    match scheme {
        "http" => 80,
        "https" => 443,
        _ => 0,
    }
}

fn host_matches(host: &str, pattern: &str) -> bool {
    let host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let pattern = pattern
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Some(suffix) = pattern.strip_prefix("*.") {
        return host.ends_with(&format!(".{suffix}")) || host == suffix;
    }
    host == pattern
}

fn origin_matches(origin: &str, pattern: &str) -> bool {
    let pattern = pattern.trim().trim_end_matches('/').to_ascii_lowercase();
    origin == pattern
}

fn url_matches(url: &str, pattern: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    if !pattern.contains('*') {
        return url == pattern;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut cursor = 0usize;
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if index == 0 {
            if !url.starts_with(part) {
                return false;
            }
            cursor = part.len();
        } else if let Some(offset) = url[cursor..].find(part) {
            cursor += offset + part.len();
        } else {
            return false;
        }
    }
    pattern.ends_with('*') || cursor == url.len() || url.ends_with(parts[parts.len() - 1])
}
