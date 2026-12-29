//! Structured Agent Team verdict parsing and the host-executed verification gate.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use braid_protocol::agent_team::{AgentTeamVerdict, AgentTeamVerificationResult};
use tokio::process::Command;

/// Default bound on one host verification command.
pub const DEFAULT_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(30);

/// Largest retained output preview of one verification command in bytes.
pub const MAX_VERIFICATION_PREVIEW_BYTES: usize = 4096;

/// Exit code accepted for a verification command when no override is configured.
const DEFAULT_ACCEPTED_EXIT_CODES: [i32; 1] = [0];

/// Return whether a verification command contains an unfilled angle-bracket placeholder.
///
/// Placeholders such as `<pkg>`, `<name>`, `<org>`, `<repo>` or
/// `<targeted verification commands>` must never be executed as shell commands. Normal shell
/// redirections (`cmd <in >out` and `cmd < input > output`) are not treated as placeholders
/// because the closing `>` is not immediately preceded by an identifier character.
pub fn is_placeholder_verification_command(command: &str) -> bool {
    let chars: Vec<char> = command.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] != '<' {
            index += 1;
            continue;
        }
        let Some(&next) = chars.get(index + 1) else {
            break;
        };
        let is_identifier =
            |character: char| character.is_ascii_alphanumeric() || matches!(character, '_' | '-');
        if !(is_identifier(next) || next == ' ') {
            index += 1;
            continue;
        }
        let Some(relative_end) = chars[index + 1..]
            .iter()
            .position(|&character| character == '>')
        else {
            index += 1;
            continue;
        };
        let end = index + 1 + relative_end;
        if end > index + 1 {
            let content = &chars[index + 1..end];
            let last = content[content.len() - 1];
            let valid_content = content
                .iter()
                .all(|&character| is_identifier(character) || character == ' ');
            let has_word = content
                .iter()
                .any(|&character| character.is_ascii_alphanumeric() || character == '_');
            if valid_content && has_word && is_identifier(last) {
                return true;
            }
        }
        index += 1;
    }
    false
}

/// Resolve the accepted exit codes for one verification command.
pub fn accepted_exit_codes_for<'a>(
    command: &str,
    verify_exit_codes: Option<&'a BTreeMap<String, Vec<i32>>>,
) -> &'a [i32] {
    verify_exit_codes
        .and_then(|map| map.get(command).or_else(|| map.get(command.trim())))
        .map(Vec::as_slice)
        .filter(|codes| !codes.is_empty())
        .unwrap_or(&DEFAULT_ACCEPTED_EXIT_CODES)
}

/// Derive the host-effective completion verdict from the worker-reported verdict, deterministic
/// verification results and the worker report text.
///
/// `blocked`, `gap` and `changes_requested` are preserved as reported. A reported `done` or
/// `approved` is downgraded to `blocked` when any verification result failed, or to `gap` when
/// the report status is gap/blocked-ish or unresolved `Open items` remain.
pub fn effective_agent_team_verdict(
    reported_verdict: AgentTeamVerdict,
    verification_results: &[AgentTeamVerificationResult],
    report_text: &str,
) -> AgentTeamVerdict {
    match reported_verdict {
        AgentTeamVerdict::Done | AgentTeamVerdict::Approved => {
            if verification_results.iter().any(|result| !result.passed) {
                return AgentTeamVerdict::Blocked;
            }
            let status_unresolved = extract_report_field(report_text, "status")
                .as_deref()
                .is_some_and(status_indicates_gap_or_blocked);
            let open_items_unresolved = extract_report_field(report_text, "open items")
                .as_deref()
                .is_some_and(|value| open_items_are_unresolved(value));
            if status_unresolved || open_items_unresolved {
                AgentTeamVerdict::Gap
            } else {
                reported_verdict
            }
        }
        other => other,
    }
}

fn strip_inline_markdown(value: &str) -> String {
    value
        .chars()
        .filter(|character| !matches!(character, '*' | '`' | '_'))
        .collect()
}

fn extract_report_field(text: &str, label: &str) -> Option<String> {
    let label_lower = label.to_ascii_lowercase();
    let lines: Vec<&str> = text.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let normalized = strip_inline_markdown(&line.replace('：', ":"));
        let trimmed = normalized
            .trim()
            .trim_start_matches(['-', '#', '>', ' '])
            .trim();
        let lower = trimmed.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix(&label_lower) else {
            continue;
        };
        if !rest.is_empty()
            && !rest.starts_with(':')
            && !rest.chars().next().is_some_and(char::is_whitespace)
        {
            continue;
        }
        let rest_original = &trimmed[label_lower.len()..];
        let value = match rest_original.split_once(':') {
            Some((_, after)) => after.trim().to_owned(),
            None => rest_original.trim().to_owned(),
        };
        if !value.is_empty() {
            return Some(value);
        }
        for next in &lines[index + 1..] {
            let next_clean = strip_inline_markdown(&next.replace('：', ":"));
            let next_trimmed = next_clean
                .trim()
                .trim_start_matches(['-', '#', '>', ' '])
                .trim();
            if next_trimmed.is_empty() {
                continue;
            }
            let next_lower = next_trimmed.to_ascii_lowercase();
            if next_lower.starts_with("verdict")
                || next_lower.starts_with("status")
                || next_lower.starts_with("summary")
                || next_lower.starts_with("evidence")
                || next_lower.starts_with("open items")
            {
                return Some(String::new());
            }
            return Some(next_trimmed.to_owned());
        }
        return Some(String::new());
    }
    None
}

fn status_indicates_gap_or_blocked(value: &str) -> bool {
    let normalized = strip_inline_markdown(value).trim().to_ascii_lowercase();
    normalized.contains("gap") || normalized.contains("block")
}

fn open_items_are_unresolved(value: &str) -> bool {
    let normalized = value
        .trim()
        .trim_matches(|character: char| {
            matches!(
                character,
                '.' | '。' | '!' | '！' | ';' | '；' | ',' | '，' | '-' | '—'
            )
        })
        .trim()
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    if matches!(
        normalized.as_str(),
        "none" | "n/a" | "na" | "no" | "无" | "n.a"
    ) {
        return false;
    }
    if normalized.starts_with("none")
        || normalized.starts_with("n/a")
        || normalized.starts_with('无')
    {
        return false;
    }
    true
}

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
    run_verification_commands_with_options(commands, cwd, timeout, None).await
}

/// Run verification commands honoring an optional per-command accepted exit code map.
pub async fn run_verification_commands_with_exit_codes(
    commands: &[String],
    cwd: &Path,
    verify_exit_codes: Option<&BTreeMap<String, Vec<i32>>>,
) -> Vec<AgentTeamVerificationResult> {
    run_verification_commands_with_options(
        commands,
        cwd,
        DEFAULT_VERIFICATION_TIMEOUT,
        verify_exit_codes,
    )
    .await
}

/// Run verification commands with an explicit timeout and optional accepted exit code map.
pub async fn run_verification_commands_with_options(
    commands: &[String],
    cwd: &Path,
    timeout: Duration,
    verify_exit_codes: Option<&BTreeMap<String, Vec<i32>>>,
) -> Vec<AgentTeamVerificationResult> {
    let mut results = Vec::with_capacity(commands.len());
    for command in commands {
        let command = command.trim();
        if command.is_empty() {
            continue;
        }
        let started = Instant::now();
        if is_placeholder_verification_command(command) {
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            results.push(AgentTeamVerificationResult {
                command: command.to_owned(),
                exit_code: None,
                passed: false,
                timed_out: false,
                duration_ms,
                output_preview: truncate_preview(&format!(
                    "placeholder verification command was rejected and not executed: {command}"
                )),
                log_blob_sha256: None,
            });
            continue;
        }
        let accepted_codes = accepted_exit_codes_for(command, verify_exit_codes);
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
                let passed = exit_code.is_some_and(|code| accepted_codes.contains(&code));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn verification_result(passed: bool, exit_code: Option<i32>) -> AgentTeamVerificationResult {
        AgentTeamVerificationResult {
            command: "check".to_owned(),
            exit_code,
            passed,
            timed_out: false,
            duration_ms: 1,
            output_preview: if passed {
                String::new()
            } else {
                "placeholder verification command was rejected and not executed".to_owned()
            },
            log_blob_sha256: None,
        }
    }

    #[test]
    fn placeholder_detection_flags_angle_bracket_placeholders() {
        for command in [
            "<pkg>",
            "pnpm --filter <pkg> test",
            "git clone <org>/<repo>",
            "<name> --check",
            "<targeted verification commands>",
        ] {
            assert!(
                is_placeholder_verification_command(command),
                "expected placeholder detection for `{command}`"
            );
        }
    }

    #[test]
    fn placeholder_detection_ignores_normal_shell_redirection() {
        for command in [
            "cmd <in >out",
            "cmd < input > output",
            "cat <in >out",
            "cargo test > out.txt 2>&1",
            "test \"$a\" -lt 3",
        ] {
            assert!(
                !is_placeholder_verification_command(command),
                "did not expect placeholder detection for `{command}`"
            );
        }
    }

    #[tokio::test]
    async fn placeholder_commands_are_rejected_without_executing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("created-by-placeholder");
        let command = format!("touch {} <pkg>", marker.display());
        let results = run_verification_commands(&[command], dir.path()).await;
        assert_eq!(results.len(), 1);
        assert!(!results[0].passed);
        assert_eq!(results[0].exit_code, None);
        assert!(!results[0].timed_out);
        assert!(
            results[0]
                .output_preview
                .contains("placeholder verification command was rejected")
        );
        assert!(!marker.exists(), "placeholder command must not execute");
    }

    #[tokio::test]
    async fn accepted_exit_codes_override_default_success_code() {
        let dir = tempfile::tempdir().expect("tempdir");
        let commands = vec!["exit 100".to_owned(), "exit 7".to_owned()];
        let mut accepted = BTreeMap::new();
        accepted.insert("exit 100".to_owned(), vec![100]);
        let results =
            run_verification_commands_with_exit_codes(&commands, dir.path(), Some(&accepted)).await;
        assert_eq!(results.len(), 2);
        assert!(results[0].passed);
        assert_eq!(results[0].exit_code, Some(100));
        assert!(!results[1].passed);
        assert_eq!(results[1].exit_code, Some(7));
    }

    #[tokio::test]
    async fn default_exit_code_acceptance_is_zero() {
        let dir = tempfile::tempdir().expect("tempdir");
        let results =
            run_verification_commands_with_exit_codes(&["exit 100".to_owned()], dir.path(), None)
                .await;
        assert_eq!(results.len(), 1);
        assert!(!results[0].passed);
        assert_eq!(results[0].exit_code, Some(100));
    }

    #[test]
    fn done_with_failed_verification_downgrades_to_blocked() {
        let report = "**Status**: done\n**Open items**: none\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[verification_result(false, Some(3))],
                report,
            ),
            AgentTeamVerdict::Blocked
        );
    }

    #[test]
    fn done_with_placeholder_result_downgrades_to_blocked() {
        let report = "**Status**: done\n**Open items**: none\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[verification_result(false, None)],
                report,
            ),
            AgentTeamVerdict::Blocked
        );
    }

    #[test]
    fn done_with_clear_open_items_stays_done() {
        let report = "- **Status**: `done`\n- **Open items**: `none`\n\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(AgentTeamVerdict::Done, &[], report),
            AgentTeamVerdict::Done
        );
        let alt = "Status: done\nOpen items: n/a\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(AgentTeamVerdict::Done, &[], alt),
            AgentTeamVerdict::Done
        );
        let chinese = "**Status**: done\n**Open items**: 无\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(AgentTeamVerdict::Done, &[], chinese),
            AgentTeamVerdict::Done
        );
    }

    #[test]
    fn done_with_unresolved_open_items_downgrades_to_gap() {
        let report = "Status: done\nOpen items: need upstream check\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(AgentTeamVerdict::Done, &[], report),
            AgentTeamVerdict::Gap
        );
    }

    #[test]
    fn changes_requested_with_failed_check_stays_changes_requested() {
        let report =
            "Status: changes_requested\nOpen items: blocking defects\nVERDICT: changes_requested";
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::ChangesRequested,
                &[verification_result(false, Some(1))],
                report,
            ),
            AgentTeamVerdict::ChangesRequested
        );
    }

    #[test]
    fn approved_with_failing_check_downgrades_to_blocked() {
        let report = "**Status**: approved\n**Open items**: none\nVERDICT: approved";
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Approved,
                &[verification_result(false, Some(2))],
                report,
            ),
            AgentTeamVerdict::Blocked
        );
    }
}
