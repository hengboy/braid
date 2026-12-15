//! Classification and bounded projection of long-running work as background tasks.
//!
//! A provider only reports tool calls and, sometimes, its own background jobs; whether a call is a
//! delegated CLI, a script, a verification gate or just a command that has been running for a while
//! is decided here, once, from the shared [`ToolCallCategory`] vocabulary and the structured input.
//! The module never guesses from text outside a command tool, and every persisted string is bounded
//! before it can reach SQLite or the wire.

use braid_protocol::domain::{
    BackgroundTaskKind, BackgroundTaskStatus, ToolCallCategory, ToolCallProgress, ToolCallStatus,
};
use serde_json::Value;

use crate::runtime::tool_activity;

/// A command that has run this long is promoted even when no specific rule matched it.
pub const LONG_RUNNING_THRESHOLD_MS: i64 = 5_000;

/// Bytes of tool output kept inline in a background task summary.
pub const INLINE_OUTPUT_CAP_BYTES: usize = 16 * 1024;

/// Bytes of command text kept inline in a background task summary.
pub const INLINE_COMMAND_CAP_BYTES: usize = 8 * 1024;

/// Longest derived title, including its truncation marker.
pub const TITLE_CAP_BYTES: usize = 120;

/// Shortest interval between two streamed output updates of the same task.
pub const STREAM_UPDATE_THROTTLE_MS: i64 = 400;

/// Structured facts extracted from one command tool input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandFacts {
    /// Command text exactly as the provider supplied it.
    pub command: String,
    /// Working directory the provider declared for this command, when any.
    pub cwd: Option<String>,
    /// Whether the provider explicitly asked to run this command in the background.
    pub run_in_background: bool,
}

/// One task the classifier decided to track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskCandidate {
    /// Family of the tracked work.
    pub kind: BackgroundTaskKind,
    /// Optional short badge shown beside the title.
    pub badge: Option<String>,
    /// Bounded, human-readable title.
    pub title: String,
    /// Bounded command text.
    pub command: Option<String>,
    /// Working directory the provider declared, when any.
    pub cwd: Option<String>,
}

/// Classify one tool call into a background task candidate.
///
/// Only `ToolCallCategory::Command` inputs are considered: subagent launches, todo updates, file
/// reads and changes, searches, web access, context compaction and skill loads are never background
/// tasks even when their text happens to name a command.
pub fn classify_tool_call(name: &str, input: &Value) -> Option<TaskCandidate> {
    if tool_activity::classify(name, input).category != ToolCallCategory::Command {
        return None;
    }
    let facts = command_facts(input)?;
    let core = core_words(&facts.command);
    let first_word = core.first()?;
    let executable = executable_name(first_word);
    match specific_class(first_word, &executable, &core[1..]) {
        Some((kind, title)) => Some(task_candidate(kind, title, None, &facts)),
        None if facts.run_in_background => Some(task_candidate(
            BackgroundTaskKind::ProviderJob,
            &derived_title(&facts.command),
            Some("Background"),
            &facts,
        )),
        None => None,
    }
}

/// Build the promotion candidate for a command that crossed the long-running threshold.
///
/// A call that already matched a specific rule keeps its own classification: the caller only asks
/// for this candidate when no row exists yet, and a non-command category is never promoted.
pub fn long_running_candidate(progress: &ToolCallProgress) -> Option<TaskCandidate> {
    if progress.category != Some(ToolCallCategory::Command) {
        return None;
    }
    let title = progress
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(bounded_title)
        .or_else(|| {
            progress
                .input
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty())
                .map(derived_title)
        })
        .or_else(|| {
            let name = progress.name.trim();
            (!name.is_empty()).then(|| bounded_title(name))
        })?;
    Some(TaskCandidate {
        kind: BackgroundTaskKind::LongRunningCommand,
        badge: Some("Shell".to_owned()),
        title,
        command: progress
            .input
            .as_deref()
            .map(|command| bounded_command(command).0),
        cwd: None,
    })
}

/// Build the title of a provider-reported background job.
pub fn job_title(title: Option<&str>, command: Option<&str>) -> String {
    let supplied = title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(bounded_title);
    supplied
        .or_else(|| {
            command
                .map(str::trim)
                .filter(|command| !command.is_empty())
                .map(derived_title)
        })
        .unwrap_or_else(|| "Background job".to_owned())
}

/// Whether `started_at` has reached the long-running threshold by `now`.
pub fn is_long_running(started_at: Option<i64>, now: i64) -> bool {
    started_at.is_some_and(|started| now.saturating_sub(started) >= LONG_RUNNING_THRESHOLD_MS)
}

/// Project a tool status onto the background task lifecycle.
pub fn status_for_tool(status: ToolCallStatus) -> BackgroundTaskStatus {
    match status {
        ToolCallStatus::Running => BackgroundTaskStatus::Running,
        ToolCallStatus::Completed => BackgroundTaskStatus::Completed,
        ToolCallStatus::Failed => BackgroundTaskStatus::Failed,
        ToolCallStatus::Cancelled => BackgroundTaskStatus::Cancelled,
        ToolCallStatus::Unknown => BackgroundTaskStatus::Running,
    }
}

/// Bound one title to [`TITLE_CAP_BYTES`] on a UTF-8 boundary.
pub fn bounded_title(text: &str) -> String {
    let first_line = text.trim().lines().next().unwrap_or_default().trim();
    let (bounded, _) = cut_with_marker(first_line, TITLE_CAP_BYTES);
    bounded
}

/// Bound command text to [`INLINE_COMMAND_CAP_BYTES`], reporting whether anything was dropped.
pub fn bounded_command(text: &str) -> (String, bool) {
    cut_with_marker(text, INLINE_COMMAND_CAP_BYTES)
}

/// Bound output text to [`INLINE_OUTPUT_CAP_BYTES`], reporting whether anything was dropped.
pub fn bounded_output(text: &str) -> (String, bool) {
    cut_with_marker(text, INLINE_OUTPUT_CAP_BYTES)
}

/// A concise title derived from command text, falling back to the text itself.
pub fn derived_title(command: &str) -> String {
    let core = core_words(command);
    if core.is_empty() {
        bounded_title(command)
    } else {
        bounded_title(&core.join(" "))
    }
}

/// Structured facts of one command tool input, if it carries command text at all.
pub fn command_facts(input: &Value) -> Option<CommandFacts> {
    let command = command_text(input)?;
    let cwd = string_field(
        input,
        &[
            "cwd",
            "workdir",
            "working_directory",
            "workingDirectory",
            "directory",
        ],
    )
    .map(str::to_owned);
    let run_in_background = bool_field(
        input,
        &["run_in_background", "runInBackground", "background"],
    );
    Some(CommandFacts {
        command,
        cwd,
        run_in_background,
    })
}

fn task_candidate(
    kind: BackgroundTaskKind,
    title: &str,
    badge: Option<&str>,
    facts: &CommandFacts,
) -> TaskCandidate {
    TaskCandidate {
        kind,
        badge: badge.map(str::to_owned),
        title: bounded_title(title),
        command: Some(bounded_command(&facts.command).0),
        cwd: facts.cwd.clone(),
    }
}

/// The specific family a core command belongs to, or `None` when only the long-running fallback
/// could apply.
fn specific_class(
    first_word: &str,
    executable: &str,
    args: &[String],
) -> Option<(BackgroundTaskKind, &'static str)> {
    if let Some(title) = cli_delegation(executable, args) {
        return Some((BackgroundTaskKind::CliDelegation, title));
    }
    if let Some(title) = local_service(first_word, executable, args) {
        return Some((BackgroundTaskKind::LocalService, title));
    }
    if let Some(title) = verification(executable, args) {
        return Some((BackgroundTaskKind::Verification, title));
    }
    if is_relative_shell_script(first_word) {
        return Some((BackgroundTaskKind::Script, "Script · sh"));
    }
    script(executable, args).map(|title| (BackgroundTaskKind::Script, title))
}

/// Whether a command directly executes a relative `.sh` script such as `./scripts/build.sh`.
fn is_relative_shell_script(word: &str) -> bool {
    word.starts_with("./") && word.ends_with(".sh")
}

fn cli_delegation(executable: &str, args: &[String]) -> Option<&'static str> {
    match executable {
        "codex" => Some("CLI · codex"),
        "opencode" if args.first().map(String::as_str) != Some("serve") => Some("CLI · opencode"),
        "claude" if has_flag(args, &["-p", "--print"]) => Some("CLI · claude"),
        "gemini" => Some("CLI · gemini"),
        "aider" => Some("CLI · aider"),
        _ => None,
    }
}

/// Launched local temporary services: static file servers, dev servers, API servers, containers
/// and local infrastructure daemons.
fn local_service(_first_word: &str, executable: &str, args: &[String]) -> Option<&'static str> {
    let mut executable = executable.to_owned();
    let mut args = args;
    for _ in 0..4 {
        let Some(index) = wrapped_command_index(&executable, args) else {
            break;
        };
        executable = executable_name(&args[index]);
        args = &args[index + 1..];
    }
    if service_probe_only(args) {
        return None;
    }
    let executable = executable.as_str();
    if let Some(title) = python_service(executable, args) {
        return Some(title);
    }
    if let Some(title) = static_http_service(executable, args) {
        return Some(title);
    }
    if let Some(title) = dev_server(executable, args) {
        return Some(title);
    }
    if let Some(title) = api_service(executable, args) {
        return Some(title);
    }
    if let Some(title) = container_service(executable, args) {
        return Some(title);
    }
    local_infrastructure(executable, args)
}

/// Index in `args` where the wrapped command starts for common package runners.
fn wrapped_command_index(executable: &str, args: &[String]) -> Option<usize> {
    match executable {
        "npx" | "pnpx" | "bunx" => args.iter().position(|arg| !arg.starts_with('-')),
        "pnpm" | "npm" if args.first().map(String::as_str) == Some("exec") => {
            let rest = &args[1..];
            let offset = rest.iter().position(|arg| arg == "--").map_or(0, |i| i + 1);
            (!rest[offset..].is_empty()).then_some(1 + offset)
        }
        "uv" | "poetry" if args.first().map(String::as_str) == Some("run") => {
            let rest = &args[1..];
            let offset = rest.iter().position(|arg| arg == "--").map_or(0, |i| i + 1);
            (!rest[offset..].is_empty()).then_some(1 + offset)
        }
        _ => None,
    }
}

fn service_probe_only(args: &[String]) -> bool {
    has_flag(args, &["--help", "--version", "-v", "-V"])
}

fn python_service(executable: &str, args: &[String]) -> Option<&'static str> {
    if !matches!(executable, "python" | "python3") {
        return None;
    }
    if let Some(index) = args.iter().position(|arg| arg == "-m")
        && let Some(module) = args.get(index + 1).map(String::as_str)
    {
        match module {
            "http.server" | "SimpleHTTPServer" | "aiohttp.web" => {
                return Some("Service · http");
            }
            "uvicorn" | "gunicorn" => return Some("Service · api"),
            "flask" | "streamlit" => {
                return args
                    .iter()
                    .skip(index + 2)
                    .any(|arg| arg == "run")
                    .then_some("Service · api");
            }
            _ => {}
        }
    }
    args.windows(2)
        .any(|pair| pair[0].ends_with("manage.py") && pair[1] == "runserver")
        .then_some("Service · api")
}

fn static_http_service(executable: &str, args: &[String]) -> Option<&'static str> {
    match executable {
        "php" if args.iter().any(|arg| arg == "-S" || arg.starts_with("-S")) => {
            Some("Service · http")
        }
        "ruby"
            if has_flag(args, &["-run"])
                && has_flag(args, &["-e"])
                && has_flag(args, &["httpd"]) =>
        {
            Some("Service · http")
        }
        "caddy"
            if matches!(
                args.first().map(String::as_str),
                Some("file-server" | "run")
            ) =>
        {
            Some("Service · http")
        }
        "miniserve" | "http-server" | "live-server" | "serve" => Some("Service · http"),
        _ => None,
    }
}

fn dev_server(executable: &str, args: &[String]) -> Option<&'static str> {
    let first = args.first().map(String::as_str);
    match executable {
        "pnpm" | "npm" | "yarn" | "bun" => {
            if matches!(
                first,
                Some("dev" | "start" | "serve" | "preview" | "storybook")
            ) || (first == Some("run")
                && matches!(
                    args.get(1).map(String::as_str),
                    Some("dev" | "start" | "serve" | "preview" | "storybook")
                ))
            {
                Some("Service · dev")
            } else {
                None
            }
        }
        "vite" if !matches!(first, Some("build" | "optimize")) => Some("Service · dev"),
        "next" if matches!(first, Some("dev" | "start")) => Some("Service · dev"),
        "nuxt" if matches!(first, Some("dev" | "preview")) => Some("Service · dev"),
        "astro" if matches!(first, Some("dev" | "preview")) => Some("Service · dev"),
        "webpack" if first == Some("serve") => Some("Service · dev"),
        "webpack-dev-server" => Some("Service · dev"),
        "parcel" if first != Some("build") => Some("Service · dev"),
        "storybook" if first == Some("dev") => Some("Service · dev"),
        "tauri" | "wrangler" | "vercel" | "netlify" | "convex" if first == Some("dev") => {
            Some("Service · dev")
        }
        "supabase" if first == Some("start") => Some("Service · dev"),
        _ => None,
    }
}

fn api_service(executable: &str, args: &[String]) -> Option<&'static str> {
    let first = args.first().map(String::as_str);
    match executable {
        "uvicorn" | "gunicorn" | "gradio" | "air" => Some("Service · api"),
        "fastapi" if matches!(first, Some("dev" | "run")) => Some("Service · api"),
        "flask" | "streamlit" if first == Some("run") => Some("Service · api"),
        "braid" | "opencode" if first == Some("serve") => Some("Service · api"),
        "cargo" if first == Some("run") && cargo_run_is_service(&args[1..]) => {
            Some("Service · api")
        }
        "rails" if matches!(first, Some("s" | "server")) => Some("Service · api"),
        "mix" if first == Some("phx.server") => Some("Service · api"),
        "mvn" if has_flag(args, &["spring-boot:run"]) => Some("Service · api"),
        "gradle" | "gradlew" if args.iter().any(|arg| arg.eq_ignore_ascii_case("bootrun")) => {
            Some("Service · api")
        }
        "dotnet" if first == Some("watch") => Some("Service · api"),
        _ => None,
    }
}

fn cargo_run_is_service(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(arg.as_str(), "serve" | "server" | "daemon" | "dev")
            || arg.ends_with("-serve")
            || arg.ends_with("-server")
            || arg.ends_with("-daemon")
            || arg.ends_with("-dev")
    })
}

fn container_service(executable: &str, args: &[String]) -> Option<&'static str> {
    match executable {
        "docker"
            if args.first().map(String::as_str) == Some("compose")
                && args.iter().skip(1).any(|arg| arg == "up") =>
        {
            Some("Service · container")
        }
        "docker"
            if args.first().map(String::as_str) == Some("run") && has_publish_or_detach(args) =>
        {
            Some("Service · container")
        }
        "docker-compose" if args.iter().any(|arg| arg == "up") => Some("Service · container"),
        _ => None,
    }
}

fn has_publish_or_detach(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| {
        matches!(arg.as_str(), "-p" | "--publish" | "-d" | "--detach")
            || arg.starts_with("--publish=")
            || arg.starts_with("--detach=")
            || (arg.starts_with("-p") && arg.len() > 2)
    })
}

fn local_infrastructure(executable: &str, args: &[String]) -> Option<&'static str> {
    let first = args.first().map(String::as_str);
    match executable {
        "pg_ctl" if first == Some("start") => Some("Service · local"),
        "minio" if first == Some("server") => Some("Service · local"),
        "cloudflared" if first == Some("tunnel") => Some("Service · local"),
        "redis-server" | "mongod" | "mysqld" | "postgres" | "nginx" | "ngrok" | "localtunnel"
        | "lt" => Some("Service · local"),
        _ => None,
    }
}

fn verification(executable: &str, args: &[String]) -> Option<&'static str> {
    let first = args.first().map(String::as_str);
    match executable {
        "cargo" if matches!(first, Some("test" | "build" | "check" | "clippy" | "bench")) => {
            Some("Verify · cargo")
        }
        "pnpm" | "npm" | "yarn" | "bun"
            if matches!(
                first,
                Some("test" | "build" | "verify" | "lint" | "typecheck" | "check" | "e2e")
            ) =>
        {
            Some("Verify · pkg")
        }
        "pytest" | "vitest" | "jest" | "playwright" => Some("Verify · build"),
        "go" if matches!(first, Some("test" | "build")) => Some("Verify · build"),
        "make" | "cmake" | "mvn" | "gradle" | "gradlew" => Some("Verify · build"),
        "docker" if first == Some("build") => Some("Verify · build"),
        _ => None,
    }
}

fn script(executable: &str, args: &[String]) -> Option<&'static str> {
    match executable {
        "python" | "python3" if !has_flag(args, &["--version", "-V"]) => Some("Script · py"),
        "uv" | "poetry" if args.first().map(String::as_str) == Some("run") => Some("Script · py"),
        "node" | "bun" | "tsx" | "ts-node" | "tsnode" | "deno" if !pure_version(args) => {
            Some("Script · js")
        }
        "bash" | "sh" | "zsh" if args.first().is_some_and(|arg| arg.ends_with(".sh")) => {
            Some("Script · sh")
        }
        _ => None,
    }
}

fn has_flag(args: &[String], flags: &[&str]) -> bool {
    args.iter().any(|arg| flags.contains(&arg.as_str()))
}

fn pure_version(args: &[String]) -> bool {
    matches!(args, [only] if only == "-v" || only == "--version")
}

/// The executable name of one shell word, without any directory prefix, lowercased.
fn executable_name(word: &str) -> String {
    std::path::Path::new(word)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(word)
        .to_ascii_lowercase()
}

/// Split command text into its effective words after removing common shell wrappers.
fn core_words(command: &str) -> Vec<String> {
    core_words_at(command, 0)
}

fn core_words_at(command: &str, depth: usize) -> Vec<String> {
    if depth >= 4 {
        return shell_words(command);
    }
    let mut remaining = command.trim().to_owned();
    while let Some(rest) = leading_cd_remainder(&remaining) {
        remaining = rest;
    }
    let mut words = strip_leading_env(shell_words(&remaining));
    while words.last().is_some_and(|word| word == "&" || word == ";") {
        words.pop();
    }
    let Some(first) = words.first() else {
        return Vec::new();
    };
    let executable = executable_name(first);
    if matches!(executable.as_str(), "bash" | "sh" | "zsh")
        && let Some(flag) = words.get(1)
        && flag.starts_with('-')
        && !flag.starts_with("--")
        && flag.contains('c')
    {
        let script = words[2..].join(" ");
        if !script.is_empty() {
            return core_words_at(&script, depth + 1);
        }
    }
    words
}

/// If the command starts with `cd … &&`, return the text after the first operator.
fn leading_cd_remainder(command: &str) -> Option<String> {
    let (head, rest) = split_first_operator(command, "&&")?;
    let words = strip_leading_env(shell_words(head));
    if words.first().map(String::as_str) != Some("cd") {
        return None;
    }
    let rest = rest.trim_start();
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Drop leading `env`, daemon wrapper words and `NAME=value` assignments from a token list.
fn strip_leading_env(mut words: Vec<String>) -> Vec<String> {
    loop {
        match words.first().map(String::as_str) {
            Some("env" | "nohup") => {
                words.remove(0);
            }
            Some("setsid") => {
                words.remove(0);
                while words.first().is_some_and(|word| word.starts_with('-')) {
                    words.remove(0);
                }
            }
            Some(word) if is_env_assignment(word) => {
                words.remove(0);
            }
            _ => return words,
        }
    }
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Split `text` at the first occurrence of `operator` that is outside quotes.
fn split_first_operator<'a>(text: &'a str, operator: &str) -> Option<(&'a str, &'a str)> {
    let bytes = text.as_bytes();
    let operator = operator.as_bytes();
    let mut index = 0usize;
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if escaped {
            escaped = false;
            index += 1;
            continue;
        }
        match byte {
            b'\\' if !single => escaped = true,
            b'\'' if !double => single = !single,
            b'"' if !single => double = !double,
            _ => {}
        }
        if !single
            && !double
            && bytes[index..].starts_with(operator)
            && let Some((head, rest)) = text.split_at_checked(index)
            && let Some(rest) = rest.get(operator.len()..)
        {
            return Some((head, rest));
        }
        index += 1;
    }
    None
}

/// Tokenize shell text into words, honoring single quotes, double quotes and backslash escapes.
fn shell_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    for character in text.chars() {
        if escaped {
            current.push(character);
            started = true;
            escaped = false;
            continue;
        }
        match character {
            '\\' if !single => escaped = true,
            '\'' if !double => {
                single = !single;
                started = true;
            }
            '"' if !single => {
                double = !double;
                started = true;
            }
            character if character.is_whitespace() && !single && !double => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            character => {
                current.push(character);
                started = true;
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

fn command_text(input: &Value) -> Option<String> {
    match input.get("command").or_else(|| input.get("CommandLine")) {
        Some(Value::String(text)) => (!text.trim().is_empty()).then(|| text.clone()),
        Some(Value::Array(parts)) => {
            let joined = parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            (!joined.trim().is_empty()).then_some(joined)
        }
        _ => None,
    }
}

fn string_field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        input
            .get(*key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    })
}

fn bool_field(input: &Value, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| input.get(*key).and_then(Value::as_bool).unwrap_or(false))
}

/// Cut `text` at `cap` bytes on a UTF-8 boundary, adding an ellipsis when anything was dropped.
fn cut_with_marker(text: &str, cap: usize) -> (String, bool) {
    if text.len() <= cap {
        return (text.to_owned(), false);
    }
    let marker = '…';
    let marker_bytes = marker.len_utf8();
    let mut end = floor_char_boundary(text, cap.saturating_sub(marker_bytes));
    if end == 0 {
        end = floor_char_boundary(text, cap);
    }
    let mut bounded = String::with_capacity(end + marker_bytes);
    bounded.push_str(&text[..end]);
    bounded.push(marker);
    (bounded, true)
}

fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn classify(command: &str) -> Option<TaskCandidate> {
        classify_tool_call("bash", &json!({ "command": command }))
    }

    #[test]
    fn cli_delegation_recognizes_interactive_and_non_interactive_launches() {
        assert_eq!(
            classify("codex exec 'build it'").unwrap().kind,
            BackgroundTaskKind::CliDelegation
        );
        assert_eq!(
            classify("codex exec 'build it'").unwrap().title,
            "CLI · codex"
        );
        assert_eq!(
            classify("opencode run fix").unwrap().title,
            "CLI · opencode"
        );
        assert_eq!(
            classify("claude -p 'summarize'").unwrap().title,
            "CLI · claude"
        );
        assert_eq!(classify("claude --print hi").unwrap().title, "CLI · claude");
        assert!(
            classify("claude").is_none(),
            "an interactive claude session is not delegated"
        );
        assert_eq!(classify("gemini -p hi").unwrap().title, "CLI · gemini");
        assert_eq!(classify("aider --message hi").unwrap().title, "CLI · aider");
    }

    #[test]
    fn scripts_are_recognized_and_version_probes_are_excluded() {
        assert_eq!(classify("python3 app.py").unwrap().title, "Script · py");
        assert_eq!(
            classify("uv run python app.py").unwrap().title,
            "Script · py"
        );
        assert_eq!(classify("poetry run pytest").unwrap().title, "Script · py");
        assert_eq!(classify("node server.js").unwrap().title, "Script · js");
        assert_eq!(classify("ts-node src/cli.ts").unwrap().title, "Script · js");
        assert_eq!(classify("./scripts/build.sh").unwrap().title, "Script · sh");
        assert_eq!(
            classify("bash ./scripts/build.sh").unwrap().title,
            "Script · sh"
        );
        assert!(classify("python --version").is_none());
        assert!(classify("python3 -V").is_none());
        assert!(classify("node -v").is_none());
        assert!(classify("node --version").is_none());
        assert!(classify("bun -v").is_none());
    }

    #[test]
    fn verification_covers_cargo_package_and_build_gates() {
        assert_eq!(
            classify("cargo test -p braid-core").unwrap().title,
            "Verify · cargo"
        );
        assert_eq!(
            classify("cargo clippy --all-targets").unwrap().title,
            "Verify · cargo"
        );
        assert_eq!(classify("pnpm test").unwrap().title, "Verify · pkg");
        assert!(classify("npm run build").is_none());
        assert_eq!(classify("yarn typecheck").unwrap().title, "Verify · pkg");
        assert_eq!(classify("bun test").unwrap().title, "Verify · pkg");
        assert_eq!(classify("pytest -q").unwrap().title, "Verify · build");
        assert_eq!(classify("go test ./...").unwrap().title, "Verify · build");
        assert_eq!(classify("docker build .").unwrap().title, "Verify · build");
        assert_eq!(classify("make release").unwrap().title, "Verify · build");
    }

    #[test]
    fn shell_wrappers_and_leading_environment_are_stripped() {
        assert_eq!(
            classify("bash -lc 'cd /repo && FOO=bar pytest -q'")
                .unwrap()
                .title,
            "Verify · build"
        );
        assert_eq!(
            classify("FOO=1 BAR='two words' codex exec hi")
                .unwrap()
                .title,
            "CLI · codex"
        );
        assert_eq!(
            classify("cd \"/tmp/a b\" && python3 app.py").unwrap().title,
            "Script · py"
        );
        assert_eq!(
            classify("sh -c 'zsh -c \"node app.js\"'").unwrap().title,
            "Script · js"
        );
    }

    #[test]
    fn non_command_categories_are_never_background_tasks() {
        assert!(classify_tool_call("Task", &json!({ "prompt": "bash -lc 'codex'" })).is_none());
        assert!(classify_tool_call("TodoWrite", &json!({ "todos": [] })).is_none());
        assert!(classify_tool_call("Read", &json!({ "path": "app.py" })).is_none());
        assert!(classify_tool_call("Grep", &json!({ "pattern": "cargo test" })).is_none());
        assert!(classify_tool_call("Skill", &json!({ "skill": "bash" })).is_none());
    }

    #[test]
    fn provider_background_input_only_wins_when_no_specific_rule_matches() {
        let plain = classify_tool_call(
            "bash",
            &json!({ "command": "sleep 600", "run_in_background": true }),
        )
        .unwrap();
        assert_eq!(plain.kind, BackgroundTaskKind::ProviderJob);
        assert_eq!(plain.badge.as_deref(), Some("Background"));
        assert_eq!(plain.title, "sleep 600");

        let specific = classify_tool_call(
            "bash",
            &json!({ "command": "codex exec hi", "background": true }),
        )
        .unwrap();
        assert_eq!(specific.kind, BackgroundTaskKind::CliDelegation);
    }

    #[test]
    fn long_running_candidate_requires_a_command_and_respects_the_threshold() {
        let progress = ToolCallProgress {
            tool_call_id: "tool-1".to_owned(),
            name: "Bash".to_owned(),
            status: ToolCallStatus::Running,
            output_preview: None,
            blob_sha256: None,
            category: Some(ToolCallCategory::Command),
            title: Some("sleep 30".to_owned()),
            input: Some("sleep 30".to_owned()),
            input_truncated: Some(false),
            started_at: Some(1_000),
            finished_at: None,
            exit_code: None,
            metadata: None,
        };
        let candidate = long_running_candidate(&progress).unwrap();
        assert_eq!(candidate.kind, BackgroundTaskKind::LongRunningCommand);
        assert_eq!(candidate.badge.as_deref(), Some("Shell"));
        assert!(!is_long_running(progress.started_at, 5_999));
        assert!(is_long_running(progress.started_at, 6_000));

        let mut other = progress;
        other.category = Some(ToolCallCategory::Subagent);
        assert!(long_running_candidate(&other).is_none());
    }

    #[test]
    fn bounded_text_stays_on_utf8_boundaries_and_reports_truncation() {
        let text = "测".repeat(TITLE_CAP_BYTES);
        let title = bounded_title(&text);
        assert!(title.len() <= TITLE_CAP_BYTES);
        assert!(title.ends_with('…'));
        let (command, cut) = bounded_command(&"x".repeat(INLINE_COMMAND_CAP_BYTES + 10));
        assert!(cut);
        assert!(command.len() <= INLINE_COMMAND_CAP_BYTES);
        let (output, cut) = bounded_output(&"y".repeat(INLINE_OUTPUT_CAP_BYTES + 1));
        assert!(cut);
        assert!(output.len() <= INLINE_OUTPUT_CAP_BYTES);
        assert_eq!(bounded_output("short"), ("short".to_owned(), false));
    }

    #[test]
    fn job_title_prefers_provider_text_and_falls_back_to_the_command() {
        assert_eq!(job_title(Some("  Deploy  "), Some("sleep 1")), "Deploy");
        assert_eq!(
            job_title(None, Some("cd /repo && npm run dev")),
            "npm run dev"
        );
        assert_eq!(job_title(None, None), "Background job");
    }

    fn assert_local_service(command: &str, title: &str) {
        let task = classify(command).unwrap_or_else(|| panic!("{command} must classify"));
        assert_eq!(task.kind, BackgroundTaskKind::LocalService, "{command}");
        assert_eq!(task.title, title, "{command}");
    }

    #[test]
    fn local_services_cover_static_http_servers_and_wrappers() {
        assert_local_service("python3 -m http.server 8080", "Service · http");
        assert_local_service("python -m http.server", "Service · http");
        assert_local_service("python3 -m SimpleHTTPServer 8000", "Service · http");
        assert_local_service("python3 -m aiohttp.web app:init", "Service · http");
        assert_local_service("php -S localhost:8000", "Service · http");
        assert_local_service("ruby -run -e httpd . -p 8000", "Service · http");
        assert_local_service("caddy file-server --root .", "Service · http");
        assert_local_service("caddy run --config Caddyfile", "Service · http");
        assert_local_service("miniserve .", "Service · http");
        assert_local_service("http-server dist", "Service · http");
        assert_local_service("live-server public", "Service · http");
        assert_local_service("serve dist", "Service · http");
        assert_local_service("npx serve dist", "Service · http");
        assert_local_service("npx http-server .", "Service · http");
        assert_local_service("npx live-server .", "Service · http");
        assert_local_service("pnpx serve .", "Service · http");
        assert_local_service("bunx serve .", "Service · http");
    }

    #[test]
    fn local_services_cover_dev_servers_and_exclusions() {
        for command in [
            "pnpm dev",
            "npm start",
            "yarn serve",
            "bun preview",
            "pnpm storybook",
            "pnpm run dev",
            "npm run start",
            "yarn run serve",
            "bun run preview",
            "pnpm run storybook",
            "vite",
            "vite --host 0.0.0.0",
            "pnpm exec vite",
            "npm exec vite",
            "npx vite",
            "next dev",
            "next start",
            "nuxt dev",
            "nuxt preview",
            "astro dev",
            "astro preview",
            "webpack serve",
            "webpack-dev-server",
            "parcel index.html",
            "storybook dev -p 6006",
            "tauri dev",
            "wrangler dev",
            "vercel dev",
            "netlify dev",
            "supabase start",
            "convex dev",
        ] {
            assert_local_service(command, "Service · dev");
        }
        for command in [
            "vite build",
            "vite optimize",
            "vite --version",
            "vite -v",
            "vite --help",
            "parcel build",
            "npm run build",
            "pnpm install",
        ] {
            assert!(
                classify(command).is_none(),
                "{command} must not be a service"
            );
        }
    }

    #[test]
    fn local_services_cover_api_servers_and_priority() {
        for command in [
            "uvicorn app:app --reload",
            "uv run uvicorn app:app",
            "poetry run uvicorn app:app",
            "gunicorn app:app",
            "fastapi dev app.py",
            "fastapi run app.py",
            "flask run",
            "streamlit run app.py",
            "gradio app.py",
            "python3 -m uvicorn app:app",
            "python3 -m gunicorn app:app",
            "python3 -m flask run",
            "python3 -m streamlit run app.py",
            "python3 manage.py runserver",
            "braid serve",
            "opencode serve",
            "cargo run -- serve",
            "cargo run --bin server",
            "cargo run --bin braid-daemon",
            "cargo run --bin app-dev",
            "rails s",
            "rails server",
            "mix phx.server",
            "air",
            "mvn spring-boot:run",
            "gradle bootRun",
            "./gradlew bootRun",
            "dotnet watch",
        ] {
            assert_local_service(command, "Service · api");
        }
        let opencode_run = classify("opencode run fix").unwrap();
        assert_eq!(opencode_run.kind, BackgroundTaskKind::CliDelegation);
        assert_eq!(opencode_run.title, "CLI · opencode");
        let pnpm_test = classify("pnpm test").unwrap();
        assert_eq!(pnpm_test.kind, BackgroundTaskKind::Verification);
        let mvn_test = classify("mvn test").unwrap();
        assert_eq!(mvn_test.kind, BackgroundTaskKind::Verification);
    }

    #[test]
    fn local_services_cover_containers_and_local_infrastructure() {
        for command in [
            "docker compose up",
            "docker compose up -d",
            "docker-compose up",
            "docker run -p 8080:80 nginx",
            "docker run --publish 8080:80 nginx",
            "docker run -d redis",
            "docker run --detach redis",
        ] {
            assert_local_service(command, "Service · container");
        }
        for command in [
            "redis-server",
            "mongod --dbpath /tmp/db",
            "mysqld",
            "postgres -D /tmp/db",
            "pg_ctl start -D /tmp/db",
            "minio server /data",
            "nginx -g 'daemon off;'",
            "ngrok http 3000",
            "cloudflared tunnel run braid",
            "localtunnel --port 3000",
            "lt --port 3000",
        ] {
            assert_local_service(command, "Service · local");
        }
        assert!(classify("docker ps").is_none());
        assert!(classify("docker compose down").is_none());
    }

    #[test]
    fn local_service_wrappers_preserve_commands_and_read_only_probes_stay_quiet() {
        let nohup = classify("nohup python3 -m http.server 8080 &").unwrap();
        assert_eq!(nohup.kind, BackgroundTaskKind::LocalService);
        assert_eq!(nohup.title, "Service · http");
        assert_eq!(
            nohup.command.as_deref(),
            Some("nohup python3 -m http.server 8080 &")
        );
        let setsid = classify("setsid -f pnpm dev").unwrap();
        assert_eq!(setsid.kind, BackgroundTaskKind::LocalService);
        assert_eq!(setsid.title, "Service · dev");
        assert_eq!(setsid.command.as_deref(), Some("setsid -f pnpm dev"));

        for command in [
            "python3 --version",
            "python3 -V",
            "vite --version",
            "vite build",
            "docker ps",
            "pnpm install",
            "ls",
            "http-server --version",
            "npx serve --version",
        ] {
            assert!(classify(command).is_none(), "{command} must not classify");
        }
    }
}
