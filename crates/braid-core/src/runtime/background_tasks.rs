//! Classification and bounded projection of background work as background tasks.
//!
//! A provider only reports tool calls and, sometimes, its own background jobs; whether a call is a
//! delegated CLI, a local service or a command the provider explicitly started in the background
//! is decided here, once, from the shared [`ToolCallCategory`] vocabulary and the structured input.
//! The module never guesses from text outside a command tool, and every persisted string is bounded
//! before it can reach SQLite or the wire.

use braid_protocol::domain::{
    BackgroundTaskClass, BackgroundTaskKind, BackgroundTaskStatus, BackgroundTaskWakePolicy,
    ToolCallCategory, ToolCallStatus,
};
use serde_json::Value;

use crate::json_fields::string_field;
use crate::runtime::tool_activity;
use crate::text::floor_char_boundary;

/// Bytes of tool output kept inline in a background task summary.
pub const INLINE_OUTPUT_CAP_BYTES: usize = 16 * 1024;

/// Bytes of command text kept inline in a background task summary.
pub const INLINE_COMMAND_CAP_BYTES: usize = 8 * 1024;

/// Longest derived title, including its truncation marker.
pub const TITLE_CAP_BYTES: usize = 120;

/// Shortest interval between two streamed output updates of the same task.
pub const STREAM_UPDATE_THROTTLE_MS: i64 = 400;

/// How long a provider-reported background job must run before it enters the task list.
pub const PROVIDER_JOB_ADMISSION_MS: i64 = 5_000;

/// What one provider-reported background job update does to the persisted task projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderJobAdmission {
    /// A task row already exists and is updated directly.
    UpdateExisting,
    /// No row exists yet and the job is still running; keep it as a memory candidate.
    KeepPending,
    /// No row exists yet and the terminal outcome is persisted now.
    PersistTerminal,
    /// No row exists yet and the short successful or cancelled outcome is dropped.
    Drop,
}

/// Decide how one provider-reported background job update is admitted.
///
/// An existing row (a tool-derived task or an already admitted job) is always updated directly
/// and never subject to the admission delay. A running job without a row stays pending until the
/// promotion timer fires. A terminal outcome before admission is kept when it failed or when the
/// job already lived at least [`PROVIDER_JOB_ADMISSION_MS`]; a short completion or cancellation
/// leaves no row behind.
pub fn provider_job_admission(
    existed: bool,
    elapsed_ms: i64,
    status: BackgroundTaskStatus,
) -> ProviderJobAdmission {
    if existed {
        return ProviderJobAdmission::UpdateExisting;
    }
    match status {
        BackgroundTaskStatus::Running => ProviderJobAdmission::KeepPending,
        BackgroundTaskStatus::Failed | BackgroundTaskStatus::Unknown => {
            ProviderJobAdmission::PersistTerminal
        }
        BackgroundTaskStatus::Completed | BackgroundTaskStatus::Cancelled => {
            if elapsed_ms >= PROVIDER_JOB_ADMISSION_MS {
                ProviderJobAdmission::PersistTerminal
            } else {
                ProviderJobAdmission::Drop
            }
        }
    }
}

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
    /// How the tracked work relates to the work that spawned it.
    pub class: BackgroundTaskClass,
    /// Which cross-turn wake this task may trigger.
    pub wake_policy: BackgroundTaskWakePolicy,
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
    classify_facts(&facts)
}

/// Classify a shell command as if the provider started it in the background.
///
/// Service commands keep their [`BackgroundTaskClass::Service`] classification; every other
/// non-empty command becomes a plain [`BackgroundTaskKind::ProviderJob`] candidate.
pub fn classify_command_text(command: &str, cwd: Option<&str>) -> Option<TaskCandidate> {
    let facts = CommandFacts {
        command: command.to_owned(),
        cwd: cwd.map(str::to_owned),
        run_in_background: true,
    };
    classify_facts(&facts)
}

/// Whether one shell command launches a local service.
pub fn command_is_service(command: &str) -> bool {
    classify_command_text(command, None)
        .is_some_and(|candidate| candidate.class == BackgroundTaskClass::Service)
}

/// Whether shell text detaches a child process with `&`, `nohup ... &` or a wrapper script.
///
/// The host relies on this for foreground shell calls that start local services with shell
/// backgrounding syntax, which have no provider `run_in_background` field.
pub fn command_is_shell_backgrounded(command: &str) -> bool {
    command_is_shell_backgrounded_at(command, 0)
}

fn command_is_shell_backgrounded_at(command: &str, depth: usize) -> bool {
    if depth >= 4 {
        return shell_words(command)
            .iter()
            .any(|word| is_background_operator(word));
    }
    let mut remaining = command.trim().to_owned();
    while let Some(rest) = leading_cd_remainder(&remaining) {
        remaining = rest;
    }
    let words = strip_leading_env(shell_words(&remaining));
    if words.iter().any(|word| is_background_operator(word)) {
        return true;
    }
    let Some(first) = words.first() else {
        return false;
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
            return command_is_shell_backgrounded_at(&script, depth + 1);
        }
    }
    false
}

fn is_background_operator(word: &str) -> bool {
    if matches!(word, "&&" | "&>" | ">&" | "&>>") {
        return false;
    }
    word == "&"
        || (word.len() > 1 && word.ends_with('&') && !word.ends_with("&&") && !word.ends_with(">&"))
}

/// Recognize a script-based local server launched through shell backgrounding, such as
/// `nohup node /tmp/fixture.mjs &` or `python3 app.py &`.
fn script_service(executable: &str, args: &[String]) -> Option<&'static str> {
    let script = args.iter().find(|arg| {
        !arg.starts_with('-') && !matches!(arg.as_str(), ">" | ">>" | "<" | "2>" | "2>>")
    })?;
    let extension = std::path::Path::new(script)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)?;
    match executable {
        "node" | "bun" | "deno" | "tsx" | "ts-node"
            if matches!(
                extension.as_str(),
                "js" | "mjs" | "cjs" | "ts" | "mts" | "cts"
            ) =>
        {
            Some("Service · node")
        }
        "python" | "python3" if extension == "py" => Some("Service · python"),
        "ruby" if extension == "rb" => Some("Service · ruby"),
        _ => None,
    }
}

/// Wake policy of a task derived from its command text.
pub fn wake_policy_for_command(command: Option<&str>) -> BackgroundTaskWakePolicy {
    match command {
        Some(command) if command_is_service(command) => BackgroundTaskWakePolicy::NotifyOnly,
        _ => BackgroundTaskWakePolicy::OnCompletion,
    }
}

fn classify_facts(facts: &CommandFacts) -> Option<TaskCandidate> {
    let core = core_words(&facts.command);
    let first_word = core.first()?;
    let executable = executable_name(first_word);
    let shell_backgrounded = command_is_shell_backgrounded(&facts.command);
    match specific_class(first_word, &executable, &core[1..]) {
        Some((kind, title)) => Some(task_candidate(kind, title, None, facts)),
        None if shell_backgrounded => {
            if let Some(title) = script_service(&executable, &core[1..]) {
                Some(task_candidate(
                    BackgroundTaskKind::LocalService,
                    title,
                    None,
                    facts,
                ))
            } else {
                Some(task_candidate(
                    BackgroundTaskKind::ProviderJob,
                    &shell_title(&executable),
                    Some("Background"),
                    facts,
                ))
            }
        }
        None if facts.run_in_background => Some(task_candidate(
            BackgroundTaskKind::ProviderJob,
            &shell_title(&executable),
            Some("Background"),
            facts,
        )),
        None => None,
    }
}

/// Extract the first local service URL (`http://localhost:<port>`, `http://127.0.0.1:<port>` or
/// `http://0.0.0.0:<port>`) from provider output, trimming surrounding punctuation.
pub fn service_url_from_output(text: &str) -> Option<String> {
    for (index, _) in text.match_indices("http://") {
        let Some(token) = service_url_token(&text[index..]) else {
            continue;
        };
        if is_local_service_url(token) {
            return Some(token.to_owned());
        }
    }
    None
}

fn service_url_token(tail: &str) -> Option<&str> {
    let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
    let token = tail[..end].trim_end_matches(|character: char| {
        matches!(
            character,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>' | '"' | '\'' | '`'
        )
    });
    (!token.is_empty()).then_some(token)
}

fn is_local_service_url(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("http://") else {
        return false;
    };
    let Some((host, after_host)) = rest.split_once(':') else {
        return false;
    };
    if !matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0") {
        return false;
    }
    let port_end = after_host
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(after_host.len());
    if port_end == 0 {
        return false;
    }
    let remainder = &after_host[port_end..];
    remainder.is_empty()
        || remainder.starts_with('/')
        || remainder.starts_with('?')
        || remainder.starts_with('#')
}

/// Semantic title of an explicitly backgrounded plain command, named by its executable.
fn shell_title(executable: &str) -> String {
    if executable.is_empty() {
        "Shell".to_owned()
    } else {
        format!("Shell · {executable}")
    }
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
    ) || command_is_shell_backgrounded(&command);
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
    let (class, wake_policy) = match kind {
        BackgroundTaskKind::LocalService => (
            BackgroundTaskClass::Service,
            BackgroundTaskWakePolicy::NotifyOnly,
        ),
        _ => (
            BackgroundTaskClass::Task,
            BackgroundTaskWakePolicy::OnCompletion,
        ),
    };
    TaskCandidate {
        kind,
        badge: badge.map(str::to_owned),
        title: bounded_title(title),
        command: Some(bounded_command(&facts.command).0),
        cwd: facts.cwd.clone(),
        class,
        wake_policy,
    }
}

/// The specific family a core command belongs to, or `None` when no specific rule applies.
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
    None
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

fn has_flag(args: &[String], flags: &[&str]) -> bool {
    args.iter().any(|arg| flags.contains(&arg.as_str()))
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
    if let Some(index) = words.iter().position(|word| is_background_operator(word)) {
        let detached_word = words[index].clone();
        words.truncate(index);
        if detached_word.len() > 1 {
            let prefix = detached_word.trim_end_matches('&');
            if !prefix.is_empty() {
                words.push(prefix.to_owned());
            }
        }
    }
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
    fn synchronous_commands_scripts_and_verification_create_no_task() {
        for command in [
            "cargo test -p braid-core",
            "cargo clippy --all-targets",
            "cargo build",
            "pnpm test",
            "pnpm build",
            "yarn typecheck",
            "bun test",
            "pytest -q",
            "go test ./...",
            "docker build .",
            "make release",
            "python3 app.py",
            "node server.js",
            "ts-node src/cli.ts",
            "bash ./scripts/build.sh",
            "./scripts/build.sh",
            "uv run python app.py",
            "poetry run pytest",
            "git commit -m x",
            "git push",
            "sed -i s/a/b/ file",
            "grep foo",
            "npm install",
            "python --version",
            "python3 -V",
            "node -v",
            "node --version",
            "bun -v",
        ] {
            assert!(classify(command).is_none(), "{command} must not classify");
        }
    }

    #[test]
    fn shell_wrappers_and_leading_environment_are_stripped() {
        assert_eq!(
            classify("bash -lc 'cd /repo && FOO=bar pnpm dev'")
                .unwrap()
                .title,
            "Service · dev"
        );
        assert_eq!(
            classify("FOO=1 BAR='two words' codex exec hi")
                .unwrap()
                .title,
            "CLI · codex"
        );
        assert!(classify("cd \"/tmp/a b\" && python3 app.py").is_none());
        assert!(classify("sh -c 'zsh -c \"node app.js\"'").is_none());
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
        assert_eq!(plain.title, "Shell · sleep");
        assert_eq!(plain.command.as_deref(), Some("sleep 600"));

        let python = classify_tool_call(
            "bash",
            &json!({ "command": "python3 app.py", "run_in_background": true }),
        )
        .unwrap();
        assert_eq!(python.kind, BackgroundTaskKind::ProviderJob);
        assert_eq!(python.badge.as_deref(), Some("Background"));
        assert_eq!(python.title, "Shell · python3");
        assert_eq!(python.command.as_deref(), Some("python3 app.py"));

        let specific = classify_tool_call(
            "bash",
            &json!({ "command": "codex exec hi", "background": true }),
        )
        .unwrap();
        assert_eq!(specific.kind, BackgroundTaskKind::CliDelegation);
    }

    #[test]
    fn shell_title_falls_back_without_an_executable() {
        assert_eq!(shell_title(""), "Shell");
        assert_eq!(shell_title("sleep"), "Shell · sleep");
    }

    #[test]
    fn candidates_carry_class_and_wake_policy() {
        let service = classify("pnpm dev").unwrap();
        assert_eq!(service.class, BackgroundTaskClass::Service);
        assert_eq!(service.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);

        let cli = classify("codex exec 'build it'").unwrap();
        assert_eq!(cli.class, BackgroundTaskClass::Task);
        assert_eq!(cli.wake_policy, BackgroundTaskWakePolicy::OnCompletion);

        let background = classify_tool_call(
            "bash",
            &json!({ "command": "sleep 600", "run_in_background": true }),
        )
        .unwrap();
        assert_eq!(background.class, BackgroundTaskClass::Task);
        assert_eq!(
            background.wake_policy,
            BackgroundTaskWakePolicy::OnCompletion
        );
    }

    #[test]
    fn command_helpers_distinguish_services_from_plain_commands() {
        for command in ["npm run dev", "pnpm dev", "python3 -m http.server 8080"] {
            assert!(command_is_service(command), "{command}");
            assert_eq!(
                wake_policy_for_command(Some(command)),
                BackgroundTaskWakePolicy::NotifyOnly
            );
        }
        for command in ["pnpm verify", "npm run build"] {
            assert!(!command_is_service(command), "{command}");
            assert_eq!(
                wake_policy_for_command(Some(command)),
                BackgroundTaskWakePolicy::OnCompletion
            );
        }
        assert_eq!(
            wake_policy_for_command(None),
            BackgroundTaskWakePolicy::OnCompletion
        );
        let candidate = classify_command_text("pnpm verify", Some("/repo")).unwrap();
        assert_eq!(candidate.kind, BackgroundTaskKind::ProviderJob);
        assert_eq!(candidate.class, BackgroundTaskClass::Task);
        assert_eq!(candidate.cwd.as_deref(), Some("/repo"));
    }

    #[test]
    fn service_url_from_output_extracts_first_local_url_and_trims_punctuation() {
        assert_eq!(
            service_url_from_output("Local: http://localhost:5173/").as_deref(),
            Some("http://localhost:5173/")
        );
        assert_eq!(
            service_url_from_output("ready at (http://127.0.0.1:3000).").as_deref(),
            Some("http://127.0.0.1:3000")
        );
        assert_eq!(
            service_url_from_output("http://example.com:80 then http://0.0.0.0:8080/path")
                .as_deref(),
            Some("http://0.0.0.0:8080/path")
        );
        assert_eq!(
            service_url_from_output("Network: <http://localhost:8080/>").as_deref(),
            Some("http://localhost:8080/")
        );
        for text in [
            "no url here",
            "https://localhost:5173/",
            "http://example.com:8080",
            "http://localhost",
            "http://localhost:abc",
        ] {
            assert_eq!(service_url_from_output(text), None, "{text}");
        }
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
    fn provider_job_admission_gates_only_new_short_terminal_jobs() {
        assert_eq!(
            provider_job_admission(true, 0, BackgroundTaskStatus::Completed),
            ProviderJobAdmission::UpdateExisting
        );
        assert_eq!(
            provider_job_admission(true, 0, BackgroundTaskStatus::Running),
            ProviderJobAdmission::UpdateExisting
        );
        assert_eq!(
            provider_job_admission(false, 0, BackgroundTaskStatus::Running),
            ProviderJobAdmission::KeepPending
        );
        assert_eq!(
            provider_job_admission(false, 4_999, BackgroundTaskStatus::Completed),
            ProviderJobAdmission::Drop
        );
        assert_eq!(
            provider_job_admission(false, 4_999, BackgroundTaskStatus::Cancelled),
            ProviderJobAdmission::Drop
        );
        assert_eq!(
            provider_job_admission(false, 0, BackgroundTaskStatus::Failed),
            ProviderJobAdmission::PersistTerminal
        );
        assert_eq!(
            provider_job_admission(false, 4_999, BackgroundTaskStatus::Failed),
            ProviderJobAdmission::PersistTerminal
        );
        assert_eq!(
            provider_job_admission(false, 5_000, BackgroundTaskStatus::Completed),
            ProviderJobAdmission::PersistTerminal
        );
        assert_eq!(
            provider_job_admission(false, 5_000, BackgroundTaskStatus::Cancelled),
            ProviderJobAdmission::PersistTerminal
        );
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
        assert!(classify("pnpm test").is_none());
        assert!(classify("mvn test").is_none());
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
    fn shell_backgrounded_temporary_services_are_tracked() {
        let fixture = classify(
            "nohup node /tmp/fixture.mjs > /tmp/fixture.log 2>&1 & sleep 1; cat /tmp/ports.json",
        )
        .expect("detached node service must classify");
        assert_eq!(fixture.kind, BackgroundTaskKind::LocalService);
        assert_eq!(fixture.class, BackgroundTaskClass::Service);
        assert_eq!(fixture.title, "Service · node");
        assert_eq!(
            fixture.command.as_deref(),
            Some(
                "nohup node /tmp/fixture.mjs > /tmp/fixture.log 2>&1 & sleep 1; cat /tmp/ports.json"
            )
        );
        let python = classify("python3 app.py >/dev/null 2>&1 &").expect("detached python service");
        assert_eq!(python.kind, BackgroundTaskKind::LocalService);
        assert_eq!(python.title, "Service · python");
        let wrapped = classify("bash -lc 'cd /tmp && nohup node fixture.mjs &'")
            .expect("nested detached node service");
        assert_eq!(wrapped.kind, BackgroundTaskKind::LocalService);
        assert_eq!(wrapped.title, "Service · node");
        let attached = classify("nohup sleep 600 &").expect("detached non-service command");
        assert_eq!(attached.kind, BackgroundTaskKind::ProviderJob);
        assert_eq!(attached.badge.as_deref(), Some("Background"));
        assert_eq!(attached.title, "Shell · sleep");
        assert!(classify("node fixture.mjs").is_none());
        assert!(classify("node fixture.mjs > /tmp/log 2>&1").is_none());
        assert!(classify("node fixture.mjs && echo done").is_none());
        assert!(classify("bash -lc 'node fixture.mjs && echo done'").is_none());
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
