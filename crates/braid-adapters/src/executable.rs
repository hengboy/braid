//! Local executable discovery for the shipped agent CLIs.
//!
//! Discovery resolves a bare program name against `PATH`, follows symlinks so a version upgrade
//! that replaces the real binary is observed, and on Windows accepts the shim extensions that a
//! package manager installs instead of a native executable.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Upper bound on a read-only version or login probe so a wedged CLI never hangs discovery.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Extensions tried for a bare program name on Windows.
#[cfg(windows)]
const WINDOWS_EXTENSIONS: [&str; 5] = ["", ".exe", ".cmd", ".bat", ".ps1"];

/// Shim extensions whose real target lives inside the shim script.
const SHIM_EXTENSIONS: [&str; 3] = ["cmd", "bat", "ps1"];

/// Executable extensions accepted as the target of a shim invocation.
const TARGET_EXTENSIONS: [&str; 6] = ["exe", "com", "cmd", "bat", "ps1", "sh"];

/// Resolves an installed program to its canonical path.
///
/// `PATH` is re-read and the candidate re-canonicalized on every call, so a symlink or shim
/// replacement is observed without restarting the host. Returns `None` when the name is absent
/// from `PATH` or does not point at an executable file.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let candidate = Path::new(name);
    if candidate.components().count() > 1 {
        return candidate.is_file().then(|| resolve_candidate(candidate));
    }

    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for extension in program_extensions() {
            let mut file: OsString = name.into();
            file.push(extension);
            let candidate = directory.join(file);
            if is_executable(&candidate) {
                return Some(resolve_candidate(&candidate));
            }
        }
    }
    None
}

/// Canonicalizes a discovered candidate, preferring a Windows shim's real target.
fn resolve_candidate(candidate: &Path) -> PathBuf {
    #[cfg(windows)]
    if is_shim(candidate) {
        if let Some(target) = resolve_shim_target(candidate) {
            return target;
        }
    }
    canonical(candidate)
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
pub async fn probe_version(
    program: &str,
    args: &[String],
    env: &[(String, String)],
) -> Option<String> {
    let output = timed_output(program, args, env).await?;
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

/// Runs one bounded probe process, killing it on timeout or when the future is dropped.
async fn timed_output(
    program: &str,
    args: &[String],
    env: &[(String, String)],
) -> Option<std::process::Output> {
    let mut command = tokio::process::Command::new(program);
    command.args(args).kill_on_drop(true);
    for (key, value) in env {
        command.env(key, value);
    }
    tokio::time::timeout(PROBE_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()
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

/// Case-insensitive fragments that mean a failed probe reported a missing credential.
const AUTH_FAILURE_SIGNALS: [&str; 4] = [
    "invalid api key",
    "missing api key",
    "api key not configured",
    "api key required",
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

/// Reports whether provider output describes a missing or rejected credential.
///
/// The same case-insensitive signals as [`probe_login`] are used, so a runtime authentication
/// failure reported on `stderr` is recognised without a separate wording table.
pub fn mentions_auth_failure(text: &str) -> bool {
    let lowered = text.to_lowercase();
    LOGIN_NEGATIVE_SIGNALS
        .iter()
        .chain(AUTH_FAILURE_SIGNALS.iter())
        .any(|signal| lowered.contains(signal))
}

/// Runs a provider login-status probe and reports whether the CLI is authenticated.
pub async fn probe_login(program: &str, args: &[String], env: &[(String, String)]) -> Option<bool> {
    let output = timed_output(program, args, env).await?;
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

/// Resolves the executable that a Windows package-manager shim launches.
///
/// Package managers install `.cmd`/`.bat`/`.ps1` wrappers instead of the real binary. The wrapper
/// names its target through a `_prog`-style assignment, a `%~dp0`-relative invocation or a quoted
/// `&` invocation in PowerShell, so the parser reads the script text and resolves those markers
/// against the shim's own directory. Parsing is portable and never requires the file to be
/// executable or the target to exist. `None` means the script names no plausible executable.
pub fn resolve_shim_target(shim: &Path) -> Option<PathBuf> {
    if !is_shim(shim) {
        return None;
    }
    let extension = shim
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)?;
    let contents = std::fs::read(shim).ok()?;
    let text = String::from_utf8_lossy(&contents);
    let base = shim
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())?;
    match extension.as_str() {
        "ps1" => powershell_target(&text, base),
        "cmd" | "bat" => batch_target(&text, base),
        _ => None,
    }
}

/// Reports whether `path` names a shim script whose target has to be resolved.
fn is_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            SHIM_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
        .unwrap_or(false)
}

fn batch_target(text: &str, base: &Path) -> Option<PathBuf> {
    let mut variables = HashMap::new();
    let mut invocations = String::new();
    for line in text.lines() {
        match batch_assignment(line) {
            Some((name, value)) => {
                variables.insert(name.to_ascii_lowercase(), value);
            }
            None => {
                invocations.push_str(line);
                invocations.push('\n');
            }
        }
    }
    quoted_tokens(&invocations)
        .into_iter()
        .find_map(|token| shim_target_path(&expand_batch_token(&token, &variables, base), base))
}

/// Parses one `SET "name=value"` line, ignoring every other batch statement.
fn batch_assignment(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let lowered = trimmed.to_ascii_lowercase();
    if !lowered.starts_with("set ") && !lowered.starts_with("set\t") {
        return None;
    }
    let rest = trimmed[4..].trim().trim_matches('"');
    let (name, value) = rest.split_once('=')?;
    let name = name.trim();
    if name.is_empty() || name.chars().any(|ch| ch == '%' || ch == ' ' || ch == '/') {
        return None;
    }
    Some((name.to_owned(), value.trim().trim_matches('"').to_owned()))
}

fn expand_batch_token(token: &str, variables: &HashMap<String, String>, base: &Path) -> String {
    let mut value = token.to_owned();
    for _ in 0..4 {
        let with_base = substitute_base(&value, "%~dp0", base)
            .or_else(|| substitute_base(&value, "%dp0%", base))
            .unwrap_or_else(|| value.clone());
        let expanded = expand_variables(&with_base, variables).unwrap_or(with_base);
        if expanded == value {
            break;
        }
        value = expanded;
    }
    value
}

/// Replaces a base-directory marker with `base`, keeping the remainder as a relative path.
fn substitute_base(token: &str, marker: &str, base: &Path) -> Option<String> {
    let index = token.to_ascii_lowercase().find(marker)?;
    let base_text = base.to_string_lossy().replace('\\', "/");
    let remainder = token[index + marker.len()..].trim_start_matches(['\\', '/']);
    let mut expanded = String::from(&token[..index]);
    expanded.push_str(base_text.trim_end_matches('/'));
    if !remainder.is_empty() {
        expanded.push('/');
        expanded.push_str(remainder);
    }
    Some(expanded)
}

/// Expands `%name%` references; `None` when the token referenced no known variable.
fn expand_variables(token: &str, variables: &HashMap<String, String>) -> Option<String> {
    let mut result = String::new();
    let mut rest = token;
    let mut replaced = false;
    while let Some(start) = rest.find('%') {
        result.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            result.push_str(&rest[start..]);
            return replaced.then_some(result);
        };
        let name = &after[..end];
        match variables.get(&name.to_ascii_lowercase()) {
            Some(value) => {
                result.push_str(value);
                replaced = true;
            }
            None => {
                result.push('%');
                result.push_str(name);
                result.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    result.push_str(rest);
    replaced.then_some(result)
}

fn powershell_target(text: &str, base: &Path) -> Option<PathBuf> {
    for line in text.lines() {
        let Some(invocation) = line.trim_start().strip_prefix('&') else {
            continue;
        };
        let Some(token) = quoted_tokens(invocation).into_iter().next() else {
            continue;
        };
        let expanded = expand_powershell_token(&token, base);
        if let Some(target) = shim_target_path(&expanded, base) {
            return Some(target);
        }
    }
    None
}

fn expand_powershell_token(token: &str, base: &Path) -> String {
    let mut value = token.to_owned();
    for marker in ["$psscriptroot", "$basedir"] {
        if let Some(expanded) = substitute_base(&value, marker, base) {
            value = expanded;
        }
    }
    value
}

/// Collects the double-quoted segments of a script in source order.
fn quoted_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current: Option<String> = None;
    for ch in text.chars() {
        match ch {
            '"' => match current.take() {
                Some(token) => tokens.push(token),
                None => current = Some(String::new()),
            },
            other => {
                if let Some(token) = current.as_mut() {
                    token.push(other);
                }
            }
        }
    }
    tokens
}

/// Turns a fully expanded shim token into the executable it names.
fn shim_target_path(value: &str, base: &Path) -> Option<PathBuf> {
    let value = value.trim().trim_matches('"');
    if value.is_empty() || value.contains('%') || value.contains('$') {
        return None;
    }
    let candidate = PathBuf::from(value);
    if !has_target_extension(&candidate) {
        return None;
    }
    if is_absolute_windows(value) || candidate.is_absolute() {
        return Some(candidate);
    }
    Some(base.join(value.trim_start_matches(['\\', '/'])))
}

fn has_target_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            TARGET_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
        .unwrap_or(false)
}

/// Recognises Windows absolute paths independently of the host compiling this crate.
fn is_absolute_windows(value: &str) -> bool {
    if value.starts_with("\\\\") || value.starts_with("//") {
        return true;
    }
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}
