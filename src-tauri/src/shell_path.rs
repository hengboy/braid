//! Extend the desktop process environment from the operator's login shell.
//!
//! A bundle started from Finder or a desktop launcher inherits the platform's minimal `PATH`, so
//! provider discovery and every provider subprocess would miss CLIs installed under the
//! operator's home directory even though a terminal finds them. [`apply_login_shell_path`] asks
//! the login shell for its `PATH` once, before the embedded host is assembled, and merges the
//! answer ahead of the inherited value. A missing shell, a failed probe or a timeout leaves the
//! inherited `PATH` untouched, so startup never depends on the probe succeeding.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Marker printed immediately ahead of the login shell's `PATH`.
const PATH_MARKER: &str = "__braid_login_path__";
/// Upper bound on the whole login-shell probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// How often the probe checks whether the shell has exited.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Extend this process's `PATH` with the directories the operator's login shell reports.
///
/// Runs once, before the Tauri builder and the embedded host thread exist. A missing shell, a
/// spawn error, a non-zero exit or a timeout changes nothing.
pub fn apply_login_shell_path() {
    let Some(login) = read_login_shell_path() else {
        return;
    };
    let current = std::env::var_os("PATH");
    let Some(merged) = merge_login_path(&login, current.as_deref()) else {
        return;
    };
    // SAFETY: `run()` calls this before the Tauri builder starts and before the embedded host
    // thread is spawned, so no other thread reads the environment while it is replaced.
    unsafe { std::env::set_var("PATH", &merged) };
}

/// The shell that answers the probe: `$SHELL` when it names an existing absolute file.
fn login_shell() -> Option<PathBuf> {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|shell| shell.is_absolute() && shell.is_file())
        .or_else(default_shell)
}

/// Fallback shell for a process that inherited no usable `$SHELL`.
#[cfg(target_os = "macos")]
fn default_shell() -> Option<PathBuf> {
    Some(PathBuf::from("/bin/zsh"))
}

#[cfg(not(target_os = "macos"))]
fn default_shell() -> Option<PathBuf> {
    None
}

/// Ask the login shell for its `PATH`, or `None` when the probe fails or exceeds the deadline.
fn read_login_shell_path() -> Option<OsString> {
    let shell = login_shell()?;
    // `printenv` reads the exported value verbatim; expanding `$PATH` in the shell would join a
    // fish list with spaces and lose the real directories.
    let mut child = Command::new(shell)
        .arg("-ilc")
        .arg(format!("printf '%s' {PATH_MARKER}; command printenv PATH"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (output_tx, output_rx) = std::sync::mpsc::channel();
    // A chatty rc can fill the pipe buffer, so drain it on a reader thread while the wait below
    // stays bounded by the deadline.
    let _ = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        let _ = output_tx.send(buffer);
    });

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL_INTERVAL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let output = output_rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?;
    if !status.success() {
        return None;
    }
    let value = marked_path(&output)?;
    os_string_from_path_bytes(value)
}

/// Return the non-empty value that follows the last marker occurrence, up to the first newline.
fn marked_path(output: &[u8]) -> Option<&[u8]> {
    let marker = PATH_MARKER.as_bytes();
    let start = output
        .windows(marker.len())
        .rposition(|window| window == marker)?
        + marker.len();
    let rest = &output[start..];
    let end = rest
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(rest.len());
    let value = rest[..end].trim_ascii();
    (!value.is_empty()).then_some(value)
}

/// Rebuild a `PATH` value from raw shell output, preserving non-UTF8 entries on Unix.
#[cfg(unix)]
fn os_string_from_path_bytes(bytes: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    Some(OsString::from_vec(bytes.to_vec()))
}

#[cfg(not(unix))]
fn os_string_from_path_bytes(bytes: &[u8]) -> Option<OsString> {
    std::str::from_utf8(bytes).ok().map(OsString::from)
}

/// Put the login shell's directories ahead of the current `PATH`, dropping duplicates.
///
/// The current value is returned unchanged when the login answer holds no usable directory, so a
/// shell that prints an empty `PATH` cannot shrink the inherited environment. `None` means the
/// current `PATH` is unset and there is nothing to set.
fn merge_login_path(login: &OsStr, current: Option<&OsStr>) -> Option<OsString> {
    let login: Vec<PathBuf> = std::env::split_paths(login)
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    if login.is_empty() {
        return current.map(OsString::from);
    }
    let current = current
        .into_iter()
        .flat_map(|value| std::env::split_paths(value));
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for path in login.into_iter().chain(current) {
        if !path.as_os_str().is_empty() && seen.insert(path.clone()) {
            merged.push(path);
        }
    }
    std::env::join_paths(merged).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_path_after_last_marker_from_noisy_output() {
        let output = b"Last login: today\nbanner __braid_login_path__/ignored\n\
            __braid_login_path__/Users/me/.bun/bin:/usr/bin\r\n";
        assert_eq!(
            marked_path(output),
            Some(&b"/Users/me/.bun/bin:/usr/bin"[..])
        );
        assert_eq!(marked_path(b"no marker here\n"), None);
    }

    #[test]
    fn merges_login_directories_first_without_duplicates() {
        let merged = merge_login_path(
            OsStr::new("/Users/me/.bun/bin:/usr/bin:/opt/homebrew/bin"),
            Some(OsStr::new("/usr/bin:/opt/homebrew/bin:/bin")),
        );
        assert_eq!(
            merged,
            Some(OsString::from(
                "/Users/me/.bun/bin:/usr/bin:/opt/homebrew/bin:/bin"
            ))
        );
    }

    #[test]
    fn keeps_current_entries_the_login_shell_omits() {
        let merged = merge_login_path(
            OsStr::new("/opt/homebrew/bin"),
            Some(OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin")),
        );
        assert_eq!(
            merged,
            Some(OsString::from(
                "/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
            ))
        );
    }

    #[test]
    fn empty_login_answer_keeps_the_current_path() {
        let current = Some(OsStr::new("/usr/bin:/bin"));
        assert_eq!(
            merge_login_path(OsStr::new(""), current),
            current.map(OsString::from)
        );
        assert_eq!(
            merge_login_path(OsStr::new(":"), current),
            current.map(OsString::from)
        );
        assert_eq!(merge_login_path(OsStr::new(""), None), None);
    }
}
