//! The single redaction policy shared by every host output surface.
//!
//! Braid logs provider traffic, request metadata, URLs and configuration text, so a device token,
//! pairing code or server password can appear inside an otherwise harmless message. Every surface
//! that emits such text — the rotating log sinks, the diagnostics bundle and the desktop shell —
//! must pass it through [`redact`] so the masking rule lives in one place instead of drifting per
//! call site.
//!
//! Masking is deliberately shape- and label-driven rather than a blanket rewrite: a credential is
//! masked while the surrounding label stays readable, so an operator can still tell an
//! `Authorization` header from a `Cookie`, and identifiers that Braid itself prints — standard
//! hyphenated UUIDs and the `braid.v1` subprotocol — survive unchanged.

/// Placeholder substituted for any value that looks like a credential.
const REDACTED: &str = "[redacted]";

/// Cookie carrying the paired browser session.
const SESSION_COOKIE: &str = "braid_session";

/// Shortest opaque token treated as a credential.
const OPAQUE_TOKEN_MIN_LEN: usize = 32;

/// Rewrite `value`, masking every credential the policy recognises.
///
/// The policy masks 64-character hex tokens, opaque Base64URL tokens of at least 32 characters,
/// the value following an `Authorization`, `Cookie`, `server password` or `password=` label, and
/// `auth.` WebSocket subprotocol values; `Bearer` and `Basic` scheme values are masked while the
/// scheme word stays readable. Standard hyphenated `8-4-4-4-12` UUIDs and short ordinary words are
/// preserved, and line breaks are kept so the result lines up with the original text.
pub fn redact(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for line in value.split_inclusive('\n') {
        output.push_str(&redact_line(line));
    }
    output
}

/// Rewrite one line, masking credentials in place and preserving its layout.
fn redact_line(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut mask_next = false;
    let mut after_server = false;
    for (index, word) in line.split(' ').enumerate() {
        if index > 0 {
            output.push(' ');
        }
        let following = std::mem::take(&mut mask_next);
        if following && is_scheme(word) {
            // `Authorization: Bearer <token>` masks the credential, not the scheme word.
            output.push_str(word);
            mask_next = true;
            after_server = false;
            continue;
        }
        // `server password <value>` names the credential only through two words, so the first one
        // records the context and the second masks whatever follows, however short it is.
        let password_label = after_server && is_password_word(word);
        output.push_str(&mask(word, following));
        mask_next = password_label || is_credential_label(word) || is_scheme(word);
        after_server = !following && is_server_word(word);
    }
    output
}

/// Whether `word` names a field whose next value carries a credential.
///
/// The colon form is the conventional header rendering (`Authorization: Bearer ...`,
/// `Cookie: ...`); the bare `name=value` form is handled by [`is_credential_name`].
fn is_credential_label(word: &str) -> bool {
    let (_, core, suffix) = split_edges(word);
    suffix.starts_with(':') && is_credential_name(core)
}

/// Whether `name` is a header that always carries a credential value.
fn is_credential_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("Authorization")
        || name.eq_ignore_ascii_case("Cookie")
        || name.eq_ignore_ascii_case("password")
}

/// Whether `word` is the second half of the `server password` label.
fn is_password_word(word: &str) -> bool {
    let (_, core, _) = split_edges(word);
    core.eq_ignore_ascii_case("password")
}

/// Whether `word` is the first half of the `server password` label.
fn is_server_word(word: &str) -> bool {
    let (_, core, _) = split_edges(word);
    core.eq_ignore_ascii_case("server")
}

/// Whether `word` is an authentication scheme marker introducing a credential.
fn is_scheme(word: &str) -> bool {
    let (_, core, _) = split_edges(word);
    matches!(core.to_ascii_lowercase().as_str(), "bearer" | "basic")
}

/// Replace one whitespace-delimited word when it carries a credential.
///
/// `unconditional` masks the value after an `Authorization`, `Cookie`, `server password` or
/// `Bearer` label even when its shape is too short for the length heuristic, which covers
/// minuscule opaque credentials.
fn mask(word: &str, unconditional: bool) -> String {
    let (prefix, core, suffix) = split_edges(word);
    if core.is_empty() {
        return word.to_owned();
    }
    if is_secret_like(core) {
        return format!("{prefix}{REDACTED}{suffix}");
    }
    if let Some(value) = core.strip_prefix("auth.")
        && !value.is_empty()
    {
        return format!("{prefix}auth.{REDACTED}{suffix}");
    }
    if let Some((name, value)) = core.split_once('=')
        && is_field_name(name)
        && !value.is_empty()
        && !value.starts_with('=')
        && (unconditional
            || name == SESSION_COOKIE
            || is_credential_name(name)
            || is_secret_like(value))
    {
        return format!("{prefix}{name}={REDACTED}{suffix}");
    }
    if unconditional {
        return format!("{prefix}{REDACTED}{suffix}");
    }
    word.to_owned()
}

/// Whether `value` has the shape of a credential rather than an ordinary log word.
fn is_secret_like(value: &str) -> bool {
    if is_standard_uuid(value) {
        return false;
    }
    if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return true;
    }
    value.len() >= OPAQUE_TOKEN_MIN_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Whether `value` is a standard hyphenated `8-4-4-4-12` UUID.
fn is_standard_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Whether `name` is a plausible `name=value` field label.
fn is_field_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

/// Split punctuation on both sides of a word from its token characters.
fn split_edges(word: &str) -> (&str, &str, &str) {
    let start = word.find(is_token_char).unwrap_or(word.len());
    let end = word.rfind(is_token_char).map_or(start, |index| index + 1);
    (&word[..start], &word[start..end], &word[end..])
}

/// Characters that may appear inside a credential or a field label.
fn is_token_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '=' | '+' | '/')
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn strips_bearer_and_cookie_values() {
        let line = "auth header: Bearer abc123 cookie braid_session=def456\n";
        let redacted = redact(line);
        assert!(!redacted.contains("abc123"));
        assert!(!redacted.contains("def456"));
        assert!(redacted.ends_with('\n'));
    }

    #[test]
    fn strips_raw_tokens_and_auth_subprotocols() {
        let token = "0123456789abcdef".repeat(4);
        let line = format!("token={token} protocol auth.{token}");
        let redacted = redact(&line);
        assert!(!redacted.contains(&token));
        assert!(!redacted.contains(&format!("auth.{token}")));
        assert!(redacted.contains("[redacted]"));
    }

    #[test]
    fn strips_server_password_values_of_any_length() {
        let redacted = redact("server password hunter2\npassword=nothing");
        assert!(!redacted.contains("hunter2"), "{redacted}");
        assert!(!redacted.contains("nothing"), "{redacted}");
        assert!(
            redacted.contains("server password [redacted]"),
            "{redacted}"
        );
        assert!(redacted.contains("password=[redacted]"), "{redacted}");
    }

    #[test]
    fn keeps_standard_uuid() {
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            redact(&format!("correlation_id={uuid}")),
            format!("correlation_id={uuid}")
        );
    }

    #[test]
    fn keeps_ordinary_text() {
        assert_eq!(
            redact("thread thread-1 started\n"),
            "thread thread-1 started\n"
        );
    }
}
