//! Rotating, redacted file logging for the desktop shell.
//!
//! The desktop host writes provider traffic, request metadata and URLs, so a credential can end
//! up inside an otherwise harmless line. Every complete line therefore passes through
//! [`redact`] before the rolling appender stores it. That policy is re-exported from
//! `braid_core::redaction`, so the desktop shell masks exactly what the headless CLI, the outbox
//! and the diagnostics bundle mask instead of carrying a near-duplicate copy of the rules.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// Credential masking policy shared with every other host output surface.
pub use braid_core::redaction::redact;

/// Directory created under the data directory to hold rotating log files.
const LOG_DIR: &str = "logs";

/// Prefix shared by the daily desktop log files, which the appender extends with a date.
const LOG_PREFIX: &str = "braid.log";

/// Log files kept in the directory, counting the active one.
const MAX_LOG_FILES: usize = 7;

/// Install the process-wide tracing subscriber with a daily file appender under
/// `<data_dir>/logs/` and return the log file currently being written.
///
/// The directory is created owner-only so log content is not world readable. An already
/// installed global subscriber is left in place; the returned path still names today's file
/// inside the log directory so callers have a stable location to report.
///
/// Today's `braid.log.<YYYY-MM-DD>` file is created before the appender and before retention
/// runs, so it exists even when another subscriber already owns the process and pruning always
/// treats it as the file to keep.
pub fn init_for_data_dir(data_dir: &Path) -> io::Result<PathBuf> {
    let log_dir = data_dir.join(LOG_DIR);
    create_private_dir(&log_dir)?;

    let active = log_dir.join(daily_log_file_name(SystemTime::now()));
    OpenOptions::new().create(true).append(true).open(&active)?;

    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_PREFIX)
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
    prune_logs(&log_dir, &active)?;
    Ok(active)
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

/// Return the daily file name for the UTC calendar the appender's date suffix uses.
fn daily_log_file_name(now: SystemTime) -> String {
    let (year, month, day) = utc_civil_date(now);
    format!("{LOG_PREFIX}.{year:04}-{month:02}-{day:02}")
}

/// Convert an instant to its UTC `(year, month, day)` without pulling in a calendar crate.
fn utc_civil_date(now: SystemTime) -> (i64, u32, u32) {
    let seconds = match now.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(error) => -i64::try_from(error.duration().as_secs()).unwrap_or(i64::MAX),
    };
    let days = seconds.div_euclid(86_400);
    // Days-to-civil conversion (Howard Hinnant's algorithm) with the epoch shifted to 0000-03-01.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = u64::try_from(shifted - era * 146_097).unwrap_or_default();
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = i64::try_from(year_of_era).unwrap_or_default() + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_position = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * month_position + 2) / 5 + 1).unwrap_or(1);
    let month = if month_position < 10 {
        month_position + 3
    } else {
        month_position - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, u32::try_from(month).unwrap_or(1), day)
}

/// Delete the oldest non-active `braid.log*` files until at most [`MAX_LOG_FILES`] remain.
///
/// The date suffix makes lexicographical order chronological order, so the oldest history is
/// removed first. The active file is never a candidate, and a file that cannot be removed is
/// skipped rather than failing startup.
fn prune_logs(log_dir: &Path, active: &Path) -> io::Result<()> {
    let active_name = active.file_name().unwrap_or_default();
    let mut historical: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(log_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        if name == active_name || !name.to_string_lossy().starts_with(LOG_PREFIX) {
            continue;
        }
        historical.push(entry.path());
    }
    historical.sort();

    let mut total = historical.len() + 1;
    for path in historical {
        if total <= MAX_LOG_FILES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total -= 1;
        }
    }
    Ok(())
}

/// Creates one [`RedactingWriter`] per formatted event.
struct RedactingMakeWriter {
    appender: Arc<Mutex<RollingFileAppender>>,
}

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::for_appender(Arc::clone(&self.appender))
    }
}

/// Buffers formatted output until a line is complete, then redacts and appends it.
///
/// A trailing fragment without a newline stays buffered until the writer is flushed, so a
/// partially formatted line is never interleaved with the next event. Dropping the writer flushes
/// that fragment through the redaction policy before the sink is released, so a final unterminated
/// line still reaches the log redacted.
pub struct RedactingWriter {
    sink: Sink,
    pending: String,
}

impl RedactingWriter {
    /// Build a writer that appends redacted lines to a caller-owned file.
    ///
    /// The desktop subscriber uses the rotating sink, so exposing the same writer over a plain
    /// file lets tests exercise the production redaction and line-buffering path.
    pub fn for_file(file: File) -> Self {
        Self {
            sink: Sink::File(file),
            pending: String::new(),
        }
    }

    /// Build a writer that appends redacted lines through the rotating appender.
    fn for_appender(appender: Arc<Mutex<RollingFileAppender>>) -> Self {
        Self {
            sink: Sink::Rotating(appender),
            pending: String::new(),
        }
    }
}

/// Destination behind one [`RedactingWriter`].
enum Sink {
    Rotating(Arc<Mutex<RollingFileAppender>>),
    File(File),
}

impl Write for Sink {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Sink::Rotating(appender) => appender
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .write(buffer),
            Sink::File(file) => file.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Sink::Rotating(appender) => appender
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .flush(),
            Sink::File(file) => file.flush(),
        }
    }
}

impl Write for RedactingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.pending.push_str(&String::from_utf8_lossy(buffer));
        while let Some(index) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=index).collect();
            self.sink.write_all(redact(&line).as_bytes())?;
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

impl Drop for RedactingWriter {
    fn drop(&mut self) {
        // The sink is still live here, so a residual fragment is written redacted instead of
        // being lost with the buffer.
        let _ = self.flush();
    }
}
