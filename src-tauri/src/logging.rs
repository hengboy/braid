//! Rotating, redacted file logging for the desktop shell.
//!
//! The desktop host writes provider traffic, request metadata and URLs, so a credential can end
//! up inside an otherwise harmless line. Every complete line therefore passes through
//! [`redact`] before the rolling appender stores it: raw 256-bit hex tokens, long Base64URL
//! tokens, `Authorization` headers, `Cookie` headers and `auth.` subprotocols are masked while
//! standard hyphenated UUIDs and the `braid.v1` protocol name stay readable.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// Placeholder substituted for any value that looks like a credential.
const REDACTED: &str = "[redacted]";
/// Directory created under the data directory to hold rotating log files.
const LOG_DIR: &str = "logs";

/// Install the process-wide tracing subscriber with a rotating file appender under
/// `<data_dir>/logs/` and return the log file currently being written.
///
/// The directory is created owner-only so log content is not world readable. An already
/// installed global subscriber is left in place; the returned path still names a file inside
/// the log directory so callers have a stable location to report.
pub fn init_for_data_dir(data_dir: &Path) -> io::Result<PathBuf> {
    let log_dir = data_dir.join(LOG_DIR);
    create_private_dir(&log_dir)?;

    let appender = RollingFileAppender::builder()
        .rotation(Rotation::HOURLY)
        .filename_prefix("braid")
        .filename_suffix("log")
        .build(&log_dir)
        .map_err(io::Error::other)?;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(RedactingMakeWriter {
            appender: Arc::new(Mutex::new(appender)),
        })
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);

    // The appender opens its file lazily; one startup line pins the current file on disk before
    // it is reported to the caller.
    tracing::info!(target: "braid", "desktop file logging initialized");
    newest_log_file(&log_dir)
}

/// Mask credentials in one line while preserving ordinary identifiers and layout.
///
/// Values following an `Authorization:` or `Cookie:` label are masked even when their shape
/// alone is inconclusive, which covers opaque bearer tokens. A standard hyphenated
/// `8-4-4-4-12` UUID is explicitly exempt from the length heuristic so correlation identifiers
/// remain usable in logs and traces.
pub fn redact(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut mask_next = 0_u8;

    for (index, word) in text.split(' ').enumerate() {
        if index > 0 {
            output.push(' ');
        }
        if mask_next > 0 {
            output.push_str(REDACTED);
            mask_next -= 1;
            if is_authorization_scheme(word) {
                mask_next = 1;
            }
            continue;
        }
        if is_header_label(word) {
            output.push_str(word);
            mask_next = 1;
            continue;
        }
        output.push_str(&mask_word(word));
    }

    output
}

/// Whether `word` introduces a header whose value is a credential.
fn is_header_label(word: &str) -> bool {
    let (_, core, suffix) = split_edges(word);
    suffix.contains(':')
        && (core.eq_ignore_ascii_case("authorization") || core.eq_ignore_ascii_case("cookie"))
}

/// Whether `word` is an HTTP authorization scheme introducing a second credential word.
fn is_authorization_scheme(word: &str) -> bool {
    let (_, core, _) = split_edges(word);
    core.eq_ignore_ascii_case("bearer")
        || core.eq_ignore_ascii_case("basic")
        || core.eq_ignore_ascii_case("token")
}

/// Replace the credential portion of one whitespace-delimited word.
fn mask_word(word: &str) -> String {
    let (prefix, core, suffix) = split_edges(word);
    if core.is_empty() {
        return word.to_owned();
    }

    if let Some(rest) = core.strip_prefix("auth.")
        && !rest.is_empty()
    {
        return format!("{prefix}auth.{REDACTED}{suffix}");
    }

    if let Some((name, value)) = core.split_once('=') {
        if is_sensitive_value(value) {
            return format!("{prefix}{name}={REDACTED}{suffix}");
        }
        return word.to_owned();
    }

    if is_sensitive_value(core) {
        return format!("{prefix}{REDACTED}{suffix}");
    }
    word.to_owned()
}

/// Whether `value` is a raw token the redaction policy must not leave in a log file.
fn is_sensitive_value(value: &str) -> bool {
    is_hex_token(value) || (value.len() >= 32 && is_base64url(value) && !is_uuid(value))
}

/// Whether `value` is a 256-bit token encoded as lowercase or uppercase hexadecimal.
fn is_hex_token(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether every byte of `value` belongs to the Base64URL alphabet.
fn is_base64url(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Whether `value` is a standard hyphenated `8-4-4-4-12` UUID.
fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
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

/// Create the log directory with owner-only permissions.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Return the most recently modified `.log` file in `dir`, creating one when none exists.
fn newest_log_file(dir: &Path) -> io::Result<PathBuf> {
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("log") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if newest
            .as_ref()
            .is_none_or(|(current, _)| modified >= *current)
        {
            newest = Some((modified, path));
        }
    }
    if let Some((_, path)) = newest {
        return Ok(path);
    }

    let path = dir.join("braid.log");
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    Ok(path)
}

/// Creates one [`RedactingWriter`] per formatted event.
struct RedactingMakeWriter {
    appender: Arc<Mutex<RollingFileAppender>>,
}

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: Arc::clone(&self.appender),
            pending: String::new(),
        }
    }
}

/// Buffers formatted output until a line is complete, then redacts and appends it.
struct RedactingWriter {
    inner: Arc<Mutex<RollingFileAppender>>,
    pending: String,
}

impl Write for RedactingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.pending.push_str(&String::from_utf8_lossy(buffer));
        while let Some(index) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=index).collect();
            let mut appender = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            appender.write_all(redact(&line).as_bytes())?;
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut appender = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            appender.write_all(redact(&line).as_bytes())?;
        }
        appender.flush()
    }
}
