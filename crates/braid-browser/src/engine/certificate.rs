//! Structured navigation error classification and loopback-only local certificate trust.
//!
//! Navigation failures reported by Chromium (for example `net::ERR_CONNECTION_REFUSED` or
//! `net::ERR_CERT_AUTHORITY_INVALID`) are classified into stable wire kinds so clients can render
//! actionable recovery cards. Temporary certificate bypass is strictly restricted to loopback
//! development hosts (`localhost`, `*.localhost`, `127.0.0.0/8`, `[::1]`) via short-lived,
//! single-use challenges bound to `(session_id, origin, error_code)`. Public sites, private LAN
//! addresses and cloud metadata endpoints are never eligible.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use braid_protocol::browser::{BrowserNavigationError, BrowserNavigationErrorKind};
use url::{Host, Url};
use uuid::Uuid;

use crate::error::{BrowserError, BrowserResult};

/// Default lifetime of a single-use loopback certificate approval challenge (5 minutes).
pub const DEFAULT_CERT_CHALLENGE_TTL_MS: i64 = 5 * 60 * 1_000;

/// Returns whether `url` strictly targets a local loopback host (`localhost`, `*.localhost`,
/// `127.0.0.0/8`, or `[::1]`) over `http:` or `https:`.
///
/// Private LAN addresses, link-local / cloud metadata endpoints, and public domains always return
/// `false`.
pub fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    match parsed.host() {
        Some(Host::Domain(domain)) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            normalized == "localhost" || normalized.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

/// Canonical `scheme://host[:port]` origin for an `http:` or `https:` URL.
pub fn canonical_origin(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    })
}

/// Classify a raw Chromium navigation failure string into a structured [`BrowserNavigationError`].
///
/// Pure function: `challenge_id` is always `None` here and is populated only by
/// [`LocalCertificateTrustController`] when a loopback certificate error is registered for a live
/// session.
pub fn classify_navigation_error(
    url: &str,
    raw_error: &str,
    now_ms: i64,
) -> BrowserNavigationError {
    let error_code = extract_error_code(raw_error);
    let upper = error_code.to_ascii_uppercase();
    let kind = classify_code(&upper);
    let can_proceed_unsafe =
        kind == BrowserNavigationErrorKind::CertInvalid && is_loopback_url(url);
    let auto_retry_eligible = matches!(
        kind,
        BrowserNavigationErrorKind::ConnectionRefused
            | BrowserNavigationErrorKind::Offline
            | BrowserNavigationErrorKind::TimedOut
    );
    let message = default_error_message(kind, can_proceed_unsafe, raw_error);

    BrowserNavigationError {
        kind,
        url: url.to_owned(),
        error_code,
        message,
        can_proceed_unsafe,
        auto_retry_eligible,
        challenge_id: None,
        occurred_at: now_ms,
    }
}

fn extract_error_code(raw_error: &str) -> String {
    let trimmed = raw_error.trim();
    if let Some(index) = trimmed.find("ERR_") {
        let token: String = trimmed[index..]
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect();
        if !token.is_empty() {
            return token;
        }
    }
    let upper = trimmed.to_ascii_uppercase();
    if let Some(index) = upper.find("ERR_") {
        let token: String = upper[index..]
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect();
        if !token.is_empty() {
            return token;
        }
    }
    if trimmed.is_empty() {
        "ERR_FAILED".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn classify_code(code: &str) -> BrowserNavigationErrorKind {
    if code == "ERR_CONNECTION_REFUSED" {
        return BrowserNavigationErrorKind::ConnectionRefused;
    }
    if code == "ERR_NAME_NOT_RESOLVED"
        || code == "ERR_NAME_RESOLUTION_FAILED"
        || code.starts_with("ERR_DNS_")
    {
        return BrowserNavigationErrorKind::DnsFailed;
    }
    if code == "ERR_TIMED_OUT" || code == "ERR_CONNECTION_TIMED_OUT" {
        return BrowserNavigationErrorKind::TimedOut;
    }
    if code.starts_with("ERR_CERT_")
        || code.starts_with("ERR_SSL_")
        || code == "ERR_BAD_SSL_CLIENT_AUTH_CERT"
        || code == "ERR_INSECURE_RESPONSE"
    {
        return BrowserNavigationErrorKind::CertInvalid;
    }
    if code == "ERR_INTERNET_DISCONNECTED"
        || code == "ERR_NETWORK_CHANGED"
        || code == "ERR_ADDRESS_UNREACHABLE"
    {
        return BrowserNavigationErrorKind::Offline;
    }
    if code == "ERR_CONNECTION_RESET"
        || code == "ERR_CONNECTION_CLOSED"
        || code == "ERR_CONNECTION_ABORTED"
        || code == "ERR_EMPTY_RESPONSE"
    {
        return BrowserNavigationErrorKind::ConnectionReset;
    }
    if code.starts_with("ERR_BLOCKED_BY_")
        || code == "ERR_ABORTED"
        || code == "ERR_ACCESS_DENIED"
        || code == "ERR_UNSAFE_PORT"
        || code == "ERR_DISALLOWED_URL_SCHEME"
    {
        return BrowserNavigationErrorKind::Blocked;
    }
    BrowserNavigationErrorKind::Other
}

fn default_error_message(
    kind: BrowserNavigationErrorKind,
    can_proceed_unsafe: bool,
    raw_error: &str,
) -> String {
    match kind {
        BrowserNavigationErrorKind::ConnectionRefused => {
            "Connection refused by the server".to_owned()
        }
        BrowserNavigationErrorKind::DnsFailed => "Domain name could not be resolved".to_owned(),
        BrowserNavigationErrorKind::TimedOut => {
            "Connection timed out while loading the page".to_owned()
        }
        BrowserNavigationErrorKind::CertInvalid => {
            if can_proceed_unsafe {
                "Local development server presented an untrusted HTTPS certificate".to_owned()
            } else {
                "TLS certificate is invalid or untrusted".to_owned()
            }
        }
        BrowserNavigationErrorKind::Offline => "Network appears to be offline".to_owned(),
        BrowserNavigationErrorKind::ConnectionReset => {
            "Connection was reset by the server".to_owned()
        }
        BrowserNavigationErrorKind::Blocked => "Navigation was blocked".to_owned(),
        BrowserNavigationErrorKind::Other | BrowserNavigationErrorKind::Unknown => {
            let trimmed = raw_error.trim();
            if trimmed.is_empty() {
                "Failed to load page".to_owned()
            } else {
                trimmed.to_owned()
            }
        }
    }
}

#[derive(Debug, Clone)]
struct PendingCertChallenge {
    session_id: String,
    origin: String,
    url: String,
    error_code: String,
    expires_at: i64,
}

/// Verified challenge returned when an operator approves a loopback self-signed certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedCertificateChallenge {
    pub session_id: String,
    pub origin: String,
    pub url: String,
    pub error_code: String,
}

#[derive(Default)]
struct ControllerState {
    pending: HashMap<String, PendingCertChallenge>,
    trusted_origins_by_session: HashMap<String, HashSet<String>>,
}

/// Session-scoped controller for single-use loopback self-signed certificate bypasses.
pub struct LocalCertificateTrustController {
    ttl_ms: i64,
    state: Mutex<ControllerState>,
}

impl Default for LocalCertificateTrustController {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalCertificateTrustController {
    /// Create a controller with the default 5-minute challenge TTL.
    pub fn new() -> Self {
        Self::with_ttl_ms(DEFAULT_CERT_CHALLENGE_TTL_MS)
    }

    /// Create a controller with a custom challenge TTL in milliseconds.
    pub fn with_ttl_ms(ttl_ms: i64) -> Self {
        Self {
            ttl_ms: ttl_ms.max(1),
            state: Mutex::new(ControllerState::default()),
        }
    }

    /// Issue a single-use challenge bound to `(session_id, origin, error_code)`.
    ///
    /// Returns `None` for any non-loopback URL.
    pub fn issue_challenge(&self, session_id: &str, url: &str, error_code: &str) -> Option<String> {
        self.issue_challenge_at(session_id, url, error_code, braid_core::now_ms())
    }

    /// Deterministic variant of [`Self::issue_challenge`] accepting an explicit timestamp.
    pub fn issue_challenge_at(
        &self,
        session_id: &str,
        url: &str,
        error_code: &str,
        now_ms: i64,
    ) -> Option<String> {
        if session_id.trim().is_empty() || !is_loopback_url(url) {
            return None;
        }
        let origin = canonical_origin(url)?;
        let challenge_id = format!("cert-{}", Uuid::now_v7());
        let mut state = self.lock_state();
        prune_expired(&mut state, now_ms);
        state.pending.insert(
            challenge_id.clone(),
            PendingCertChallenge {
                session_id: session_id.to_owned(),
                origin,
                url: url.to_owned(),
                error_code: error_code.to_owned(),
                expires_at: now_ms.saturating_add(self.ttl_ms),
            },
        );
        Some(challenge_id)
    }

    /// Attach a loopback certificate challenge to `error` when eligible, and enforce that
    /// non-loopback failures never advertise `can_proceed_unsafe`.
    pub fn attach_challenge_if_eligible(
        &self,
        session_id: &str,
        error: &mut BrowserNavigationError,
    ) {
        if error.kind == BrowserNavigationErrorKind::CertInvalid && is_loopback_url(&error.url) {
            let challenge_id = self.issue_challenge(session_id, &error.url, &error.error_code);
            error.can_proceed_unsafe = challenge_id.is_some();
            error.challenge_id = challenge_id;
        } else {
            error.can_proceed_unsafe = false;
            error.challenge_id = None;
        }
    }

    /// Validate and consume one challenge, recording the approved loopback origin for `session_id`.
    pub fn approve_challenge(
        &self,
        session_id: &str,
        challenge_id: &str,
    ) -> BrowserResult<ApprovedCertificateChallenge> {
        self.approve_challenge_at(session_id, challenge_id, braid_core::now_ms())
    }

    /// Deterministic variant of [`Self::approve_challenge`] accepting an explicit timestamp.
    pub fn approve_challenge_at(
        &self,
        session_id: &str,
        challenge_id: &str,
        now_ms: i64,
    ) -> BrowserResult<ApprovedCertificateChallenge> {
        let challenge_id = challenge_id.trim();
        if challenge_id.is_empty() {
            return Err(BrowserError::InvalidRequest(
                "challenge_id must not be empty".to_owned(),
            ));
        }
        let mut state = self.lock_state();
        let Some(existing) = state.pending.get(challenge_id) else {
            return Err(BrowserError::NotFound(format!(
                "certificate challenge `{challenge_id}`"
            )));
        };
        if existing.session_id != session_id {
            return Err(BrowserError::InvalidRequest(
                "certificate challenge does not belong to this session".to_owned(),
            ));
        }
        if now_ms > existing.expires_at {
            state.pending.remove(challenge_id);
            return Err(BrowserError::InvalidRequest(
                "certificate challenge has expired".to_owned(),
            ));
        }
        let entry = state.pending.remove(challenge_id).ok_or_else(|| {
            BrowserError::NotFound(format!("certificate challenge `{challenge_id}`"))
        })?;
        if !is_loopback_url(&entry.url) {
            return Err(BrowserError::PolicyDenied(
                "certificate bypass is strictly limited to loopback origins".to_owned(),
            ));
        }
        state
            .trusted_origins_by_session
            .entry(session_id.to_owned())
            .or_default()
            .insert(entry.origin.clone());
        Ok(ApprovedCertificateChallenge {
            session_id: entry.session_id,
            origin: entry.origin,
            url: entry.url,
            error_code: entry.error_code,
        })
    }

    /// Returns whether `url` is a loopback URL whose origin was approved for `session_id`.
    pub fn is_origin_trusted(&self, session_id: &str, url: &str) -> bool {
        if !is_loopback_url(url) {
            return false;
        }
        let Some(origin) = canonical_origin(url) else {
            return false;
        };
        self.lock_state()
            .trusted_origins_by_session
            .get(session_id)
            .is_some_and(|origins| origins.contains(&origin))
    }

    /// Returns whether `session_id` currently holds any active loopback certificate approval.
    pub fn has_trusted_origins(&self, session_id: &str) -> bool {
        self.lock_state()
            .trusted_origins_by_session
            .get(session_id)
            .is_some_and(|origins| !origins.is_empty())
    }

    /// Called when `session_id` navigates to `url`.
    ///
    /// If the session previously enabled a loopback certificate bypass and `url` leaves that
    /// approved loopback origin (including any non-loopback host), clears the session's trusted
    /// origin set and returns `true` so the caller disables `Security.setIgnoreCertificateErrors`.
    pub fn on_session_navigated(&self, session_id: &str, url: &str) -> bool {
        let mut state = self.lock_state();
        let Some(origins) = state.trusted_origins_by_session.get(session_id) else {
            return false;
        };
        if origins.is_empty() {
            state.trusted_origins_by_session.remove(session_id);
            return false;
        }
        let still_trusted = is_loopback_url(url)
            && canonical_origin(url).is_some_and(|origin| origins.contains(&origin));
        if still_trusted {
            return false;
        }
        state.trusted_origins_by_session.remove(session_id);
        true
    }

    /// Clear all pending challenges and approved loopback origins for `session_id`.
    ///
    /// Returns `true` when the session had active certificate trust that should be disabled.
    pub fn on_session_closed(&self, session_id: &str) -> bool {
        let mut state = self.lock_state();
        state
            .pending
            .retain(|_, challenge| challenge.session_id != session_id);
        state
            .trusted_origins_by_session
            .remove(session_id)
            .is_some_and(|origins| !origins.is_empty())
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ControllerState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

fn prune_expired(state: &mut ControllerState, now_ms: i64) {
    state
        .pending
        .retain(|_, challenge| now_ms <= challenge.expires_at);
}

#[cfg(test)]
mod tests {
    use braid_protocol::browser::BrowserNavigationErrorKind;

    use super::*;

    #[test]
    fn classify_navigation_error_table_covers_all_chromium_codes_and_loopback_gate() {
        struct Case<'a> {
            url: &'a str,
            raw: &'a str,
            expected_kind: BrowserNavigationErrorKind,
            expected_code: &'a str,
            expected_unsafe: bool,
            expected_retry: bool,
        }

        let cases = [
            Case {
                url: "http://localhost:3000/",
                raw: "net::ERR_CONNECTION_REFUSED",
                expected_kind: BrowserNavigationErrorKind::ConnectionRefused,
                expected_code: "ERR_CONNECTION_REFUSED",
                expected_unsafe: false,
                expected_retry: true,
            },
            Case {
                url: "https://missing.example/",
                raw: "net::ERR_NAME_NOT_RESOLVED",
                expected_kind: BrowserNavigationErrorKind::DnsFailed,
                expected_code: "ERR_NAME_NOT_RESOLVED",
                expected_unsafe: false,
                expected_retry: false,
            },
            Case {
                url: "https://slow.example/",
                raw: "net::ERR_TIMED_OUT",
                expected_kind: BrowserNavigationErrorKind::TimedOut,
                expected_code: "ERR_TIMED_OUT",
                expected_unsafe: false,
                expected_retry: true,
            },
            Case {
                url: "https://localhost:8443/app",
                raw: "net::ERR_CERT_AUTHORITY_INVALID",
                expected_kind: BrowserNavigationErrorKind::CertInvalid,
                expected_code: "ERR_CERT_AUTHORITY_INVALID",
                expected_unsafe: true,
                expected_retry: false,
            },
            Case {
                url: "https://127.0.0.1:8443/",
                raw: "net::ERR_CERT_COMMON_NAME_INVALID",
                expected_kind: BrowserNavigationErrorKind::CertInvalid,
                expected_code: "ERR_CERT_COMMON_NAME_INVALID",
                expected_unsafe: true,
                expected_retry: false,
            },
            Case {
                url: "https://[::1]:8443/",
                raw: "net::ERR_CERT_DATE_INVALID",
                expected_kind: BrowserNavigationErrorKind::CertInvalid,
                expected_code: "ERR_CERT_DATE_INVALID",
                expected_unsafe: true,
                expected_retry: false,
            },
            Case {
                url: "https://api.localhost:8443/",
                raw: "net::ERR_CERT_AUTHORITY_INVALID",
                expected_kind: BrowserNavigationErrorKind::CertInvalid,
                expected_code: "ERR_CERT_AUTHORITY_INVALID",
                expected_unsafe: true,
                expected_retry: false,
            },
            Case {
                url: "https://expired.badssl.com/",
                raw: "net::ERR_CERT_AUTHORITY_INVALID",
                expected_kind: BrowserNavigationErrorKind::CertInvalid,
                expected_code: "ERR_CERT_AUTHORITY_INVALID",
                expected_unsafe: false,
                expected_retry: false,
            },
            Case {
                url: "https://192.168.1.10:8443/",
                raw: "net::ERR_CERT_AUTHORITY_INVALID",
                expected_kind: BrowserNavigationErrorKind::CertInvalid,
                expected_code: "ERR_CERT_AUTHORITY_INVALID",
                expected_unsafe: false,
                expected_retry: false,
            },
            Case {
                url: "https://169.254.169.254/latest/meta-data",
                raw: "net::ERR_CERT_AUTHORITY_INVALID",
                expected_kind: BrowserNavigationErrorKind::CertInvalid,
                expected_code: "ERR_CERT_AUTHORITY_INVALID",
                expected_unsafe: false,
                expected_retry: false,
            },
            Case {
                url: "https://example.com/",
                raw: "net::ERR_INTERNET_DISCONNECTED",
                expected_kind: BrowserNavigationErrorKind::Offline,
                expected_code: "ERR_INTERNET_DISCONNECTED",
                expected_unsafe: false,
                expected_retry: true,
            },
            Case {
                url: "https://example.com/",
                raw: "net::ERR_CONNECTION_RESET",
                expected_kind: BrowserNavigationErrorKind::ConnectionReset,
                expected_code: "ERR_CONNECTION_RESET",
                expected_unsafe: false,
                expected_retry: false,
            },
            Case {
                url: "https://example.com/",
                raw: "net::ERR_BLOCKED_BY_CLIENT",
                expected_kind: BrowserNavigationErrorKind::Blocked,
                expected_code: "ERR_BLOCKED_BY_CLIENT",
                expected_unsafe: false,
                expected_retry: false,
            },
            Case {
                url: "https://example.com/",
                raw: "net::ERR_BLOCKED_BY_RESPONSE",
                expected_kind: BrowserNavigationErrorKind::Blocked,
                expected_code: "ERR_BLOCKED_BY_RESPONSE",
                expected_unsafe: false,
                expected_retry: false,
            },
            Case {
                url: "https://example.com/",
                raw: "net::ERR_TOO_MANY_REDIRECTS",
                expected_kind: BrowserNavigationErrorKind::Other,
                expected_code: "ERR_TOO_MANY_REDIRECTS",
                expected_unsafe: false,
                expected_retry: false,
            },
        ];

        for case in cases {
            let classified = classify_navigation_error(case.url, case.raw, 1_700_000_000_000);
            assert_eq!(classified.kind, case.expected_kind, "raw={}", case.raw);
            assert_eq!(
                classified.error_code, case.expected_code,
                "raw={}",
                case.raw
            );
            assert_eq!(
                classified.can_proceed_unsafe, case.expected_unsafe,
                "url={} raw={}",
                case.url, case.raw
            );
            assert_eq!(
                classified.auto_retry_eligible, case.expected_retry,
                "raw={}",
                case.raw
            );
            assert_eq!(classified.url, case.url);
            assert_eq!(classified.challenge_id, None);
            assert_eq!(classified.occurred_at, 1_700_000_000_000);
            assert!(!classified.message.is_empty());
        }
    }

    #[test]
    fn loopback_controller_rejects_public_and_private_hosts() {
        let controller = LocalCertificateTrustController::new();
        for forbidden in [
            "https://example.com/",
            "https://self-signed.badssl.com/",
            "https://192.168.1.5:8443/",
            "https://10.0.0.2:8443/",
            "https://169.254.169.254/",
            "file:///etc/hosts",
        ] {
            assert!(
                !is_loopback_url(forbidden),
                "should not be loopback: {forbidden}"
            );
            assert_eq!(
                controller.issue_challenge("s-1", forbidden, "ERR_CERT_AUTHORITY_INVALID"),
                None
            );
            let mut err =
                classify_navigation_error(forbidden, "net::ERR_CERT_AUTHORITY_INVALID", 10);
            controller.attach_challenge_if_eligible("s-1", &mut err);
            assert!(!err.can_proceed_unsafe);
            assert_eq!(err.challenge_id, None);
        }
    }

    #[test]
    fn loopback_controller_enforces_single_use_session_binding_ttl_and_navigation_reset() {
        let controller = LocalCertificateTrustController::with_ttl_ms(300_000);
        let challenge = controller
            .issue_challenge_at(
                "s-1",
                "https://localhost:8443/dashboard",
                "ERR_CERT_AUTHORITY_INVALID",
                1_000,
            )
            .expect("loopback challenge should be issued");

        // Wrong session cannot redeem another session's challenge.
        let wrong_session = controller.approve_challenge_at("s-2", &challenge, 2_000);
        assert!(matches!(
            wrong_session,
            Err(BrowserError::InvalidRequest(_))
        ));

        // Correct session redeems once and records loopback origin.
        let approved = controller
            .approve_challenge_at("s-1", &challenge, 2_000)
            .expect("challenge should approve");
        assert_eq!(approved.origin, "https://localhost:8443");
        assert_eq!(approved.url, "https://localhost:8443/dashboard");
        assert!(controller.is_origin_trusted("s-1", "https://localhost:8443/settings"));
        assert!(!controller.is_origin_trusted("s-1", "https://localhost:9443/"));
        assert!(!controller.is_origin_trusted("s-2", "https://localhost:8443/dashboard"));

        // Replaying the same challenge fails.
        let replay = controller.approve_challenge_at("s-1", &challenge, 3_000);
        assert!(matches!(replay, Err(BrowserError::NotFound(_))));

        // Navigating within the same approved loopback origin keeps trust.
        assert!(!controller.on_session_navigated("s-1", "https://localhost:8443/other"));
        assert!(controller.has_trusted_origins("s-1"));

        // Navigating away to a public origin revokes trust and signals reset.
        assert!(controller.on_session_navigated("s-1", "https://example.com/"));
        assert!(!controller.has_trusted_origins("s-1"));
        assert!(!controller.is_origin_trusted("s-1", "https://localhost:8443/dashboard"));

        // Expired challenge is rejected and cleaned up.
        let expiring = controller
            .issue_challenge_at(
                "s-1",
                "https://127.0.0.1:8443/",
                "ERR_CERT_AUTHORITY_INVALID",
                10_000,
            )
            .expect("loopback challenge should be issued");
        let expired = controller.approve_challenge_at("s-1", &expiring, 310_001);
        assert!(matches!(expired, Err(BrowserError::InvalidRequest(_))));
        assert!(!controller.has_trusted_origins("s-1"));

        // Closing a session clears both trusted origins and pending challenges.
        let closing = controller
            .issue_challenge_at("s-close", "https://[::1]:8443/", "ERR_CERT_DATE_INVALID", 1)
            .unwrap();
        let _ = controller
            .approve_challenge_at("s-close", &closing, 2)
            .unwrap();
        let pending_on_close = controller
            .issue_challenge_at(
                "s-close",
                "https://localhost:8443/",
                "ERR_CERT_DATE_INVALID",
                3,
            )
            .unwrap();
        assert!(controller.on_session_closed("s-close"));
        assert!(!controller.has_trusted_origins("s-close"));
        assert!(matches!(
            controller.approve_challenge_at("s-close", &pending_on_close, 4),
            Err(BrowserError::NotFound(_))
        ));
    }
}
