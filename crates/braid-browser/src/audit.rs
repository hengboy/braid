//! Action audit trail, redacted network/console buffers, host facts and network log sanitization.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use braid_core::storage::Storage;
use braid_protocol::browser::{
    BrowserAction, BrowserActionResult, BrowserConsoleEntry, BrowserHostFacts, BrowserNetworkEntry,
};
use sha2::{Digest, Sha256};

use crate::error::BrowserResult;

/// Placeholder written over credential-bearing headers and query values.
pub const REDACTED_PLACEHOLDER: &str = "[REDACTED]";

/// Maximum UTF-8 byte length retained for one browser console entry's text.
pub const MAX_CONSOLE_TEXT_BYTES: usize = 2048;

/// Persists authoritative action audit rows and keeps bounded redacted network/console buffers.
pub struct BrowserAudit {
    storage: Storage,
    network: Mutex<HashMap<String, Vec<BrowserNetworkEntry>>>,
    console: Mutex<HashMap<String, Vec<BrowserConsoleEntry>>>,
    max_entries_per_session: usize,
}

impl BrowserAudit {
    /// Create an audit service.
    pub fn new(storage: Storage) -> Self {
        Self {
            storage,
            network: Mutex::new(HashMap::new()),
            console: Mutex::new(HashMap::new()),
            max_entries_per_session: 1_000,
        }
    }

    /// Persist a newly started action audit row.
    ///
    /// The input digest is normalized to a SHA-256 hex digest before persistence, so raw form
    /// input or page text supplied by a caller can never reach SQLite in plaintext.
    pub async fn record_action(&self, action: &BrowserAction) -> BrowserResult<()> {
        let mut sanitized = action.clone();
        sanitized.input_digest = normalize_action_digest(&sanitized.input_digest);
        sanitize_host_facts(&mut sanitized.host_facts);
        Ok(self.storage.insert_browser_action(&sanitized).await?)
    }

    /// Persist the terminal result of an action.
    pub async fn finish_action(
        &self,
        action_id: &str,
        result_status: BrowserActionResult,
        host_facts: &BrowserHostFacts,
        finished_at: Option<i64>,
    ) -> BrowserResult<Option<BrowserAction>> {
        let mut sanitized = host_facts.clone();
        sanitize_host_facts(&mut sanitized);
        Ok(self
            .storage
            .update_browser_action_result(action_id, result_status, &sanitized, finished_at)
            .await?)
    }

    /// List recent audited actions of a session.
    pub async fn list_actions(
        &self,
        session_id: &str,
        limit: i64,
    ) -> BrowserResult<Vec<BrowserAction>> {
        Ok(self.storage.list_browser_actions(session_id, limit).await?)
    }

    /// Store a redacted network entry in memory.
    pub fn record_network_entry(&self, mut entry: BrowserNetworkEntry) {
        redact_network_entry(&mut entry);
        let session = entry.session_id.clone();
        let mut guard = self
            .network
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let entries = guard.entry(session).or_default();
        entries.push(entry);
        if entries.len() > self.max_entries_per_session {
            let overflow = entries.len() - self.max_entries_per_session;
            entries.drain(0..overflow);
        }
    }

    /// List captured network entries of a session.
    pub fn list_network(&self, session_id: &str) -> Vec<BrowserNetworkEntry> {
        let mut entries = self
            .network
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        for entry in &mut entries {
            redact_network_entry(entry);
        }
        entries
    }

    /// Store a redacted, length-bounded console entry in memory.
    pub fn record_console_entry(&self, mut entry: BrowserConsoleEntry) {
        redact_console_entry(&mut entry);
        let session = entry.session_id.clone();
        let mut guard = self
            .console
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let entries = guard.entry(session).or_default();
        entries.push(entry);
        if entries.len() > self.max_entries_per_session {
            let overflow = entries.len() - self.max_entries_per_session;
            entries.drain(0..overflow);
        }
    }

    /// List captured console entries of a session.
    pub fn list_console(&self, session_id: &str) -> Vec<BrowserConsoleEntry> {
        self.console
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Clear all captured console entries of a session.
    pub fn clear_console(&self, session_id: &str) {
        self.console
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(session_id);
    }
}

/// Truncate `text` to at most `max_bytes` UTF-8 bytes without splitting a character.
pub fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Redact credential patterns and URL query/fragment secrets from free-form text or HTML snippets.
pub fn redact_sensitive_text(raw: &str) -> String {
    let urls_redacted = redact_embedded_urls(raw);
    let bearer_redacted = redact_bearer_tokens(&urls_redacted);
    let sk_redacted = redact_sk_tokens(&bearer_redacted);
    redact_sensitive_key_values(&sk_redacted)
}

/// Redact sensitive secrets and enforce the 2048-byte UTF-8 text budget on a console entry.
pub fn redact_console_entry(entry: &mut BrowserConsoleEntry) {
    entry.text = truncate_utf8_bytes(&redact_sensitive_text(&entry.text), MAX_CONSOLE_TEXT_BYTES);
    if let Some(url) = &mut entry.url {
        *url = redact_url(url);
    }
}

fn redact_embedded_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while cursor < input.len() {
        let slice = &input[cursor..];
        let next_http = slice.find("http://");
        let next_https = slice.find("https://");
        let Some(rel) = (match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }) else {
            out.push_str(slice);
            break;
        };
        out.push_str(&slice[..rel]);
        let start = cursor + rel;
        let url_tail = &input[start..];
        let mut url_len = url_tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}')
            })
            .unwrap_or(url_tail.len());
        while url_len > 0
            && matches!(
                url_tail.as_bytes()[url_len - 1],
                b',' | b';' | b'.' | b'!' | b'?'
            )
        {
            url_len -= 1;
        }
        let candidate = &url_tail[..url_len];
        out.push_str(&redact_url(candidate));
        cursor = start + url_len;
    }
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if lower_bytes[i..].starts_with(b"bearer ") && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            let prefix_end = i + "bearer ".len();
            let mut token_start = prefix_end;
            while token_start < bytes.len() && bytes[token_start] == b' ' {
                token_start += 1;
            }
            if input[token_start..].starts_with(REDACTED_PLACEHOLDER) {
                let end = token_start + REDACTED_PLACEHOLDER.len();
                out.push_str(&input[i..end]);
                i = end;
                continue;
            }
            let mut token_end = token_start;
            while token_end < bytes.len() && !is_value_delimiter(bytes[token_end]) {
                token_end += 1;
            }
            if token_end > token_start {
                out.push_str(&input[i..token_start]);
                out.push_str(REDACTED_PLACEHOLDER);
                i = token_end;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_sk_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"sk-") && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            let mut end = i + 3;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-' | b'.'))
            {
                end += 1;
            }
            if end - (i + 3) >= 6 {
                out.push_str(REDACTED_PLACEHOLDER);
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

const SENSITIVE_TEXT_KEYS: &[&str] = &[
    "access_token",
    "refresh_token",
    "id_token",
    "auth_token",
    "api_token",
    "client_secret",
    "csrf_token",
    "xsrf_token",
    "api_key",
    "api-key",
    "apikey",
    "password",
    "passwd",
    "secret",
    "csrf",
    "xsrf",
];

fn redact_sensitive_key_values(input: &str) -> String {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if let Some((key_end, sep_pos)) = match_sensitive_key_assignment(bytes, lower_bytes, i) {
            // Preserve the key, optional closing quote, separator and spaces after separator.
            let mut val_start = sep_pos + 1;
            while val_start < bytes.len() && matches!(bytes[val_start], b' ' | b'\t') {
                val_start += 1;
            }
            if val_start < bytes.len() && matches!(bytes[val_start], b'"' | b'\'') {
                let quote = bytes[val_start];
                let mut val_end = val_start + 1;
                while val_end < bytes.len() {
                    if bytes[val_end] == b'\\' && val_end + 1 < bytes.len() {
                        val_end += 2;
                        continue;
                    }
                    if bytes[val_end] == quote {
                        break;
                    }
                    val_end += 1;
                }
                if val_end < bytes.len() && bytes[val_end] == quote {
                    out.push_str(&input[i..=val_start]);
                    out.push_str(REDACTED_PLACEHOLDER);
                    out.push(quote as char);
                    i = val_end + 1;
                    continue;
                }
            }
            if input[val_start..].starts_with(REDACTED_PLACEHOLDER) {
                let end = val_start + REDACTED_PLACEHOLDER.len();
                out.push_str(&input[i..end]);
                i = end;
                continue;
            }
            let mut val_end = val_start;
            while val_end < bytes.len() && !is_value_delimiter(bytes[val_end]) {
                val_end += 1;
            }
            if val_end > val_start {
                out.push_str(&input[i..val_start]);
                out.push_str(REDACTED_PLACEHOLDER);
                i = val_end;
                continue;
            }
            // Key had no value to redact; emit through the key so we make progress.
            out.push_str(&input[i..key_end]);
            i = key_end;
            continue;
        }
        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn match_sensitive_key_assignment(
    bytes: &[u8],
    lower_bytes: &[u8],
    pos: usize,
) -> Option<(usize, usize)> {
    // Allow boundary before the key (start of text, non-identifier char, or after a prefix like `data-` / `x-`).
    if pos > 0 && bytes[pos - 1].is_ascii_alphanumeric() {
        return None;
    }
    for &key in SENSITIVE_TEXT_KEYS {
        let key_bytes = key.as_bytes();
        if !lower_bytes[pos..].starts_with(key_bytes) {
            continue;
        }
        let key_end = pos + key_bytes.len();
        if key_end < bytes.len() && is_ident_byte(bytes[key_end]) {
            continue;
        }
        let mut sep = key_end;
        if sep < bytes.len() && matches!(bytes[sep], b'"' | b'\'') {
            sep += 1;
        }
        while sep < bytes.len() && matches!(bytes[sep], b' ' | b'\t') {
            sep += 1;
        }
        if sep < bytes.len() && matches!(bytes[sep], b'=' | b':') {
            return Some((key_end, sep));
        }
    }
    None
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_value_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'&' | b';' | b',' | b'"' | b'\'' | b'<' | b'>' | b')' | b']' | b'}'
        )
}

/// Remove credential-bearing headers and query parameters from a network entry.
pub fn redact_network_entry(entry: &mut BrowserNetworkEntry) {
    entry.url = redact_url(&entry.url);
    entry.redacted_headers = redact_headers(&entry.redacted_headers);
}

/// Redact OAuth, API key and session secrets from a URL query string and fragment.
pub fn redact_url(raw: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(raw) else {
        return raw.to_owned();
    };
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(key, value)| {
            if is_sensitive_param(&key) {
                (key.into_owned(), REDACTED_PLACEHOLDER.to_owned())
            } else {
                (key.into_owned(), value.into_owned())
            }
        })
        .collect();
    if !pairs.is_empty() {
        parsed.query_pairs_mut().clear().extend_pairs(pairs);
    }
    if let Some(fragment) = parsed.fragment().map(str::to_owned) {
        let redacted_fragment = redact_fragment(&fragment);
        if redacted_fragment != fragment {
            parsed.set_fragment(Some(&redacted_fragment));
        }
    }
    if parsed.password().is_some() {
        let _ = parsed.set_password(Some(REDACTED_PLACEHOLDER));
    }
    parsed.to_string()
}

/// Redact sensitive request/response headers case-insensitively.
pub fn redact_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            if is_sensitive_header(name) {
                (name.clone(), REDACTED_PLACEHOLDER.to_owned())
            } else {
                (name.clone(), redact_url(value))
            }
        })
        .collect()
}

/// SHA-256 digest of an action input, prefixed with `sha256:`.
pub fn digest_action_input(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    format!("sha256:{}", hex::encode(digest))
}

/// SHA-256 digest of a JSON action input, prefixed with `sha256:`.
pub fn digest_action_input_json(input: &serde_json::Value) -> String {
    digest_action_input(&input.to_string())
}

/// Whether a value already has the canonical `sha256:<64 lowercase hex>` shape.
pub fn is_action_digest(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("sha256:") else {
        return false;
    };
    rest.len() == 64
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn normalize_action_digest(value: &str) -> String {
    if is_action_digest(value) {
        value.to_owned()
    } else {
        digest_action_input(value)
    }
}

fn is_sensitive_param(key: &str) -> bool {
    let lowered = key.to_ascii_lowercase();
    matches!(
        lowered.as_str(),
        "code"
            | "access_token"
            | "id_token"
            | "refresh_token"
            | "token"
            | "auth_token"
            | "api_token"
            | "api_key"
            | "apikey"
            | "api-key"
            | "client_secret"
            | "secret"
            | "password"
            | "passwd"
            | "pwd"
            | "session"
            | "sessionid"
            | "session_id"
            | "sig"
            | "signature"
            | "x-amz-signature"
            | "state"
    ) || lowered.contains("token")
        || lowered.contains("secret")
        || lowered.contains("password")
}

fn is_sensitive_header(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    matches!(
        lowered.as_str(),
        "cookie"
            | "set-cookie"
            | "authorization"
            | "proxy-authorization"
            | "x-api-key"
            | "x-auth-token"
            | "x-access-token"
            | "x-csrf-token"
            | "x-xsrf-token"
            | "api-key"
    ) || lowered.contains("token")
        || lowered.contains("api-key")
        || lowered.contains("apikey")
        || lowered.contains("secret")
        || lowered.contains("password")
}

fn redact_fragment(fragment: &str) -> String {
    if !fragment.contains('=') {
        return fragment.to_owned();
    }
    let pairs: Vec<String> = fragment
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, _)) if is_sensitive_param(key) => {
                format!("{key}={REDACTED_PLACEHOLDER}")
            }
            _ => pair.to_owned(),
        })
        .collect();
    pairs.join("&")
}

/// Builder for host-authoritative [`BrowserHostFacts`] recorded with each audited action.
#[derive(Debug, Clone, Default)]
pub struct HostFactsBuilder {
    facts: Vec<String>,
    visited_origins: Vec<String>,
    blocked: Vec<String>,
    user_denied: Vec<String>,
    final_url: Option<String>,
    origin: Option<String>,
    navigation_hops: Vec<String>,
    blocked_redirect_count: u32,
    uploads_cleared: bool,
    masked: bool,
    download_path: Option<String>,
    screenshot_blob_sha256: Option<String>,
}

impl HostFactsBuilder {
    /// Create an empty host-facts builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one actually visited origin (deduplicated in order).
    pub fn record_origin(&mut self, origin: &str) {
        let normalized = origin_of_url(origin).unwrap_or_else(|| origin.to_owned());
        if !self.visited_origins.contains(&normalized) {
            self.visited_origins.push(normalized.clone());
            self.facts.push(format!("visited_origin:{normalized}"));
        }
        if !self.navigation_hops.contains(&normalized) {
            self.navigation_hops.push(normalized.clone());
        }
        self.origin = Some(normalized);
    }

    /// Record one navigation hop URL and its origin.
    pub fn record_navigation_hop(&mut self, url: &str) {
        self.navigation_hops.push(url.to_owned());
        self.final_url = Some(url.to_owned());
        if let Some(origin) = origin_of_url(url) {
            if !self.visited_origins.contains(&origin) {
                self.visited_origins.push(origin.clone());
                self.facts.push(format!("visited_origin:{origin}"));
            }
            self.origin = Some(origin);
        }
    }

    /// Record a blocked request or redirect hop.
    pub fn record_blocked(&mut self, reason: &str) {
        self.blocked.push(reason.to_owned());
        self.facts.push(format!("blocked:{reason}"));
    }

    /// Record a blocked redirect hop, incrementing `blocked_redirect_count`.
    pub fn record_blocked_redirect(&mut self, target: &str, reason: &str) {
        self.blocked_redirect_count = self.blocked_redirect_count.saturating_add(1);
        self.record_blocked(&format!("redirect:{target}:{reason}"));
    }

    /// Record an explicit user denial decision.
    pub fn record_user_denied(&mut self, action: &str) {
        self.user_denied.push(action.to_owned());
        self.facts.push(format!("user_denied:{action}"));
    }

    /// Set the final URL after navigation.
    pub fn set_final_url(&mut self, url: &str) {
        self.final_url = Some(url.to_owned());
    }

    /// Record the latest screenshot Blob SHA-256.
    pub fn set_screenshot_blob_sha256(&mut self, sha256: &str) {
        self.screenshot_blob_sha256 = Some(sha256.to_owned());
        self.facts.push(format!("screenshot_blob_sha256:{sha256}"));
    }

    /// Record that a download was quarantined to a sandbox path.
    pub fn set_download_path(&mut self, path: &str) {
        self.download_path = Some(path.to_owned());
        self.facts.push(format!("download_path:{path}"));
    }

    /// Record whether staged uploads were cleared on this action.
    pub fn set_uploads_cleared(&mut self, cleared: bool) {
        self.uploads_cleared = cleared;
        if cleared {
            self.facts.push("uploads_cleared:true".to_owned());
        }
    }

    /// Record whether sensitive page pixels or snapshot content were masked.
    pub fn set_masked(&mut self, masked: bool) {
        self.masked = masked;
        if masked {
            self.facts.push("masked:true".to_owned());
        }
    }

    /// Build the authoritative facts payload.
    pub fn build(self) -> BrowserHostFacts {
        BrowserHostFacts {
            facts: self.facts,
            final_url: self.final_url,
            origin: self.origin,
            navigation_hops: self.navigation_hops,
            blocked_redirect_count: self.blocked_redirect_count,
            uploads_cleared: self.uploads_cleared,
            masked: self.masked,
            download_path: self.download_path,
            screenshot_blob_sha256: self.screenshot_blob_sha256,
        }
    }
}

/// Scrub credential material and URL query secrets from facts before persistence.
pub fn sanitize_host_facts(facts: &mut BrowserHostFacts) {
    for fact in &mut facts.facts {
        *fact = redact_fact(fact);
    }
    if let Some(url) = &mut facts.final_url {
        *url = redact_url(url);
    }
    for hop in &mut facts.navigation_hops {
        *hop = redact_url(hop);
    }
}

fn redact_fact(fact: &str) -> String {
    if let Some((prefix, rest)) = fact.split_once(":http") {
        format!(
            "{prefix}:http{}",
            redact_url(&format!("http{rest}")).trim_start_matches("http")
        )
    } else if let Some((prefix, rest)) = fact.split_once(":https") {
        format!(
            "{prefix}:https{}",
            redact_url(&format!("https{rest}")).trim_start_matches("https")
        )
    } else {
        fact.to_owned()
    }
}

fn origin_of_url(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw).ok()?;
    let host = parsed.host_str()?.to_owned();
    Some(match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    })
}
