//! Logging pipeline that strips credentials before a line leaves the process.
//!
//! Adapters and the transport layer log provider traffic, request metadata and URLs, so a token
//! or pairing code can appear in an otherwise harmless message. The formatter therefore writes
//! through [`RedactingWriter`], which rewrites a complete line before it is emitted instead of
//! relying on every call site to remember what is sensitive. [`redact`] exposes the same policy to
//! call sites that buffer or forward a message through another sink.
//!
//! Each redacted line is written to stderr for the operator and to a daily rotating file under
//! `<data_dir>/logs`, where a bounded number of files is retained. The directory is created
//! owner-only because the files carry the same provider traffic as the terminal.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// Placeholder substituted for any value that looks like a credential.
const REDACTED: &str = "[redacted]";

/// Cookie carrying the paired browser session.
const SESSION_COOKIE: &str = "braid_session";

/// Shortest opaque token treated as a credential.
const OPAQUE_TOKEN_MIN_LEN: usize = 32;

/// Environment variable that asks the host to log one diagnostic line through [`redact`].
const LOG_PROBE_ENV: &str = "BRAID_LOG_PROBE";

/// Directory created beside the host database for rotated logs.
const LOG_DIR_NAME: &str = "logs";

/// Prefix of the rotated log file names.
const LOG_FILE_PREFIX: &str = "braid.log";

/// Number of rotated files kept before the oldest is discarded.
const RETAINED_LOG_FILES: usize = 7;

/// Install the process-wide tracing subscriber with the redacting terminal and file sinks.
///
/// The filter defaults to `info` so a host runs quietly, is disabled for ANSI escapes because the
/// output is captured by operators and test harnesses, and honours `RUST_LOG` when it is set. A
/// subscriber installed by someone else is left in place. Every formatted line is redacted once
/// and then written to stderr and to a daily rotating file under `<data_dir>/logs`. The returned
/// handle keeps that file sink reachable for the lifetime of the process and can be flushed at
/// shutdown so buffered lines reach disk.
pub fn init_logging(data_dir: &Path) -> LogHandle {
    let logs_dir = data_dir.join(LOG_DIR_NAME);
    let sink = Arc::new(LogSink {
        file: open_rotating_appender(&logs_dir).map(Mutex::new),
    });
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(RedactingMakeWriter {
            sink: Arc::clone(&sink),
        })
        .try_init();
    let handle = LogHandle { sink };
    emit_probe();
    // The probe is the first record that must survive an immediate shutdown.
    handle.flush();
    handle
}

/// Handle that keeps the rotating log sink alive and can flush it on demand.
///
/// The subscriber holds its own reference to the sink, so lines keep flowing after the handle is
/// dropped; keeping it in `main` ensures the file appender outlives the runtime and that shutdown
/// can force the remaining output to disk.
pub struct LogHandle {
    sink: Arc<LogSink>,
}

impl LogHandle {
    /// Flush every sink so lines the formatter emitted reach the log file.
    pub fn flush(&self) {
        if let Err(error) = self.sink.flush() {
            let _ = writeln!(io::stderr(), "braid: cannot flush log output: {error}");
        }
    }
}

/// Rewrite `value`, masking every credential the log policy recognises.
///
/// The policy masks 64-character hex tokens, opaque Base64URL tokens of at least 32 characters,
/// the value following an `Authorization` or `Cookie` label, and `auth.` WebSocket subprotocols.
/// Standard hyphenated `8-4-4-4-12` UUIDs are preserved so correlation, thread, turn and host ids
/// stay readable in an otherwise redacted line.
pub fn redact(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for line in value.split_inclusive('\n') {
        output.push_str(&redact_line(line));
    }
    output
}

/// Log the diagnostic probe value, if the operator set one.
///
/// The value is masked by [`redact`] before it reaches the subscriber, so a probe carrying a
/// credential never exposes it through whatever sink the subscriber writes to.
fn emit_probe() {
    let Ok(probe) = std::env::var(LOG_PROBE_ENV) else {
        return;
    };
    if probe.is_empty() {
        return;
    }
    tracing::info!(target: "braid::log_probe", "{}", redact(&probe));
}

/// Create the log directory with owner-only permissions so log content stays private.
fn create_log_dir(logs_dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700).create(logs_dir)?;
        // The mode only applies to directories this call creates, so an existing directory is
        // tightened as well.
        fs::set_permissions(logs_dir, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(logs_dir)
    }
}

/// Build the daily rotating appender, reporting an unusable directory without stopping the host.
fn open_rotating_appender(logs_dir: &Path) -> Option<RollingFileAppender> {
    if let Err(error) = create_log_dir(logs_dir) {
        eprintln!(
            "braid: cannot create the log directory {}: {error}",
            logs_dir.display()
        );
        return None;
    }
    match RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .max_log_files(RETAINED_LOG_FILES)
        .build(logs_dir)
    {
        Ok(appender) => Some(appender),
        Err(error) => {
            eprintln!(
                "braid: cannot open a rotating log file in {}: {error}",
                logs_dir.display()
            );
            None
        }
    }
}

/// Shared destinations that receive every redacted, complete line.
struct LogSink {
    /// Rotating file sink; absent when the directory cannot be prepared.
    file: Option<Mutex<RollingFileAppender>>,
}

impl LogSink {
    /// Write one redacted chunk to the file and to stderr.
    ///
    /// The file is written first so a closed stderr pipe does not drop the durable record.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        if let Some(file) = &self.file {
            lock_appender(file).write_all(bytes)?;
        }
        io::stderr().write_all(bytes)
    }

    fn flush(&self) -> io::Result<()> {
        if let Some(file) = &self.file {
            lock_appender(file).flush()?;
        }
        io::stderr().flush()
    }
}

/// Borrow the appender even if a previous writer panicked while holding the lock.
fn lock_appender(
    file: &Mutex<RollingFileAppender>,
) -> std::sync::MutexGuard<'_, RollingFileAppender> {
    file.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Creates one [`RedactingWriter`] per formatted event.
struct RedactingMakeWriter {
    sink: Arc<LogSink>,
}

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            pending: String::new(),
            sink: Arc::clone(&self.sink),
        }
    }
}

/// Buffers formatted output until a line is complete, then redacts and emits it.
struct RedactingWriter {
    /// Text written since the last newline.
    pending: String,
    /// Destinations shared with every other formatted event.
    sink: Arc<LogSink>,
}

impl Write for RedactingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.pending.push_str(&String::from_utf8_lossy(buffer));

        let mut output = String::new();
        while let Some(index) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=index).collect();
            output.push_str(&redact(&line));
        }
        if !output.is_empty() {
            self.sink.write_all(output.as_bytes())?;
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            self.sink.write_all(redact(&line).as_bytes())?;
        }
        self.sink.flush()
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
        let following = std::mem::take(&mut mask_next);
        if following && is_scheme(word) {
            // `Authorization: Bearer <token>` masks the credential, not the scheme word.
            output.push_str(word);
            mask_next = true;
            continue;
        }
        output.push_str(&mask(word, following));
        mask_next = is_credential_label(word) || is_scheme(word);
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
    name.eq_ignore_ascii_case("Authorization") || name.eq_ignore_ascii_case("Cookie")
}

/// Whether `word` is an authentication scheme marker introducing a credential.
fn is_scheme(word: &str) -> bool {
    let (_, core, _) = split_edges(word);
    matches!(core.to_ascii_lowercase().as_str(), "bearer" | "basic")
}

/// Replace one whitespace-delimited word when it carries a credential.
///
/// `unconditional` masks the value after an `Authorization`, `Cookie` or `Bearer` label even when
/// its shape is too short for the length heuristic, which covers minuscule opaque credentials.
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
    fn strips_labelled_authorization_and_cookie_values() {
        let redacted = redact("Authorization: Bearer short Cookie: sid=short");
        assert!(!redacted.contains("short"), "{redacted}");
        assert!(redacted.contains("Authorization"));
        assert!(redacted.contains("Bearer"));
    }

    #[test]
    fn strips_opaque_base64url_tokens() {
        let token = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5";
        let redacted = redact(&format!("b64={token}"));
        assert_eq!(redacted, "b64=[redacted]");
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
