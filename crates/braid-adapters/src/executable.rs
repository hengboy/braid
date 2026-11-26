//! Local executable discovery for the shipped agent CLIs.
//!
//! Discovery resolves a bare program name against `PATH`, follows symlinks so a version upgrade
//! that replaces the real binary is observed, and on Windows accepts the shim extensions that a
//! package manager installs instead of a native executable.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Extensions tried for a bare program name on Windows.
#[cfg(windows)]
const WINDOWS_EXTENSIONS: [&str; 5] = ["", ".exe", ".cmd", ".bat", ".ps1"];

/// Resolves an installed program to its canonical path.
///
/// Returns `None` when the name is absent from `PATH` or does not point at an executable file.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let candidate = Path::new(name);
    if candidate.components().count() > 1 {
        return candidate.is_file().then(|| canonical(candidate));
    }

    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for extension in program_extensions() {
            let mut file: OsString = name.into();
            file.push(extension);
            let candidate = directory.join(file);
            if is_executable(&candidate) {
                return Some(canonical(&candidate));
            }
        }
    }
    None
}

#[cfg(windows)]
fn program_extensions() -> &'static [&'static str] {
    &WINDOWS_EXTENSIONS
}

#[cfg(not(windows))]
fn program_extensions() -> &'static [&'static str] {
    &[""]
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Runs `<program> <args...> --version`-style probes and returns the first reported line.
pub async fn probe_version(program: &str, args: &[String]) -> Option<String> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// Case-insensitive fragments that mean the CLI is definitively not authenticated.
///
/// They are matched before the positive fragments because several negatives embed a positive one,
/// for example `not logged in` and `unauthenticated`.
const LOGIN_NEGATIVE_SIGNALS: [&str; 5] = [
    "\"loggedin\":false",
    "\"logged_in\":false",
    "not logged in",
    "not authenticated",
    "unauthenticated",
];

/// Case-insensitive fragments that mean a successful probe reported an authenticated CLI.
///
/// Besides the textual login wording, providers print credential-shaped confirmations such as
/// `API key configured - sk-…` instead of a session login.
const LOGIN_POSITIVE_SIGNALS: [&str; 5] = [
    "logged in",
    "\"loggedin\":true",
    "api key configured",
    "api key",
    "authenticated",
];

/// Runs a provider login-status probe and reports whether the CLI is authenticated.
pub async fn probe_login(program: &str, args: &[String]) -> Option<bool> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .output()
        .await
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
        let flag = value
            .get("loggedIn")
            .or_else(|| value.get("logged_in"))
            .and_then(serde_json::Value::as_bool);
        if let Some(flag) = flag {
            return Some(flag);
        }
    }
    let mut lowered = stdout.to_lowercase();
    lowered.push('\n');
    lowered.push_str(&String::from_utf8_lossy(&output.stderr).to_lowercase());
    if LOGIN_NEGATIVE_SIGNALS
        .iter()
        .any(|signal| lowered.contains(signal))
    {
        return Some(false);
    }
    Some(
        output.status.success()
            && LOGIN_POSITIVE_SIGNALS
                .iter()
                .any(|signal| lowered.contains(signal)),
    )
}
