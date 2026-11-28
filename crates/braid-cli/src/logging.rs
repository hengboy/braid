//! Logging pipeline that strips credentials before a line leaves the process.
//!
//! Adapters and the transport layer log provider traffic, request metadata and URLs, so a token
//! or pairing code can appear in an otherwise harmless message. The formatter therefore writes
//! through [`RedactingWriter`], which rewrites a complete line before it is emitted instead of
//! relying on every call site to remember what is sensitive. [`redact`] re-exports the policy
//! shared with the desktop shell, diagnostics bundle and every other host surface, so the masking
//! rule lives in `braid_core::redaction` instead of drifting per crate.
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

/// Credential masking policy shared with every other host output surface.
///
/// The CLI keeps writing through its own rotating sink, but the masking rule itself comes from
/// `braid_core::redaction` so a logged token is handled the same way here, in the desktop shell and
/// in the diagnostics bundle.
pub use braid_core::redaction::redact;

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
