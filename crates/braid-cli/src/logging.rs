//! Logging pipeline that strips credentials before a line reaches stderr.
//!
//! Adapters and the transport layer log provider traffic, request metadata and URLs, so a token
//! or pairing code can appear in an otherwise harmless message. The formatter therefore writes
//! through [`RedactingWriter`], which rewrites a complete line before it is emitted instead of
//! relying on every call site to remember what is sensitive.

use std::io::{self, Write};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// Placeholder substituted for any value that looks like a credential.
const REDACTED: &str = "[redacted]";

/// Install the process-wide tracing subscriber with the redacting writer.
///
/// The filter defaults to `info` so a host runs quietly, is disabled for ANSI escapes because the
/// output is captured by operators and test harnesses, and honours `RUST_LOG` when it is set. A
/// subscriber installed by someone else is left in place.
pub fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(RedactingStderr)
        .try_init();
}

/// Creates one [`RedactingWriter`] per formatted event.
struct RedactingStderr;

impl<'a> MakeWriter<'a> for RedactingStderr {
    type Writer = RedactingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::default()
    }
}

/// Buffers formatted output until a line is complete, then redacts and emits it.
#[derive(Default)]
struct RedactingWriter {
    /// Text written since the last newline.
    pending: String,
}

impl Write for RedactingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.pending.push_str(&String::from_utf8_lossy(buffer));

        let mut output = String::new();
        while let Some(index) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=index).collect();
            output.push_str(&redact_line(&line));
        }
        if !output.is_empty() {
            io::stderr().write_all(output.as_bytes())?;
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            io::stderr().write_all(redact_line(&line).as_bytes())?;
        }
        io::stderr().flush()
    }
}

/// Rewrite one log line, masking credentials in place and preserving its layout.
fn redact_line(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut mask_next = false;
    for (index, word) in line.split(' ').enumerate() {
        if index > 0 {
            output.push(' ');
        }
        let following_bearer = mask_next;
        mask_next = false;
        output.push_str(&mask(word, following_bearer));
        if !following_bearer && is_bearer(word) {
            mask_next = true;
        }
    }
    output
}

/// Whether `word` is the `Bearer` scheme marker introducing a credential.
fn is_bearer(word: &str) -> bool {
    let (_, core, _) = split_edges(word);
    core.eq_ignore_ascii_case("Bearer")
}

/// Replace one whitespace-delimited word when it carries a credential.
///
/// `unconditional` masks the token that follows a `Bearer` marker regardless of its shape, which
/// covers minuscule or opaque credentials that the length heuristic cannot recognise.
fn mask(word: &str, unconditional: bool) -> String {
    let (prefix, core, suffix) = split_edges(word);
    if core.is_empty() {
        return word.to_owned();
    }
    if unconditional || is_token_like(core) {
        return format!("{prefix}{REDACTED}{suffix}");
    }
    if let Some(value) = core.strip_prefix("braid_session=") {
        if !value.is_empty() {
            return format!("{prefix}braid_session={REDACTED}{suffix}");
        }
    }
    if let Some(value) = core.strip_prefix("auth.") {
        if !value.is_empty() {
            return format!("{prefix}auth.{REDACTED}{suffix}");
        }
    }
    if let Some((name, value)) = core.split_once('=') {
        if is_token_like(value) {
            return format!("{prefix}{name}={REDACTED}{suffix}");
        }
    }
    word.to_owned()
}

/// Whether `core` is a raw 256-bit token encoded as 64 lowercase hex characters.
fn is_token_like(core: &str) -> bool {
    core.len() == 64
        && core
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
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
    use super::redact_line;

    #[test]
    fn strips_bearer_and_cookie_values() {
        let line = "auth header: Bearer abc123 cookie braid_session=def456\n";
        let redacted = redact_line(line);
        assert!(!redacted.contains("abc123"));
        assert!(!redacted.contains("def456"));
        assert!(redacted.ends_with('\n'));
    }

    #[test]
    fn strips_raw_tokens_and_auth_subprotocols() {
        let token = "0123456789abcdef".repeat(4);
        let line = format!("token={token} protocol auth.{token}");
        let redacted = redact_line(&line);
        assert!(!redacted.contains(&token));
    }

    #[test]
    fn keeps_ordinary_text() {
        assert_eq!(
            redact_line("thread thread-1 started\n"),
            "thread thread-1 started\n"
        );
    }
}
