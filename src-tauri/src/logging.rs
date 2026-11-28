//! Rotating, redacted file logging for the desktop shell.
//!
//! The desktop host writes provider traffic, request metadata and URLs, so a credential can end
//! up inside an otherwise harmless line. Every complete line therefore passes through
//! [`redact`] before the rolling appender stores it. That policy is re-exported from
//! `braid_core::redaction`, so the desktop shell masks exactly what the headless CLI, the outbox
//! and the diagnostics bundle mask instead of carrying a near-duplicate copy of the rules.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// Credential masking policy shared with every other host output surface.
pub use braid_core::redaction::redact;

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
