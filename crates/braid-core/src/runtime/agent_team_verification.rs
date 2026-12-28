//! Structured Agent Team verdict parsing and the host-executed verification gate.

use std::path::Path;
use std::time::{Duration, Instant};

use braid_protocol::agent_team::{AgentTeamVerdict, AgentTeamVerificationResult};
use tokio::process::Command;

/// Default bound on one host verification command.
pub const DEFAULT_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(30);

/// Largest retained output preview of one verification command in bytes.
pub const MAX_VERIFICATION_PREVIEW_BYTES: usize = 4096;

/// Parse the structured verdict line agreed by the host guardrails.
///
/// Explicit `VERDICT: <token>` lines (optionally wrapped in Markdown, quotes, brackets or JSON)
/// take precedence over `expected_verdict`. An unrecognised or missing verdict falls back to the
/// expected verdict and finally to `done`.
pub fn parse_agent_team_verdict(text: &str, expected_verdict: Option<&str>) -> AgentTeamVerdict {
    if let Some(verdict) = extract_verdict_token(text) {
        return verdict;
    }
    expected_verdict
        .and_then(parse_verdict_token)
        .unwrap_or(AgentTeamVerdict::Done)
}

/// Alias kept for callers that name the structured verdict parser explicitly.
pub fn parse_structured_verdict(text: &str, expected_verdict: Option<&str>) -> AgentTeamVerdict {
    parse_agent_team_verdict(text, expected_verdict)
}

/// Parse one explicit verdict token.
pub fn parse_verdict_token(raw: &str) -> Option<AgentTeamVerdict> {
    let normalized = raw
        .trim()
        .trim_matches(|character: char| {
            matches!(
                character,
                '"' | '\'' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '.' | ',' | ':' | ';'
            )
        })
        .to_ascii_lowercase()
        .replace(['-', ' '], "_");
    match normalized.trim_matches('_') {
        "approved" => Some(AgentTeamVerdict::Approved),
        "changes_requested" => Some(AgentTeamVerdict::ChangesRequested),
        "blocked" => Some(AgentTeamVerdict::Blocked),
        "gap" => Some(AgentTeamVerdict::Gap),
        "done" => Some(AgentTeamVerdict::Done),
        _ => None,
    }
}

fn extract_verdict_token(text: &str) -> Option<AgentTeamVerdict> {
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0usize;
    let mut found = None;
    while let Some(offset) = lower[cursor..].find("verdict") {
        let start = cursor + offset + "verdict".len();
        let Some(after) = lower.get(start..) else {
            break;
        };
        let trimmed = after.trim_start_matches(|character: char| {
            character.is_whitespace()
                || matches!(
                    character,
                    '*' | '_' | '`' | '"' | '\'' | ':' | '=' | '[' | ']' | '(' | ')' | '{' | '}'
                )
        });
        let token: String = trimmed
            .chars()
            .take_while(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | ' ')
            })
            .collect();
        if let Some(verdict) = parse_verdict_token(&token) {
            found = Some(verdict);
        }
        cursor = start;
    }
    found
}

/// Run every configured verification command sequentially in `cwd` and record real exit codes and
/// bounded output previews.
pub async fn run_verification_commands(
    commands: &[String],
    cwd: &Path,
) -> Vec<AgentTeamVerificationResult> {
    run_verification_commands_with_timeout(commands, cwd, DEFAULT_VERIFICATION_TIMEOUT).await
}

/// Run verification commands with an explicit per-command timeout.
pub async fn run_verification_commands_with_timeout(
    commands: &[String],
    cwd: &Path,
    timeout: Duration,
) -> Vec<AgentTeamVerificationResult> {
    let mut results = Vec::with_capacity(commands.len());
    for command in commands {
        let command = command.trim();
        if command.is_empty() {
            continue;
        }
        let started = Instant::now();
        let mut process = Command::new("sh");
        process
            .arg("-c")
            .arg(command)
            .current_dir(cwd)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let outcome = tokio::time::timeout(timeout, process.output()).await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match outcome {
            Ok(Ok(output)) => {
                let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stderr.trim().is_empty() {
                    if !combined.is_empty() && !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                    combined.push_str(&stderr);
                }
                let exit_code = output.status.code();
                let passed = output.status.success();
                results.push(AgentTeamVerificationResult {
                    command: command.to_owned(),
                    exit_code,
                    passed,
                    timed_out: false,
                    duration_ms,
                    output_preview: truncate_preview(&combined),
                    log_blob_sha256: None,
                });
            }
            Ok(Err(error)) => {
                results.push(AgentTeamVerificationResult {
                    command: command.to_owned(),
                    exit_code: None,
                    passed: false,
                    timed_out: false,
                    duration_ms,
                    output_preview: truncate_preview(&format!("failed to run command: {error}")),
                    log_blob_sha256: None,
                });
            }
            Err(_) => {
                results.push(AgentTeamVerificationResult {
                    command: command.to_owned(),
                    exit_code: None,
                    passed: false,
                    timed_out: true,
                    duration_ms,
                    output_preview: truncate_preview(&format!(
                        "verification command timed out after {} ms",
                        timeout.as_millis()
                    )),
                    log_blob_sha256: None,
                });
            }
        }
    }
    results
}

/// Alias for the host deterministic verification gate.
pub async fn run_verification_gate(
    commands: &[String],
    cwd: &Path,
) -> Vec<AgentTeamVerificationResult> {
    run_verification_commands(commands, cwd).await
}

/// Truncate one output preview to the bounded head and tail window, marking the cut explicitly.
pub fn truncate_preview(output: &str) -> String {
    if output.len() <= MAX_VERIFICATION_PREVIEW_BYTES {
        return output.trim_end().to_owned();
    }
    let marker = "\n...[truncated]...\n";
    let available = MAX_VERIFICATION_PREVIEW_BYTES.saturating_sub(marker.len());
    let head_budget = available / 2;
    let tail_budget = available.saturating_sub(head_budget);
    let head_end = floor_char_boundary(output, head_budget);
    let tail_start = ceil_char_boundary(output, output.len().saturating_sub(tail_budget));
    format!("{}{}{}", &output[..head_end], marker, &output[tail_start..])
}

fn floor_char_boundary(value: &str, mut index: usize) -> usize {
    index = index.min(value.len());
    while index > 0 && !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(value: &str, mut index: usize) -> usize {
    index = index.min(value.len());
    while index < value.len() && !value.is_char_boundary(index) {
        index += 1;
    }
    index
}
