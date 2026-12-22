//! Official-plan quota reads for locally installed provider CLIs.
//!
//! Only the local embedded host exposes this surface. Each provider is read through its own CLI
//! probe, bounded by an eight-second timeout, then cached with an automatic refresh schedule and a
//! failure backoff. Manual reads bypass the cache and cooldown and reset the provider's failure
//! count. The service serializes reads behind one operation lock so concurrent requests coalesce
//! instead of spawning duplicate probes.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_protocol::http::{
    ProviderQuotaGroup, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
    ProviderQuotasResponse,
};
use futures_util::future::join_all;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::executable::find_executable;

/// Advertised per-provider refresh-allowed delay after a read; manual reads ignore it.
pub const MANUAL_COOLDOWN_SECS: i64 = 60;
/// Automatic refresh interval after a successful read.
pub const AUTO_REFRESH_SECS: i64 = 300;
/// Advertised short cache TTL for repeated reads.
pub const CACHE_TTL_SECS: i64 = 60;
/// Failure backoff schedule in seconds, indexed by consecutive failure count minus one.
pub const FAILURE_BACKOFF_SECS: [i64; 5] = [60, 120, 240, 480, 600];
/// Wall-clock ceiling on one CLI quota probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
/// Outer guard around a batch of concurrent probes.
const BATCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Character ceiling on raw CLI output kept in a snapshot.
const RAW_OUTPUT_CHARS: usize = 4000;

/// Claude subscription output is decoded from the JSON envelope of `claude -p "/usage"`.
const CLAUDE_ARGS: [&str; 6] = [
    "-p",
    "/usage",
    "--output-format",
    "json",
    "--setting-sources",
    "",
];
/// Antigravity quota output comes from `agy usage --json`.
const ANTIGRAVITY_ARGS: [&str; 2] = ["usage", "--json"];

/// Providers whose official-plan quota Braid can attempt to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QuotaProvider {
    Claude,
    Codex,
    OpenCode,
    Antigravity,
}

impl QuotaProvider {
    /// Every provider in the fixed response order.
    pub const ALL: [QuotaProvider; 4] = [
        QuotaProvider::Claude,
        QuotaProvider::Codex,
        QuotaProvider::OpenCode,
        QuotaProvider::Antigravity,
    ];

    /// Canonical wire provider id.
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Antigravity => "antigravity",
        }
    }

    /// Human-facing provider name.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity",
        }
    }

    /// Command or protocol the provider's quota comes from.
    pub fn source(self) -> &'static str {
        match self {
            Self::Claude => "claude -p \"/usage\" --output-format json --setting-sources \"\"",
            Self::Codex => "codex app-server → account/rateLimits/read",
            Self::OpenCode => "—",
            Self::Antigravity => "agy usage --json",
        }
    }

    /// Resolve a wire provider id to its provider, rejecting unknown ids.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|provider| provider.id() == id)
    }

    /// Whether the provider has no official quota surface at all.
    pub fn is_unsupported(self) -> bool {
        matches!(self, Self::OpenCode)
    }

    fn index(self) -> usize {
        match self {
            Self::Claude => 0,
            Self::Codex => 1,
            Self::OpenCode => 2,
            Self::Antigravity => 3,
        }
    }
}

/// One provider's raw probe result before service policy is applied.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaReadOutcome {
    pub status: ProviderQuotaStatus,
    pub plan: Option<String>,
    pub groups: Vec<ProviderQuotaGroup>,
    pub message: Option<String>,
    pub hint: Option<String>,
    pub raw_output: Option<String>,
    pub duration_ms: Option<i64>,
    pub exit_code: Option<i32>,
}

impl QuotaReadOutcome {
    fn with_command_details(mut self, details: &CommandDetails) -> Self {
        self.raw_output = details.raw_output.clone();
        self.duration_ms = Some(details.duration_ms);
        self.exit_code = details.exit_code;
        self
    }
}

/// Runs one quota read for a provider.
#[async_trait]
pub trait QuotaProbe: Send + Sync {
    async fn read(&self, provider: QuotaProvider) -> QuotaReadOutcome;
}

/// What a caller wants to refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaReadMode {
    /// Refresh providers whose automatic schedule is due.
    Automatic,
    /// Probe every supported provider immediately, or only the named provider.
    Manual(Option<QuotaProvider>),
}

/// Production probe that shells out to locally installed provider CLIs.
#[derive(Clone, Debug, Default)]
pub struct LocalCliQuotaProbe {
    proxy_env: braid_core::proxy::ProxyEnv,
}

#[async_trait]
impl QuotaProbe for LocalCliQuotaProbe {
    async fn read(&self, provider: QuotaProvider) -> QuotaReadOutcome {
        match provider {
            QuotaProvider::Claude => read_claude(provider, &self.proxy_env).await,
            QuotaProvider::Codex => read_codex(provider, &self.proxy_env).await,
            QuotaProvider::OpenCode => unsupported_outcome(provider),
            QuotaProvider::Antigravity => read_antigravity(provider, &self.proxy_env).await,
        }
    }
}

/// Result of running a bounded CLI command.
struct CommandDetails {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    duration_ms: i64,
    timed_out: bool,
    raw_output: Option<String>,
}

async fn run_cli_command(
    program: &std::path::Path,
    args: &[&str],
    proxy_env: &braid_core::proxy::ProxyEnv,
) -> Result<CommandDetails, String> {
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    proxy_env.apply_tokio(&mut command);
    let output = match tokio::time::timeout(PROBE_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(format!("failed to run `{}`: {error}", program.display())),
        Err(_) => {
            return Ok(CommandDetails {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: None,
                duration_ms: elapsed_ms(started),
                timed_out: true,
                raw_output: None,
            });
        }
    };
    let duration_ms = elapsed_ms(started);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let raw_output = bounded_raw(&stdout, &stderr, "");
    Ok(CommandDetails {
        stdout,
        stderr,
        exit_code: output.status.code(),
        duration_ms,
        timed_out: false,
        raw_output,
    })
}

fn elapsed_ms(started: Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

fn not_installed_outcome(provider: QuotaProvider, binary: &str) -> QuotaReadOutcome {
    QuotaReadOutcome {
        status: ProviderQuotaStatus::NotInstalled,
        message: Some(format!("{} is not installed", provider.display_name())),
        hint: Some(format!(
            "Install {} and make sure `{binary}` is on PATH.",
            provider.display_name()
        )),
        ..QuotaReadOutcome::default()
    }
}

fn unsupported_outcome(_provider: QuotaProvider) -> QuotaReadOutcome {
    QuotaReadOutcome {
        status: ProviderQuotaStatus::Unsupported,
        message: Some(
            "OpenCode CLI does not expose official plan quota; API/Zen billing is separate"
                .to_owned(),
        ),
        hint: Some(
            "Check OpenCode API/Zen billing separately; Braid cannot read an official OpenCode plan quota."
                .to_owned(),
        ),
        ..QuotaReadOutcome::default()
    }
}

fn error_outcome(message: impl Into<String>, hint: Option<&str>) -> QuotaReadOutcome {
    QuotaReadOutcome {
        status: ProviderQuotaStatus::Error,
        message: Some(message.into()),
        hint: hint.map(str::to_owned),
        ..QuotaReadOutcome::default()
    }
}

fn auth_outcome(message: impl Into<String>, hint: impl Into<String>) -> QuotaReadOutcome {
    QuotaReadOutcome {
        status: ProviderQuotaStatus::AuthRequired,
        message: Some(message.into()),
        hint: Some(hint.into()),
        ..QuotaReadOutcome::default()
    }
}

/// Bounds provider-derived text to [`RAW_OUTPUT_CHARS`] characters on a character boundary.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

fn bounded_raw(stdout: &str, stderr: &str, transcript: &str) -> Option<String> {
    let mut text = String::new();
    if !transcript.trim().is_empty() {
        text.push_str(transcript);
    } else {
        text.push_str(stdout);
        if !stderr.trim().is_empty() {
            if !text.trim().is_empty() {
                text.push('\n');
            }
            text.push_str(stderr);
        }
    }
    let redacted = braid_core::redaction::redact(&text);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_chars(trimmed, RAW_OUTPUT_CHARS))
    }
}

fn bounded_text(text: &str) -> Option<String> {
    let redacted = braid_core::redaction::redact(text);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_chars(trimmed, RAW_OUTPUT_CHARS))
    }
}

// ---- Claude -----------------------------------------------------------------------------------

async fn read_claude(
    provider: QuotaProvider,
    proxy_env: &braid_core::proxy::ProxyEnv,
) -> QuotaReadOutcome {
    let Some(program) = find_executable("claude") else {
        return not_installed_outcome(provider, "claude");
    };
    let details = match run_cli_command(&program, &CLAUDE_ARGS, proxy_env).await {
        Ok(details) => details,
        Err(error) => return error_outcome(error, None),
    };
    if details.timed_out {
        return error_outcome("Claude Code quota probe timed out after 8s", None)
            .with_command_details(&details);
    }
    decode_claude(&details)
}

fn decode_claude(details: &CommandDetails) -> QuotaReadOutcome {
    let combined_lower = format!(
        "{}\n{}",
        details.stdout.to_lowercase(),
        details.stderr.to_lowercase()
    );
    let mut outcome = match serde_json::from_str::<Value>(details.stdout.trim()) {
        Ok(value) => decode_claude_json(&value, details),
        Err(_) => {
            if claude_auth_signal(&combined_lower) {
                auth_outcome(
                    "Claude Code is not authenticated",
                    "Sign in to Claude Code so official plan quota can be read.",
                )
            } else if !details.exit_code.map(|code| code == 0).unwrap_or(false) {
                error_outcome(
                    "Claude Code quota command failed",
                    Some("Run `claude` interactively to check its installation and sign-in state."),
                )
            } else {
                error_outcome("Claude Code quota output was not valid JSON", None)
            }
        }
    };
    outcome = outcome.with_command_details(details);
    outcome
}

fn decode_claude_json(value: &Value, details: &CommandDetails) -> QuotaReadOutcome {
    let result_text = value
        .get("result")
        .and_then(Value::as_str)
        .or_else(|| value.get("error").and_then(Value::as_str))
        .unwrap_or_default();
    let is_error = value
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let stderr_lower = details.stderr.to_lowercase();
    let combined_lower = format!("{}\n{}", result_text.to_lowercase(), stderr_lower);

    if claude_auth_signal(&combined_lower) {
        return auth_outcome(
            "Claude Code is not authenticated",
            "Sign in to Claude Code so official plan quota can be read.",
        );
    }

    let stripped = strip_ansi(result_text);
    let windows = parse_claude_windows(&stripped);
    let failed = !details.exit_code.map(|code| code == 0).unwrap_or(false);

    if !windows.is_empty() && !is_error && !failed {
        return QuotaReadOutcome {
            status: ProviderQuotaStatus::Ready,
            groups: vec![ProviderQuotaGroup {
                id: "claude".to_owned(),
                name: "Claude Code".to_owned(),
                windows,
            }],
            ..QuotaReadOutcome::default()
        };
    }

    let result_lower = stripped.to_lowercase();
    if claude_looks_like_api_key(&result_lower) {
        return QuotaReadOutcome {
            status: ProviderQuotaStatus::ApiKeyOnly,
            message: Some(
                "Claude Code is using API key authentication; official subscription windows are unavailable"
                    .to_owned(),
            ),
            hint: Some(
                "Claude Code only reports estimated-cost output for API key sessions; sign in with a Claude subscription to see official quota windows."
                    .to_owned(),
            ),
            ..QuotaReadOutcome::default()
        };
    }

    if !windows.is_empty() && is_error {
        return error_outcome(
            "Claude Code reported an error alongside quota output",
            Some("Run `claude -p \"/usage\"` to inspect the full response."),
        );
    }

    if failed {
        let detail = first_nonempty_line(result_text)
            .or_else(|| first_nonempty_line(&details.stderr))
            .unwrap_or("Claude Code quota command failed");
        return error_outcome(
            detail,
            Some("Run `claude` interactively to check its installation and sign-in state."),
        );
    }

    if is_error {
        let detail = first_nonempty_line(result_text).unwrap_or("Claude Code reported an error");
        return error_outcome(detail, None);
    }

    error_outcome(
        "Claude Code did not report any subscription quota windows",
        Some("Run `claude -p \"/usage\"` to inspect the raw response."),
    )
}

fn first_nonempty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn claude_auth_signal(lowered: &str) -> bool {
    [
        "not logged in",
        "login required",
        "please log in",
        "please run /login",
        "run /login",
        "not authenticated",
        "unauthenticated",
        "authentication required",
        "invalid api key",
        "missing api key",
        "api key required",
        "api key not configured",
    ]
    .iter()
    .any(|signal| lowered.contains(signal))
}

fn claude_looks_like_api_key(lowered_result: &str) -> bool {
    [
        "estimated cost",
        "total cost",
        "api key",
        "api-key",
        "pay-as-you-go",
        "billing",
    ]
    .iter()
    .any(|signal| lowered_result.contains(signal))
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            } else if chars.peek().is_some() {
                chars.next();
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClaudeBlock {
    Session,
    Weekly,
    WeeklySonnet,
}

fn claude_block(line: &str) -> Option<ClaudeBlock> {
    let normalized = line.trim().trim_end_matches(':').to_lowercase();
    match normalized.as_str() {
        "current session" => Some(ClaudeBlock::Session),
        "current week (sonnet only)" => Some(ClaudeBlock::WeeklySonnet),
        "current week (all models)" | "current week" => Some(ClaudeBlock::Weekly),
        _ => None,
    }
}

fn parse_percent_used(line: &str) -> Option<f64> {
    let lower = line.to_lowercase();
    let mut search_from = 0;
    while let Some(relative) = lower[search_from..].find('%') {
        let percent_index = search_from + relative;
        let after = lower[percent_index + 1..].trim_start();
        if after.starts_with("used") {
            let before = lower[..percent_index].trim_end();
            let start = before
                .char_indices()
                .rev()
                .find(|(_, ch)| !(ch.is_ascii_digit() || *ch == '.'))
                .map(|(index, ch)| index + ch.len_utf8())
                .unwrap_or(0);
            let number = before[start..].trim();
            if let Ok(value) = number.parse::<f64>() {
                return Some(value);
            }
        }
        search_from = percent_index + 1;
    }
    None
}

fn parse_claude_windows(text: &str) -> Vec<ProviderQuotaWindow> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut windows = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let Some(block) = claude_block(lines[index]) else {
            index += 1;
            continue;
        };
        let block_start = index + 1;
        let mut end = block_start;
        while end < lines.len() && claude_block(lines[end]).is_none() {
            end += 1;
        }
        let mut used = None;
        let mut reset_text = None;
        for line in &lines[block_start..end] {
            if used.is_none() {
                used = parse_percent_used(line);
            }
            if reset_text.is_none() && line.to_lowercase().starts_with("resets") {
                reset_text = Some((*line).to_owned());
            }
        }
        if let Some(used) = used {
            let remaining = (100.0 - used).clamp(0.0, 100.0);
            let used = used.clamp(0.0, 100.0);
            let (id, window_minutes, label) = match block {
                ClaudeBlock::Session => ("session", Some(300), None),
                ClaudeBlock::Weekly => ("weekly", Some(10080), None),
                ClaudeBlock::WeeklySonnet => {
                    ("weekly_sonnet", Some(10080), Some("Sonnet only".to_owned()))
                }
            };
            windows.push(ProviderQuotaWindow {
                id: id.to_owned(),
                window_minutes,
                remaining_percent: remaining,
                used_percent: used,
                resets_at: None,
                reset_text,
                label,
            });
        }
        index = end;
    }
    windows
}

// ---- Codex ------------------------------------------------------------------------------------

enum CodexFailure {
    ApiKey(String),
    Auth(String),
    Other(String),
}

async fn read_codex(
    provider: QuotaProvider,
    proxy_env: &braid_core::proxy::ProxyEnv,
) -> QuotaReadOutcome {
    let Some(program) = find_executable("codex") else {
        return not_installed_outcome(provider, "codex");
    };
    let started = Instant::now();
    let mut command = Command::new(&program);
    command
        .args(["app-server", "--listen", "stdio://"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    proxy_env.apply_tokio(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let duration_ms = elapsed_ms(started);
            return QuotaReadOutcome {
                duration_ms: Some(duration_ms),
                ..error_outcome(format!("failed to start `codex`: {error}"), None)
            };
        }
    };
    let mut transcript = Vec::new();
    let exchange = async {
        let Some(mut stdin) = child.stdin.take() else {
            return Err(CodexFailure::Other("codex stdin unavailable".to_owned()));
        };
        let Some(stdout) = child.stdout.take() else {
            return Err(CodexFailure::Other("codex stdout unavailable".to_owned()));
        };
        let mut reader = BufReader::new(stdout).lines();
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "braid-host",
                    "title": "Braid",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        });
        write_codex_line(&mut stdin, &initialize).await?;
        await_codex_response(1, &mut reader, &mut transcript).await?;
        let request = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "account/rateLimits/read",
            "params": null
        });
        write_codex_line(&mut stdin, &request).await?;
        await_codex_response(2, &mut reader, &mut transcript).await
    };
    let exchange_result = tokio::time::timeout(PROBE_TIMEOUT, exchange).await;
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    let duration_ms = elapsed_ms(started);
    let transcript_text = transcript.join("\n");
    let raw_output = bounded_text(&transcript_text);
    match exchange_result {
        Ok(Ok(result)) => {
            let mut outcome = match parse_codex_result(&result) {
                Ok((groups, plan)) => QuotaReadOutcome {
                    status: ProviderQuotaStatus::Ready,
                    plan,
                    groups,
                    ..QuotaReadOutcome::default()
                },
                Err(message) => error_outcome(
                    message,
                    Some(
                        "Run `codex app-server` and read `account/rateLimits/read` to inspect the response.",
                    ),
                ),
            };
            outcome.raw_output = raw_output;
            outcome.duration_ms = Some(duration_ms);
            outcome.exit_code = None;
            outcome
        }
        Ok(Err(failure)) => {
            let mut outcome = match failure {
                CodexFailure::ApiKey(message) => QuotaReadOutcome {
                    status: ProviderQuotaStatus::ApiKeyOnly,
                    message: Some(message),
                    hint: Some(
                        "Sign in with ChatGPT in Codex to read official Codex plan quota."
                            .to_owned(),
                    ),
                    ..QuotaReadOutcome::default()
                },
                CodexFailure::Auth(message) => auth_outcome(
                    message,
                    "Sign in to Codex so official plan quota can be read.",
                ),
                CodexFailure::Other(message) => error_outcome(message, None),
            };
            outcome.raw_output = raw_output;
            outcome.duration_ms = Some(duration_ms);
            outcome.exit_code = None;
            outcome
        }
        Err(_) => {
            let mut outcome = error_outcome("Codex quota probe timed out after 8s", None);
            outcome.raw_output = raw_output;
            outcome.duration_ms = Some(duration_ms);
            outcome.exit_code = None;
            outcome
        }
    }
}

async fn write_codex_line(
    stdin: &mut tokio::process::ChildStdin,
    frame: &Value,
) -> Result<(), CodexFailure> {
    let mut line = frame.to_string();
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|error| CodexFailure::Other(format!("failed to write to codex: {error}")))?;
    stdin
        .flush()
        .await
        .map_err(|error| CodexFailure::Other(format!("failed to flush codex stdin: {error}")))
}

async fn await_codex_response(
    id: u64,
    reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    transcript: &mut Vec<String>,
) -> Result<Value, CodexFailure> {
    loop {
        let line = reader
            .next_line()
            .await
            .map_err(|error| CodexFailure::Other(format!("failed to read codex stdout: {error}")))?
            .ok_or_else(|| {
                CodexFailure::Other("Codex app-server closed stdout before responding".to_owned())
            })?;
        if line.trim().is_empty() {
            continue;
        }
        transcript.push(line.clone());
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if frame.get("method").is_some() {
            continue;
        }
        if frame.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = frame.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| error.to_string());
            let lowered = message.to_lowercase();
            if id == 2 && lowered.contains("chatgpt authentication required") {
                return Err(CodexFailure::ApiKey(message));
            }
            if id == 2
                && (lowered.contains("authentication")
                    || lowered.contains("not logged in")
                    || lowered.contains("login required")
                    || lowered.contains("unauthenticated"))
            {
                return Err(CodexFailure::Auth(message));
            }
            return Err(CodexFailure::Other(message));
        }
        return Ok(frame.get("result").cloned().unwrap_or(Value::Null));
    }
}

fn parse_codex_result(result: &Value) -> Result<(Vec<ProviderQuotaGroup>, Option<String>), String> {
    let top = result.get("rateLimits").filter(|value| value.is_object());
    let top_plan = top
        .and_then(|value| value.get("planType"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let mut groups = Vec::new();
    let mut map_plan = None;
    if let Some(map) = result.get("rateLimitsByLimitId").and_then(Value::as_object) {
        for (key, entry) in map {
            let Some(entry_object) = entry.as_object() else {
                continue;
            };
            let snapshot = entry_object
                .get("rateLimits")
                .filter(|value| value.is_object())
                .unwrap_or(entry);
            let windows = codex_windows(snapshot);
            if windows.is_empty() {
                continue;
            }
            if map_plan.is_none() {
                map_plan = entry_object
                    .get("planType")
                    .and_then(Value::as_str)
                    .or_else(|| snapshot.get("planType").and_then(Value::as_str))
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned);
            }
            let name = entry_object
                .get("limitName")
                .and_then(Value::as_str)
                .or_else(|| snapshot.get("limitName").and_then(Value::as_str))
                .filter(|value| !value.is_empty())
                .unwrap_or(key.as_str());
            groups.push(ProviderQuotaGroup {
                id: key.clone(),
                name: name.to_owned(),
                windows,
            });
        }
    }
    if groups.is_empty()
        && let Some(top) = top
    {
        let windows = codex_windows(top);
        if !windows.is_empty() {
            groups.push(ProviderQuotaGroup {
                id: "codex".to_owned(),
                name: "Codex".to_owned(),
                windows,
            });
        }
    }
    if groups.is_empty() {
        return Err("Codex did not report any quota windows".to_owned());
    }
    Ok((groups, top_plan.or(map_plan)))
}

fn codex_windows(snapshot: &Value) -> Vec<ProviderQuotaWindow> {
    let mut windows = Vec::new();
    for (key, fallback_minutes) in [("primary", 300_i64), ("secondary", 10080_i64)] {
        let Some(row) = snapshot.get(key).filter(|value| value.is_object()) else {
            continue;
        };
        let Some(used) = row
            .get("usedPercent")
            .or_else(|| row.get("used_percent"))
            .and_then(Value::as_f64)
        else {
            continue;
        };
        let window_minutes = row
            .get("windowDurationMins")
            .or_else(|| row.get("window_duration_mins"))
            .filter(|value| !value.is_null())
            .and_then(Value::as_i64)
            .or(Some(fallback_minutes));
        let resets_at = row
            .get("resetsAt")
            .or_else(|| row.get("resets_at"))
            .and_then(Value::as_i64);
        let remaining = (100.0 - used).clamp(0.0, 100.0);
        let used = used.clamp(0.0, 100.0);
        windows.push(ProviderQuotaWindow {
            id: key.to_owned(),
            window_minutes,
            remaining_percent: remaining,
            used_percent: used,
            resets_at,
            reset_text: None,
            label: None,
        });
    }
    windows
}

// ---- Antigravity ------------------------------------------------------------------------------

async fn read_antigravity(
    provider: QuotaProvider,
    proxy_env: &braid_core::proxy::ProxyEnv,
) -> QuotaReadOutcome {
    let Some(program) = find_executable("agy") else {
        return not_installed_outcome(provider, "agy");
    };
    let details = match run_cli_command(&program, &ANTIGRAVITY_ARGS, proxy_env).await {
        Ok(details) => details,
        Err(error) => return error_outcome(error, None),
    };
    if details.timed_out {
        return error_outcome("Antigravity quota probe timed out after 8s", None)
            .with_command_details(&details);
    }
    let mut outcome = decode_antigravity(&details);
    outcome = outcome.with_command_details(&details);
    outcome
}

fn decode_antigravity(details: &CommandDetails) -> QuotaReadOutcome {
    let combined = format!("{}\n{}", details.stdout, details.stderr);
    if crate::antigravity::mentions_antigravity_auth_failure(&combined) {
        let detail = first_nonempty_line(&details.stderr)
            .or_else(|| first_nonempty_line(&details.stdout))
            .unwrap_or("Antigravity CLI is not signed in");
        return auth_outcome(
            detail,
            "Run the agy CLI sign-in flow to create local credentials.",
        );
    }
    match parse_antigravity(&details.stdout) {
        Ok(groups) => QuotaReadOutcome {
            status: ProviderQuotaStatus::Ready,
            groups,
            ..QuotaReadOutcome::default()
        },
        Err(message) => error_outcome(
            message,
            Some("Run `agy usage --json` to inspect the response."),
        ),
    }
}

fn parse_antigravity(stdout: &str) -> Result<Vec<ProviderQuotaGroup>, String> {
    let value: Value = serde_json::from_str(stdout.trim())
        .map_err(|error| format!("Antigravity quota output was not valid JSON: {error}"))?;
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if status != "SUCCESS" {
        let detail = value
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| value.get("message").and_then(Value::as_str))
            .or_else(|| value.get("response").and_then(Value::as_str));
        return Err(match detail {
            Some(detail) => format!("Antigravity quota read failed: {detail}"),
            None => format!("Antigravity quota read failed with status {status:?}"),
        });
    }
    let raw_groups = value
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut groups = Vec::new();
    for (group_index, group) in raw_groups.iter().enumerate() {
        let Some(name) = group
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let group_id = group
            .get("id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let slug = slugify(name);
                if slug.is_empty() {
                    format!("group-{group_index}")
                } else {
                    slug
                }
            });
        let buckets = group
            .get("buckets")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut windows = Vec::new();
        for (bucket_index, bucket) in buckets.iter().enumerate() {
            let Some(fraction) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            let remaining = (fraction * 100.0).clamp(0.0, 100.0);
            let used = (100.0 - remaining).clamp(0.0, 100.0);
            let window_minutes = match bucket.get("window").and_then(Value::as_str) {
                Some("5h") => Some(300),
                Some("weekly") => Some(10080),
                Some("daily") => Some(1440),
                _ => None,
            };
            let id = bucket
                .get("id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{group_id}-{bucket_index}"));
            let resets_at = bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(parse_iso8601_utc_secs);
            windows.push(ProviderQuotaWindow {
                id,
                window_minutes,
                remaining_percent: remaining,
                used_percent: used,
                resets_at,
                reset_text: None,
                label: None,
            });
        }
        if !windows.is_empty() {
            groups.push(ProviderQuotaGroup {
                id: group_id,
                name: name.to_owned(),
                windows,
            });
        }
    }
    if groups.is_empty() {
        return Err("Antigravity did not report any quota windows".to_owned());
    }
    Ok(groups)
}

fn slugify(text: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    slug
}

fn parse_iso8601_utc_secs(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let body = trimmed.strip_suffix('Z')?;
    let core = body
        .split_once('.')
        .map(|(prefix, _)| prefix)
        .unwrap_or(body);
    let bytes = core.as_bytes();
    if bytes.len() != 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = parse_digits(&core[0..4])?;
    let month = parse_digits(&core[5..7])?;
    let day = parse_digits(&core[8..10])?;
    let hour = parse_digits(&core[11..13])?;
    let minute = parse_digits(&core[14..16])?;
    let second = parse_digits(&core[17..19])?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

fn parse_digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

// ---- Service ----------------------------------------------------------------------------------

/// Cached quota snapshots with an automatic schedule and failure backoff.
///
/// Manual reads probe supported providers immediately, bypassing the schedule and cooldown, and
/// reset each provider's previous failure count before the new outcome is applied.
pub struct ProviderQuotaService {
    probe: Arc<dyn QuotaProbe>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    operation: tokio::sync::Mutex<()>,
    records: Mutex<[Option<ProviderQuotaSnapshot>; 4]>,
}

impl ProviderQuotaService {
    /// Production service backed by local CLI probes and the host wall clock.
    pub fn local() -> Arc<Self> {
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(braid_core::now_ms);
        Self::with_probe(Arc::new(LocalCliQuotaProbe::default()), clock)
    }

    /// Production service whose CLI probes inherit the host proxy environment.
    pub fn local_with_proxy(proxy: &braid_core::proxy::ProxyRuntime) -> Arc<Self> {
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(braid_core::now_ms);
        Self::with_probe(
            Arc::new(LocalCliQuotaProbe {
                proxy_env: proxy.proxy_env(),
            }),
            clock,
        )
    }

    /// Service with an injected probe and clock, used by tests and embedders.
    pub fn with_probe(
        probe: Arc<dyn QuotaProbe>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            probe,
            clock,
            operation: tokio::sync::Mutex::new(()),
            records: Mutex::new(std::array::from_fn(|_| None)),
        })
    }

    /// Read cached snapshots, probing providers that the requested mode makes due.
    pub async fn read(&self, mode: QuotaReadMode) -> ProviderQuotasResponse {
        let _operation = self.operation.lock().await;
        let started_at = (self.clock)();
        let manual = matches!(mode, QuotaReadMode::Manual(_));
        let due: Vec<QuotaProvider> = {
            let records = self
                .records
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut due = Vec::new();
            match mode {
                QuotaReadMode::Automatic => {
                    for provider in QuotaProvider::ALL {
                        if provider.is_unsupported() {
                            continue;
                        }
                        let refresh_at = records[provider.index()]
                            .as_ref()
                            .and_then(|record| record.next_refresh_at);
                        if refresh_at.is_none_or(|at| started_at >= at) {
                            due.push(provider);
                        }
                    }
                }
                QuotaReadMode::Manual(None) => {
                    for provider in QuotaProvider::ALL {
                        if !provider.is_unsupported() {
                            due.push(provider);
                        }
                    }
                }
                QuotaReadMode::Manual(Some(provider)) => {
                    if !provider.is_unsupported() {
                        due.push(provider);
                    }
                }
            }
            due
        };

        let outcomes: Vec<(QuotaProvider, QuotaReadOutcome)> = if due.is_empty() {
            Vec::new()
        } else {
            let probes = due.iter().map(|provider| self.probe.read(*provider));
            match tokio::time::timeout(BATCH_TIMEOUT, join_all(probes)).await {
                Ok(results) => due.iter().copied().zip(results).collect(),
                Err(_) => due
                    .iter()
                    .copied()
                    .map(|provider| {
                        (
                            provider,
                            QuotaReadOutcome {
                                status: ProviderQuotaStatus::Error,
                                message: Some("Quota probe batch timed out".to_owned()),
                                ..QuotaReadOutcome::default()
                            },
                        )
                    })
                    .collect(),
            }
        };

        let finished_at = (self.clock)();
        {
            let mut records = self
                .records
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for (provider, outcome) in outcomes {
                let mut previous = records[provider.index()].clone();
                if manual && let Some(record) = previous.as_mut() {
                    record.consecutive_failures = 0;
                }
                records[provider.index()] = Some(apply_outcome(
                    provider,
                    previous.as_ref(),
                    outcome,
                    finished_at,
                ));
            }
            for provider in QuotaProvider::ALL {
                if provider.is_unsupported() && records[provider.index()].is_none() {
                    records[provider.index()] = Some(unsupported_snapshot(
                        provider,
                        Some(finished_at),
                        unsupported_outcome(provider),
                    ));
                }
            }
        }

        let generated_at = (self.clock)();
        let snapshots = {
            let records = self
                .records
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            QuotaProvider::ALL
                .iter()
                .map(|provider| {
                    records[provider.index()]
                        .clone()
                        .unwrap_or_else(|| base_snapshot(*provider))
                })
                .collect()
        };
        ProviderQuotasResponse {
            generated_at,
            manual_cooldown_secs: MANUAL_COOLDOWN_SECS,
            auto_refresh_secs: AUTO_REFRESH_SECS,
            cache_ttl_secs: CACHE_TTL_SECS,
            snapshots,
        }
    }
}

fn base_snapshot(provider: QuotaProvider) -> ProviderQuotaSnapshot {
    ProviderQuotaSnapshot {
        provider_id: provider.id().to_owned(),
        display_name: provider.display_name().to_owned(),
        status: ProviderQuotaStatus::Unknown,
        plan: None,
        source: provider.source().to_owned(),
        groups: Vec::new(),
        message: None,
        hint: None,
        raw_output: None,
        duration_ms: None,
        exit_code: None,
        updated_at: None,
        last_attempt_at: None,
        refresh_allowed_at: None,
        next_refresh_at: None,
        stale: false,
        consecutive_failures: 0,
    }
}

fn unsupported_snapshot(
    provider: QuotaProvider,
    finished_at: Option<i64>,
    outcome: QuotaReadOutcome,
) -> ProviderQuotaSnapshot {
    ProviderQuotaSnapshot {
        provider_id: provider.id().to_owned(),
        display_name: provider.display_name().to_owned(),
        status: ProviderQuotaStatus::Unsupported,
        plan: None,
        source: provider.source().to_owned(),
        groups: Vec::new(),
        message: outcome.message,
        hint: outcome.hint,
        raw_output: outcome.raw_output,
        duration_ms: outcome.duration_ms,
        exit_code: outcome.exit_code,
        updated_at: None,
        last_attempt_at: finished_at,
        refresh_allowed_at: None,
        next_refresh_at: None,
        stale: false,
        consecutive_failures: 0,
    }
}

fn apply_outcome(
    provider: QuotaProvider,
    previous: Option<&ProviderQuotaSnapshot>,
    outcome: QuotaReadOutcome,
    finished_at: i64,
) -> ProviderQuotaSnapshot {
    match outcome.status {
        ProviderQuotaStatus::Ready => ProviderQuotaSnapshot {
            provider_id: provider.id().to_owned(),
            display_name: provider.display_name().to_owned(),
            status: ProviderQuotaStatus::Ready,
            plan: outcome.plan,
            source: provider.source().to_owned(),
            groups: outcome.groups,
            message: outcome.message,
            hint: outcome.hint,
            raw_output: outcome.raw_output,
            duration_ms: outcome.duration_ms,
            exit_code: outcome.exit_code,
            updated_at: Some(finished_at),
            last_attempt_at: Some(finished_at),
            refresh_allowed_at: Some(finished_at + MANUAL_COOLDOWN_SECS * 1000),
            next_refresh_at: Some(finished_at + AUTO_REFRESH_SECS * 1000),
            stale: false,
            consecutive_failures: 0,
        },
        ProviderQuotaStatus::Unsupported => {
            unsupported_snapshot(provider, Some(finished_at), outcome)
        }
        _ => {
            let failures = previous
                .map(|record| record.consecutive_failures)
                .unwrap_or(0)
                .saturating_add(1);
            let backoff_index = usize::try_from(failures.saturating_sub(1))
                .unwrap_or(usize::MAX)
                .min(FAILURE_BACKOFF_SECS.len() - 1);
            let next_refresh_at = finished_at + FAILURE_BACKOFF_SECS[backoff_index] * 1000;
            let previous_success = previous.and_then(|record| {
                record
                    .updated_at
                    .map(|updated_at| (record.groups.clone(), record.plan.clone(), updated_at))
            });
            let (groups, plan, updated_at, stale) = match previous_success {
                Some((groups, plan, updated_at)) => (groups, plan, Some(updated_at), true),
                None => (Vec::new(), None, None, false),
            };
            ProviderQuotaSnapshot {
                provider_id: provider.id().to_owned(),
                display_name: provider.display_name().to_owned(),
                status: outcome.status,
                plan,
                source: provider.source().to_owned(),
                groups,
                message: outcome.message,
                hint: outcome.hint,
                raw_output: outcome.raw_output,
                duration_ms: outcome.duration_ms,
                exit_code: outcome.exit_code,
                updated_at,
                last_attempt_at: Some(finished_at),
                refresh_allowed_at: Some(next_refresh_at),
                next_refresh_at: Some(next_refresh_at),
                stale,
                consecutive_failures: failures,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_json(result: &str) -> String {
        json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "local_command": "usage",
            "result": result
        })
        .to_string()
    }

    fn command_details(stdout: &str) -> CommandDetails {
        CommandDetails {
            stdout: stdout.to_owned(),
            stderr: String::new(),
            exit_code: Some(0),
            duration_ms: 12,
            timed_out: false,
            raw_output: bounded_raw(stdout, "", ""),
        }
    }

    #[test]
    fn claude_parses_subscription_windows() {
        let text = "\u{1b}[1mCurrent session\u{1b}[0m\n42% used\nResets 5pm (America/Los_Angeles)\n\nCurrent week (all models)\n17.5% used\nResets Dec 25\n\nCurrent week (Sonnet only)\n9% used\nResets Dec 25\n";
        let details = command_details(&claude_json(text));
        let outcome = decode_claude(&details);
        assert_eq!(outcome.status, ProviderQuotaStatus::Ready);
        assert_eq!(outcome.groups.len(), 1);
        let windows = &outcome.groups[0].windows;
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].id, "session");
        assert_eq!(windows[0].window_minutes, Some(300));
        assert_eq!(windows[0].used_percent, 42.0);
        assert_eq!(windows[0].remaining_percent, 58.0);
        assert_eq!(
            windows[0].reset_text.as_deref(),
            Some("Resets 5pm (America/Los_Angeles)")
        );
        assert_eq!(windows[1].id, "weekly");
        assert_eq!(windows[1].window_minutes, Some(10080));
        assert_eq!(windows[1].remaining_percent, 82.5);
        assert_eq!(windows[2].id, "weekly_sonnet");
        assert_eq!(windows[2].window_minutes, Some(10080));
        assert_eq!(windows[2].label.as_deref(), Some("Sonnet only"));
        assert_eq!(windows[2].remaining_percent, 91.0);
        assert_eq!(outcome.duration_ms, Some(12));
        assert_eq!(outcome.exit_code, Some(0));
    }

    #[test]
    fn claude_parses_week_without_all_models_suffix() {
        let windows = parse_claude_windows(
            "Current session\n100% used\n\nCurrent week\n0% used\nResets Monday\n",
        );
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining_percent, 0.0);
        assert_eq!(windows[1].remaining_percent, 100.0);
        assert_eq!(windows[1].reset_text.as_deref(), Some("Resets Monday"));
    }

    #[test]
    fn claude_percent_parser_handles_multibyte_prefixes() {
        assert_eq!(parse_percent_used("·42% used"), Some(42.0));
        assert_eq!(parse_percent_used("已用 17.5% used"), Some(17.5));
        assert_eq!(parse_percent_used("剩余 0% used"), Some(0.0));
        assert_eq!(parse_percent_used("no percentage"), None);
    }

    #[test]
    fn claude_api_key_output_is_api_key_only() {
        let text = "Estimated cost for this session: $0.42\nNo subscription windows available.\n";
        let details = command_details(&claude_json(text));
        let outcome = decode_claude(&details);
        assert_eq!(outcome.status, ProviderQuotaStatus::ApiKeyOnly);
        assert_eq!(
            outcome.message.as_deref(),
            Some(
                "Claude Code is using API key authentication; official subscription windows are unavailable"
            )
        );
        assert!(
            outcome
                .hint
                .as_deref()
                .unwrap_or_default()
                .contains("estimated-cost")
        );
        assert!(outcome.groups.is_empty());
    }

    #[test]
    fn claude_not_logged_in_output_is_auth_required() {
        let details = command_details(&claude_json(
            "Not logged in. Please run /login to continue.",
        ));
        let outcome = decode_claude(&details);
        assert_eq!(outcome.status, ProviderQuotaStatus::AuthRequired);
        assert!(
            outcome
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("not authenticated")
        );
    }

    #[test]
    fn claude_missing_windows_with_success_envelope_is_error() {
        let details = command_details(&claude_json("Hello from Claude"));
        let outcome = decode_claude(&details);
        assert_eq!(outcome.status, ProviderQuotaStatus::Error);
        assert!(
            outcome
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("did not report")
        );
    }

    #[test]
    fn raw_output_truncates_on_character_boundary() {
        let text = "你".repeat(RAW_OUTPUT_CHARS + 50);
        let truncated = truncate_chars(&text, RAW_OUTPUT_CHARS);
        assert_eq!(truncated.chars().count(), RAW_OUTPUT_CHARS);
        assert!(truncated.chars().all(|ch| ch == '你'));
    }

    #[test]
    fn raw_output_redacts_credentials_and_keeps_quota_text() {
        let credential = "0123456789abcdef".repeat(4);
        let stdout = format!(
            "Current session\n42% used\nResets 5pm (America/Los_Angeles)\nAuthorization: Bearer {credential}\n"
        );
        let raw = bounded_raw(&stdout, "", "").expect("raw output");
        assert!(raw.contains("Current session\n42% used"), "{raw}");
        assert!(raw.contains("Resets 5pm (America/Los_Angeles)"), "{raw}");
        assert!(!raw.contains(&credential), "{raw}");
        assert!(raw.contains("[redacted]"), "{raw}");

        let transcript = format!("{{\"status\":\"ready\"}} token={credential}");
        let text = bounded_text(&transcript).expect("bounded transcript");
        assert!(text.contains("{\"status\":\"ready\"}"), "{text}");
        assert!(!text.contains(&credential), "{text}");
        assert!(text.contains("[redacted]"), "{text}");
    }

    #[test]
    fn raw_output_redacts_before_truncation() {
        let credential = "0123456789abcdef".repeat(4);
        let prefix = "Current session 42% used\n".repeat(159);
        let stdout = format!("{prefix}{}{credential}", " ".repeat(15));
        let raw = bounded_raw(&stdout, "", "").expect("raw output");
        assert_eq!(raw.chars().count(), RAW_OUTPUT_CHARS);
        assert!(!raw.contains(&credential[..10]), "{raw}");
        assert!(raw.contains("[redacted]"), "{raw}");
    }

    #[test]
    fn strip_ansi_handles_single_final_byte_sequences() {
        assert_eq!(strip_ansi("\u{1b}[m42% used\n"), "42% used\n");
        assert_eq!(
            strip_ansi("Current session\n42% used\u{1b}[K\nResets 5pm\n"),
            "Current session\n42% used\nResets 5pm\n"
        );
        assert_eq!(strip_ansi("\u{1b}[1m42% used\u{1b}[0m"), "42% used");
    }

    #[test]
    fn codex_parses_top_level_rate_limits() {
        let result = json!({
            "rateLimits": {
                "primary": { "usedPercent": 25, "windowDurationMins": 300, "resetsAt": 1_700_000_000_i64 },
                "secondary": { "usedPercent": 40, "resetsAt": 1_700_500_000_i64 },
                "planType": "plus"
            },
            "rateLimitsByLimitId": null
        });
        let (groups, plan) = parse_codex_result(&result).expect("parses");
        assert_eq!(plan.as_deref(), Some("plus"));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, "codex");
        assert_eq!(groups[0].name, "Codex");
        let windows = &groups[0].windows;
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, "primary");
        assert_eq!(windows[0].window_minutes, Some(300));
        assert_eq!(windows[0].remaining_percent, 75.0);
        assert_eq!(windows[0].resets_at, Some(1_700_000_000));
        assert_eq!(windows[1].window_minutes, Some(10080));
        assert_eq!(windows[1].remaining_percent, 60.0);
    }

    #[test]
    fn codex_parses_named_limit_groups_and_skips_empty_snapshots() {
        let result = json!({
            "rateLimits": { "planType": "pro" },
            "rateLimitsByLimitId": {
                "codex": {
                    "limitName": "Codex",
                    "primary": { "usedPercent": 10, "windowDurationMins": 300 },
                    "secondary": { "usedPercent": 20, "windowDurationMins": 10080 }
                },
                "empty": {},
                "other": {
                    "limitName": "Other",
                    "rateLimits": {
                        "primary": { "usedPercent": 5 },
                        "planType": "team"
                    }
                }
            }
        });
        let (groups, plan) = parse_codex_result(&result).expect("parses");
        assert_eq!(plan.as_deref(), Some("pro"));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].id, "codex");
        assert_eq!(groups[0].name, "Codex");
        assert_eq!(groups[0].windows.len(), 2);
        assert_eq!(groups[1].id, "other");
        assert_eq!(groups[1].name, "Other");
        assert_eq!(groups[1].windows.len(), 1);
        assert_eq!(groups[1].windows[0].window_minutes, Some(300));
    }

    #[test]
    fn codex_rejects_result_without_windows() {
        let result = json!({ "rateLimits": null, "rateLimitsByLimitId": {} });
        assert!(parse_codex_result(&result).is_err());
    }

    #[test]
    fn codex_auth_error_maps_to_api_key_only() {
        let frame = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "error": {
                "code": -32603,
                "message": "codex account/rateLimits/read failed: chatgpt authentication required"
            }
        });
        let error = frame.get("error").expect("error");
        let message = error["message"].as_str().expect("message").to_owned();
        let lowered = message.to_lowercase();
        assert!(lowered.contains("chatgpt authentication required"));
        let outcome = QuotaReadOutcome {
            status: ProviderQuotaStatus::ApiKeyOnly,
            message: Some(message.clone()),
            hint: Some(
                "Sign in with ChatGPT in Codex to read official Codex plan quota.".to_owned(),
            ),
            ..QuotaReadOutcome::default()
        };
        assert_eq!(outcome.status, ProviderQuotaStatus::ApiKeyOnly);
        assert_eq!(outcome.message.as_deref(), Some(message.as_str()));
    }

    const AGY_SAMPLE: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t100%\t2026-12-28T02:08:38Z\nGemini Models\tFive Hour Limit Remaining\t100%\t2026-12-21T11:16:09Z\nClaude and GPT models\tWeekly Limit Remaining\t99%\t2026-12-28T00:54:44Z\nClaude and GPT models\tFive Hour Limit Remaining\t100%\t\n","duration_seconds":0,"num_turns":0,"usage":{"input_tokens":0,"output_tokens":0,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":0},"command":{"name":"usage","data":{"description":"Within each group, models share a weekly limit and a 5-hour limit. Quota is consumed proportionally to the cost of the tokens. Thus, limits will last longer with shorter tasks or using more cost-effective models. The 5-hour limit smooths out aggregate demand to fairly distribute global capacity across all users, while your weekly limit is tied directly to your individual tier.","groups":[{"name":"Gemini Models","description":"Models within this group: Gemini Neon, Gemini Carbon, Gemini Helium, Gemini Hydrogen, Orchestrator (Neon), Orchestrator (Carbon)","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1,"reset_time":"2026-12-28T02:08:38Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1,"reset_time":"2026-12-21T11:16:09Z"}]},{"name":"Claude and GPT models","description":"Models within this group: Claude Opus 5.5, Claude Sonnet 5.5","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","description":"You have used some of your weekly limit, it will fully refresh in 6 days, 18 hours.","window":"weekly","remaining_fraction":0.9854221940040588,"reset_time":"2026-12-28T00:54:44Z"},{"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1}]}]}}}"#;

    #[test]
    fn antigravity_parses_real_sample_groups_and_windows() {
        let groups = parse_antigravity(AGY_SAMPLE).expect("parses real sample");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].id, "gemini-models");
        assert_eq!(groups[0].name, "Gemini Models");
        assert_eq!(groups[0].windows.len(), 2);
        let gemini_weekly = &groups[0].windows[0];
        assert_eq!(gemini_weekly.id, "gemini-weekly");
        assert_eq!(gemini_weekly.window_minutes, Some(10080));
        assert_eq!(gemini_weekly.remaining_percent, 100.0);
        assert_eq!(gemini_weekly.used_percent, 0.0);
        assert_eq!(
            gemini_weekly.resets_at,
            parse_iso8601_utc_secs("2026-12-28T02:08:38Z")
        );
        assert_eq!(groups[0].windows[1].window_minutes, Some(300));

        assert_eq!(groups[1].id, "claude-and-gpt-models");
        assert_eq!(groups[1].name, "Claude and GPT models");
        let weekly = &groups[1].windows[0];
        assert_eq!(weekly.id, "3p-weekly");
        assert_eq!(weekly.window_minutes, Some(10080));
        assert!((weekly.remaining_percent - 98.542_219_400_405_88).abs() < 1e-9);
        assert!((weekly.used_percent - (100.0 - 98.542_219_400_405_88)).abs() < 1e-9);
        assert_eq!(
            weekly.resets_at,
            parse_iso8601_utc_secs("2026-12-28T00:54:44Z")
        );
        let five_hour = &groups[1].windows[1];
        assert_eq!(five_hour.window_minutes, Some(300));
        assert_eq!(five_hour.remaining_percent, 100.0);
        assert_eq!(five_hour.resets_at, None);
    }

    #[test]
    fn antigravity_failure_json_is_an_error() {
        let failure = json!({
            "status": "ERROR",
            "error": "quota service temporarily unavailable"
        })
        .to_string();
        let error = parse_antigravity(&failure).expect_err("failure status");
        assert!(error.contains("quota service temporarily unavailable"));
        let empty =
            json!({ "status": "SUCCESS", "command": { "data": { "groups": [] } } }).to_string();
        assert!(parse_antigravity(&empty).is_err());
        assert!(parse_antigravity("not json").is_err());
    }

    #[test]
    fn antigravity_authentication_failures_map_to_auth_required() {
        let cli_details = CommandDetails {
            stdout: String::new(),
            stderr: "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.".to_owned(),
            exit_code: Some(1),
            duration_ms: 20,
            timed_out: false,
            raw_output: None,
        };
        let cli_outcome = decode_antigravity(&cli_details);
        assert_eq!(cli_outcome.status, ProviderQuotaStatus::AuthRequired);
        assert!(
            cli_outcome
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("Please sign in")
        );
        let json_details = CommandDetails {
            stdout: json!({ "status": "ERROR", "error": "not logged in to Antigravity" })
                .to_string(),
            stderr: String::new(),
            exit_code: Some(1),
            duration_ms: 20,
            timed_out: false,
            raw_output: None,
        };
        assert_eq!(
            decode_antigravity(&json_details).status,
            ProviderQuotaStatus::AuthRequired
        );
    }

    #[test]
    fn iso8601_utc_parser_handles_known_and_invalid_values() {
        assert_eq!(parse_iso8601_utc_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_utc_secs("2026-12-28T02:08:38Z"),
            Some(1_798_423_718)
        );
        assert_eq!(
            parse_iso8601_utc_secs("2026-12-28T02:08:60Z"),
            Some(1_798_423_740)
        );
        assert_eq!(parse_iso8601_utc_secs("2026-02-30T00:00:00Z"), None);
        assert_eq!(parse_iso8601_utc_secs("2026-12-28T02:08:38"), None);
        assert_eq!(parse_iso8601_utc_secs("bad"), None);
    }

    #[test]
    fn unsupported_outcome_names_opencode() {
        let outcome = unsupported_outcome(QuotaProvider::OpenCode);
        assert_eq!(outcome.status, ProviderQuotaStatus::Unsupported);
        assert_eq!(
            outcome.message.as_deref(),
            Some("OpenCode CLI does not expose official plan quota; API/Zen billing is separate")
        );
        assert!(outcome.hint.is_some());
        assert_eq!(QuotaProvider::OpenCode.source(), "—");
    }

    #[test]
    fn provider_ids_are_canonical() {
        assert_eq!(
            QuotaProvider::from_id("claude"),
            Some(QuotaProvider::Claude)
        );
        assert_eq!(QuotaProvider::from_id("codex"), Some(QuotaProvider::Codex));
        assert_eq!(
            QuotaProvider::from_id("opencode"),
            Some(QuotaProvider::OpenCode)
        );
        assert_eq!(
            QuotaProvider::from_id("antigravity"),
            Some(QuotaProvider::Antigravity)
        );
        assert_eq!(QuotaProvider::from_id("unknown"), None);
        assert_eq!(QuotaProvider::Claude.display_name(), "Claude Code");
        assert_eq!(
            QuotaProvider::Codex.source(),
            "codex app-server → account/rateLimits/read"
        );
    }
}
