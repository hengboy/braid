//! The single redaction policy shared by every host output surface.
//!
//! Braid logs provider traffic, request metadata, URLs and configuration text, so a device token,
//! pairing code or server password can appear inside an otherwise harmless message. Every surface
//! that emits such text (the rotating log sinks, the diagnostics bundle and the desktop shell) must
//! pass it through [`redact`] so the masking rule lives in one place instead of drifting per call
//! site.
//!
//! Masking is deliberately shape- and label-driven rather than a blanket rewrite: a credential is
//! masked while the surrounding label stays readable, so an operator can still tell an
//! `Authorization` header from a `Cookie`, a JSON key from its value, or a URL user name from its
//! password, and identifiers that Braid itself prints survive unchanged: standard hyphenated UUIDs
//! and the `braid.v1` subprotocol.
//!
//! Redaction is also idempotent: a word that already carries the `[redacted]` marker is kept
//! byte-identical. That matters because the diagnostics bundle re-redacts a log tail that the
//! rotating sink already redacted, so a second pass must not wrap the marker or append stray
//! punctuation.

use std::borrow::Cow;

/// Placeholder substituted for any value that looks like a credential.
const REDACTED: &str = "[redacted]";

/// Cookie carrying the paired browser session.
const SESSION_COOKIE: &str = "braid_session";

/// Shortest opaque token treated as a credential.
const OPAQUE_TOKEN_MIN_LEN: usize = 32;

/// Rewrite `value`, masking every credential the policy recognises.
///
/// The policy masks 64-character hex tokens, opaque Base64URL tokens of at least 32 characters,
/// credential values introduced by a header, a quoted JSON key, a TOML or environment assignment,
/// a cookie pair, URL userinfo, a URL query parameter or an `auth.` WebSocket subprotocol value.
/// `Bearer` and `Basic` scheme words stay readable, standard hyphenated `8-4-4-4-12` UUIDs and
/// short ordinary words are preserved, and line breaks are kept so the result lines up with the
/// original text.
pub fn redact(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for line in value.split_inclusive('\n') {
        output.push_str(&redact_line(line));
    }
    output
}

/// Rewrite one line, masking credentials in place and preserving its layout.
fn redact_line(line: &str) -> String {
    let line = redact_urls(line);
    let line = line.as_ref();
    let mut output = String::with_capacity(line.len());
    let mut state = LineState::default();
    let mut start = 0;
    while start < line.len() {
        match line[start..].find([' ', '\t']) {
            Some(offset) => {
                let end = start + offset;
                state.redact_word_into(&line[start..end], &mut output);
                output.push_str(&line[end..=end]);
                start = end + 1;
            }
            None => {
                state.redact_word_into(&line[start..], &mut output);
                break;
            }
        }
    }
    output
}

/// Context carried between the whitespace-delimited words of one line.
///
/// A credential label and the value it introduces are usually separated only by spaces or tabs, and
/// some labels span two words, so the value position is tracked across words instead of inside a
/// single one.
#[derive(Default)]
struct LineState {
    /// The next word is a credential value; a scheme word such as `Bearer` stays readable.
    mask_next: bool,
    /// The previous word was `server`, the first half of the `server password` label.
    after_server: bool,
    /// The previous word was `pairing`, the first half of the `pairing code` label.
    after_pairing: bool,
    /// The rest of the line is a `Cookie` or `Set-Cookie` header value with named pairs.
    cookie_header: bool,
    /// The previous word was a bare credential key waiting for its assignment.
    pending_key: bool,
    /// The previous word was an assignment operator, so this word is the assigned value.
    pending_value: bool,
}

impl LineState {
    /// Rewrite one whitespace-delimited word into `output`, consulting and updating the line
    /// context.
    ///
    /// Writing straight into the caller's buffer keeps an ordinary word allocation-free; only a
    /// word carrying embedded JSON is rewritten through its own temporary string.
    fn redact_word_into(&mut self, word: &str, output: &mut String) {
        if word.is_empty() {
            return;
        }
        // The marker is opaque. Its own letters look like a credential value, so re-scanning a
        // masked word would append punctuation or wrap the marker again. The diagnostics bundle
        // re-redacts an already redacted log tail, so a word that carries the marker stays
        // byte-identical and consumes the context that would otherwise rewrite it.
        if word.contains('[') && word.contains(REDACTED) {
            self.mask_next = false;
            self.pending_value = false;
            self.pending_key = false;
            self.after_server = false;
            self.after_pairing = false;
            output.push_str(word);
            return;
        }
        let quoted;
        let word = if word.contains('"') {
            quoted = mask_embedded_json(word);
            quoted.as_str()
        } else {
            word
        };
        let (prefix, core, suffix) = split_edges(word);
        if core.is_empty() {
            output.push_str(word);
            return;
        }

        if self.cookie_header {
            // A following `Name:` starts a new header, so the cookie value ends there instead of
            // swallowing the rest of the line.
            if suffix.starts_with(':') {
                self.cookie_header = false;
            } else {
                push_cookie_pair(prefix, core, suffix, output);
                return;
            }
        }

        if std::mem::take(&mut self.pending_value) {
            self.pending_key = false;
            // An assigned value can be a scheme or a `name:` label that introduces the credential
            // rather than carrying it, as in `token = Bearer <token>` or `key = password: <secret>`,
            // so that word stays readable and the following word is masked.
            if is_scheme(core) || (suffix.starts_with(':') && is_credential_name(core)) {
                self.mask_next = true;
                output.push_str(word);
                return;
            }
            push_mask(prefix, suffix, output);
            return;
        }

        let pending_key = std::mem::take(&mut self.pending_key);
        let following = std::mem::take(&mut self.mask_next);
        if following {
            self.after_server = false;
            self.after_pairing = false;
            if is_scheme(core) || is_auth_label(core) {
                self.mask_next = true;
                output.push_str(word);
                return;
            }
            push_mask(prefix, suffix, output);
            return;
        }

        // `key = value`: the assignment operator usually sits in its own word.
        if core == "=" {
            self.pending_value = pending_key;
            output.push_str(word);
            return;
        }

        // Two-word labels such as `server password` and `pairing code`.
        if self.after_server && is_password_word(core) {
            self.mask_next = true;
            output.push_str(word);
            return;
        }
        if self.after_pairing && is_pairing_code_word(core) {
            self.mask_next = true;
            output.push_str(word);
            return;
        }

        // Header labels and quoted JSON keys end in a colon and introduce the value that follows.
        if suffix.starts_with(':') && is_cookie_header(core) {
            self.cookie_header = true;
            output.push_str(word);
            return;
        }
        if (suffix == "\":" || suffix.starts_with(':')) && is_credential_name(core) {
            self.mask_next = true;
            output.push_str(word);
            return;
        }

        // `name=value` assignments keep the field name and mask only the value.
        if let Some((name, value)) = core.split_once('=')
            && is_field_name(name)
        {
            let credential = name.eq_ignore_ascii_case(SESSION_COOKIE) || is_credential_name(name);
            if credential && !value.starts_with('=') {
                if !value.is_empty() {
                    output.push_str(prefix);
                    output.push_str(name);
                    output.push('=');
                    output.push_str(REDACTED);
                    output.push_str(suffix);
                    return;
                }
                if suffix.starts_with('"') || suffix.starts_with('\'') {
                    output.push_str(prefix);
                    output.push_str(name);
                    output.push('=');
                    push_quoted(suffix, output);
                    return;
                }
                self.pending_value = true;
                output.push_str(word);
                return;
            }
            // An ordinary label still masks a value whose own shape is a credential, so a bare
            // `b64=`-style assignment cannot smuggle a token past the shape check.
            if is_secret_like(value) {
                output.push_str(prefix);
                output.push_str(name);
                output.push('=');
                output.push_str(REDACTED);
                output.push_str(suffix);
                return;
            }
        }

        // An `auth.` subprotocol value is a token, so neither the environment-style `_token`
        // suffix rule nor the shape checks may leave it readable.
        if let Some(value) = core.strip_prefix("auth.")
            && !value.is_empty()
        {
            output.push_str(prefix);
            output.push_str("auth.");
            output.push_str(REDACTED);
            output.push_str(suffix);
            return;
        }

        // A bare credential key such as the key side of a spaced TOML assignment.
        if suffix.is_empty() && is_credential_name(core) {
            self.pending_key = true;
            output.push_str(word);
            return;
        }

        self.after_server = is_server_word(core);
        self.after_pairing = is_pairing_word(core);

        if is_scheme(core) {
            self.mask_next = true;
            output.push_str(word);
            return;
        }
        if is_secret_like(core) {
            push_mask(prefix, suffix, output);
            return;
        }
        output.push_str(word);
    }
}

/// Write `prefix + [redacted] + suffix` without an intermediate string.
fn push_mask(prefix: &str, suffix: &str, output: &mut String) {
    output.push_str(prefix);
    output.push_str(REDACTED);
    output.push_str(suffix);
}

/// Mask the value of one cookie pair while keeping the cookie name readable.
fn push_cookie_pair(prefix: &str, core: &str, suffix: &str, output: &mut String) {
    if let Some((name, value)) = core.split_once('=')
        && is_field_name(name)
        && !value.is_empty()
        && !value.starts_with('=')
    {
        output.push_str(prefix);
        output.push_str(name);
        output.push('=');
        output.push_str(REDACTED);
        output.push_str(suffix);
        return;
    }
    push_mask(prefix, suffix, output);
}

/// Whether `name` is a field whose value carries a credential.
///
/// A dash and an underscore are equivalent inside a field name, and any environment-style name
/// ending in a credential suffix is masked as well. The comparison normalizes bytes in place
/// instead of allocating a lowercased copy, because this runs once per log word.
fn is_credential_name(name: &str) -> bool {
    const NAMES: [&str; 10] = [
        "authorization",
        "cookie",
        "set_cookie",
        "password",
        "token",
        "pairing_code",
        "secret",
        "api_key",
        "access_token",
        "refresh_token",
    ];
    const SUFFIXES: [&str; 4] = ["_token", "_key", "_secret", "_password"];
    NAMES.iter().any(|candidate| normalized_eq(name, candidate))
        || SUFFIXES
            .iter()
            .any(|suffix| normalized_ends_with(name, suffix))
}

/// Compare `value` with `expected`, treating `-` as `_` and ASCII letters case-insensitively.
fn normalized_eq(value: &str, expected: &str) -> bool {
    let value = value.as_bytes();
    let expected = expected.as_bytes();
    value.len() == expected.len()
        && value
            .iter()
            .zip(expected)
            .all(|(left, right)| normalize_byte(*left) == *right)
}

/// Whether `value` ends with `suffix` under the same normalization as [`normalized_eq`].
fn normalized_ends_with(value: &str, suffix: &str) -> bool {
    let value = value.as_bytes();
    let suffix = suffix.as_bytes();
    value.len() >= suffix.len()
        && value[value.len() - suffix.len()..]
            .iter()
            .zip(suffix)
            .all(|(left, right)| normalize_byte(*left) == *right)
}

/// Fold a credential-name byte so `-` matches `_` and ASCII letters match their lowercase form.
fn normalize_byte(byte: u8) -> u8 {
    match byte {
        b'-' => b'_',
        b'A'..=b'Z' => byte + 32,
        _ => byte,
    }
}

/// Whether `name` is a `Cookie` or `Set-Cookie` header whose value holds named pairs.
fn is_cookie_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("cookie") || name.eq_ignore_ascii_case("set-cookie")
}

/// Whether `word` is the second half of the `server password` label.
fn is_password_word(word: &str) -> bool {
    word.eq_ignore_ascii_case("password")
}

/// Whether `word` is the first half of the `server password` label.
fn is_server_word(word: &str) -> bool {
    word.eq_ignore_ascii_case("server")
}

/// Whether `word` is the second half of the `pairing code` label.
fn is_pairing_code_word(word: &str) -> bool {
    word.eq_ignore_ascii_case("code")
}

/// Whether `word` is the first half of the `pairing code` label.
fn is_pairing_word(word: &str) -> bool {
    word.eq_ignore_ascii_case("pairing")
}

/// Whether `word` is an authentication scheme marker introducing a credential.
fn is_scheme(word: &str) -> bool {
    word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic")
}

/// Whether `word` is the bare `auth.` prefix that introduces a WebSocket subprotocol token.
///
/// Keeping the prefix readable when it follows another label makes redaction idempotent: the
/// diagnostics bundle re-redacts an already redacted log tail, and masking the prefix on the first
/// pass would turn the second pass into `[[redacted]]` while leaving the real value behind.
fn is_auth_label(word: &str) -> bool {
    word == "auth."
}

/// Write a quoted string that directly follows an assignment operator.
///
/// `text` starts with the opening quote, so both quotes survive and only the enclosed value is
/// replaced.
fn push_quoted(text: &str, output: &mut String) {
    let Some(quote) = text
        .chars()
        .next()
        .filter(|quote| *quote == '"' || *quote == '\'')
    else {
        output.push_str(REDACTED);
        output.push_str(text);
        return;
    };
    let rest = &text[quote.len_utf8()..];
    match rest.find(quote) {
        Some(close) => {
            output.push(quote);
            output.push_str(REDACTED);
            output.push(quote);
            output.push_str(&rest[close + quote.len_utf8()..]);
        }
        None => {
            output.push(quote);
            output.push_str(REDACTED);
        }
    }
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

/// Mask `"key": value` pairs written inside a single whitespace-delimited word.
fn mask_embedded_json(word: &str) -> String {
    let bytes = word.as_bytes();
    let mut output = String::with_capacity(word.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'"' {
            let character = word[index..].chars().next().expect("word character");
            output.push(character);
            index += character.len_utf8();
            continue;
        }
        let Some(close) = word[index + 1..].find('"').map(|offset| index + 1 + offset) else {
            output.push_str(&word[index..]);
            break;
        };
        let key = &word[index + 1..close];
        match json_value_span(word, close + 1, key) {
            Some((value_start, value_end, quoted)) => {
                output.push_str(&word[index..value_start]);
                output.push_str(REDACTED);
                if quoted {
                    output.push('"');
                }
                index = value_end;
            }
            None => {
                output.push_str(&word[index..=close]);
                index = close + 1;
            }
        }
    }
    output
}

/// Describe the value span after a quoted credential key, if one is present.
///
/// The returned span starts at the value (including its opening quote when quoted) and ends after
/// it, so the caller can keep every surrounding character. A key that is not a credential name, or
/// a key without a following colon and value, yields `None`.
fn json_value_span(word: &str, from: usize, key: &str) -> Option<(usize, usize, bool)> {
    if !is_credential_name(key) {
        return None;
    }
    let bytes = word.as_bytes();
    let mut cursor = from;
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    if cursor >= bytes.len() || bytes[cursor] != b':' {
        return None;
    }
    cursor += 1;
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    if cursor >= bytes.len() {
        return None;
    }
    if bytes[cursor] == b'"' {
        let close = word[cursor + 1..].find('"')? + cursor + 1;
        (close > cursor + 1).then_some((cursor, close + 1, true))
    } else {
        let start = cursor;
        while cursor < bytes.len()
            && !matches!(
                bytes[cursor],
                b',' | b'}' | b']' | b';' | b' ' | b'\t' | b'\n' | b'\r'
            )
        {
            cursor += 1;
        }
        (cursor > start).then_some((start, cursor, false))
    }
}

/// Mask URL userinfo passwords and credential query parameters.
///
/// A line without a URL scheme borrows the input instead of copying it, which is the common case
/// for a log line.
fn redact_urls(line: &str) -> Cow<'_, str> {
    if !line.contains("://") {
        return Cow::Borrowed(line);
    }
    let mut output = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(scheme_end) = rest.find("://") {
        let (head, tail) = rest.split_at(scheme_end + 3);
        output.push_str(head);
        let url_end = tail
            .find(|character: char| character.is_whitespace())
            .unwrap_or(tail.len());
        let (url, remainder) = tail.split_at(url_end);
        output.push_str(&redact_url(url));
        rest = remainder;
    }
    output.push_str(rest);
    Cow::Owned(output)
}

/// Mask one URL token, keeping the scheme, user name, host and path readable.
fn redact_url(url: &str) -> String {
    let authority_end = url.find(['/', '?', '#']).unwrap_or(url.len());
    let (authority, rest) = url.split_at(authority_end);
    let mut output = String::with_capacity(url.len());
    match authority.rfind('@') {
        Some(at) => {
            let (userinfo, host) = authority.split_at(at);
            match userinfo.split_once(':') {
                Some((user, password)) if !password.is_empty() => {
                    output.push_str(user);
                    output.push(':');
                    output.push_str(REDACTED);
                }
                _ => output.push_str(userinfo),
            }
            output.push_str(host);
        }
        None => output.push_str(authority),
    }
    output.push_str(&redact_query(rest));
    output
}

/// Mask credential parameters in a URL query string while keeping the path and names readable.
fn redact_query(text: &str) -> String {
    let Some(query_start) = text.find('?') else {
        return text.to_owned();
    };
    let (path, query) = text.split_at(query_start + 1);
    let mut output = String::with_capacity(text.len());
    output.push_str(path);
    let (query, fragment) = match query.find('#') {
        Some(index) => query.split_at(index),
        None => (query, ""),
    };
    for (index, pair) in query.split('&').enumerate() {
        if index > 0 {
            output.push('&');
        }
        match pair.split_once('=') {
            Some((name, value)) if !value.is_empty() && is_credential_name(name) => {
                output.push_str(name);
                output.push('=');
                output.push_str(REDACTED);
            }
            _ => output.push_str(pair),
        }
    }
    output.push_str(fragment);
    output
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
