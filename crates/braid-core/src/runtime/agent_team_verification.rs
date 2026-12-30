//! Structured Agent Team verdict parsing and the host-executed verification gate.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use braid_protocol::agent_team::{
    AgentTeamToolExecutionSummary, AgentTeamVerdict, AgentTeamVerificationResult,
};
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
/// verification results, the worker report text and the deterministic tool-execution summary.
///
/// `blocked`, `gap` and `changes_requested` are preserved as reported. A reported `done` or
/// `approved` is downgraded to `blocked` when any verification result failed, or to `gap` when the
/// report is not a complete four-field report, its `Evidence` is not substantive, the report status
/// is gap/blocked-ish, unresolved `Open items` remain, or a failed tool call has no substantive
/// evidence or successful evidence tool call backing it.
pub fn effective_agent_team_verdict(
    reported_verdict: AgentTeamVerdict,
    verification_results: &[AgentTeamVerificationResult],
    report_text: &str,
    tool_execution: &AgentTeamToolExecutionSummary,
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
                .is_some_and(open_items_are_unresolved);
            let has_substantive_evidence = report_has_substantive_evidence(report_text);
            if status_unresolved
                || open_items_unresolved
                || !report_has_all_four_fields(report_text)
                || !has_substantive_evidence
            {
                return AgentTeamVerdict::Gap;
            }
            if !tool_execution.failed_calls.is_empty()
                && (!has_substantive_evidence || tool_execution.evidence_count == 0)
            {
                return AgentTeamVerdict::Gap;
            }
            reported_verdict
        }
        other => other,
    }
}

/// Whether a worker report contains all four required fields with non-empty values.
fn report_has_all_four_fields(report_text: &str) -> bool {
    ["status", "summary", "evidence", "open items"]
        .iter()
        .all(|label| {
            extract_report_field(report_text, label).is_some_and(|value| !value.trim().is_empty())
        })
}

/// Whether a worker report's `Evidence` field is concrete enough to support a done or approved
/// verdict.
///
/// Empty or vague evidence such as `ok`, `done`, `verified`, `ran checks`, `tests pass` or `无` is
/// rejected, as is any text without a concrete evidence token such as backtick code, a URL, a
/// path or filename, a line reference, an exit code, an explicit test/count result or a command.
pub fn report_has_substantive_evidence(report_text: &str) -> bool {
    let Some(evidence) = extract_report_field_section(report_text, "evidence") else {
        return false;
    };
    evidence_is_substantive(&evidence)
}

fn evidence_is_substantive(evidence: &str) -> bool {
    let trimmed = evidence.trim();
    if trimmed.is_empty() {
        return false;
    }
    let normalized = strip_inline_markdown(trimmed)
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let normalized = normalized
        .trim_matches(|character: char| {
            character.is_whitespace()
                || matches!(
                    character,
                    '.' | '。' | '!' | '！' | ',' | '，' | ';' | '；' | ':' | '：' | '"' | '\''
                )
        })
        .trim();
    if normalized.is_empty() {
        return false;
    }
    const VAGUE_EVIDENCE: [&str; 29] = [
        "ok",
        "okay",
        "done",
        "verified",
        "verified ok",
        "ran checks",
        "ran check",
        "ran tests",
        "tests pass",
        "tests passed",
        "test passes",
        "test passed",
        "checks pass",
        "checks passed",
        "all checks pass",
        "all tests pass",
        "verification passed",
        "pass",
        "passed",
        "good",
        "looks good",
        "all good",
        "works",
        "it works",
        "lgtm",
        "none",
        "n/a",
        "na",
        "无",
    ];
    if VAGUE_EVIDENCE.contains(&normalized) {
        return false;
    }
    has_concrete_evidence_marker(trimmed)
}

fn has_concrete_evidence_marker(evidence: &str) -> bool {
    if evidence.contains('`') {
        return true;
    }
    let lower = evidence.to_ascii_lowercase();
    if lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("file://")
        || lower.contains("www.")
    {
        return true;
    }
    contains_path_or_filename_reference(&lower)
        || contains_line_reference(&lower)
        || contains_exit_code_reference(&lower)
        || contains_count_or_duration_result(&lower)
        || contains_command_hint(&lower)
}

fn contains_path_or_filename_reference(lower: &str) -> bool {
    for token in lower.split_whitespace() {
        let trimmed = token
            .trim_matches(|character: char| {
                matches!(
                    character,
                    '(' | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '<'
                        | '>'
                        | '"'
                        | '\''
                        | ','
                        | ';'
                        | '。'
                        | '，'
                        | '；'
                        | '`'
                )
            })
            .trim_end_matches(['.', ':', '!', '？', '?']);
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.iter().enumerate().any(|(index, &character)| {
            (character == '/' || character == '\\')
                && ((index > 0 && chars[index - 1].is_ascii_alphanumeric())
                    || chars
                        .get(index + 1)
                        .is_some_and(|next| next.is_ascii_alphanumeric()))
        }) {
            return true;
        }
        if token_has_real_file_extension(trimmed) {
            return true;
        }
    }
    false
}

fn token_has_real_file_extension(token: &str) -> bool {
    const FILE_EXTENSIONS: [&str; 53] = [
        "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "jsonc", "md", "mdx", "toml", "yaml",
        "yml", "sql", "sh", "bash", "zsh", "py", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp",
        "cs", "rb", "php", "css", "scss", "html", "htm", "xml", "txt", "lock", "csv", "png", "jpg",
        "jpeg", "gif", "svg", "pdf", "log", "env", "ini", "cfg", "conf", "proto", "vue", "swift",
        "m",
    ];
    let token =
        token.trim_end_matches(|character: char| character.is_ascii_digit() || character == ':');
    let Some((name, extension)) = token.rsplit_once('.') else {
        return false;
    };
    if name.is_empty()
        || !name
            .chars()
            .any(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return false;
    }
    !extension.is_empty()
        && extension
            .chars()
            .all(|character| character.is_ascii_lowercase())
        && FILE_EXTENSIONS.contains(&extension)
}

fn contains_line_reference(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b':' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
            return true;
        }
        index += 1;
    }
    let mut cursor = 0usize;
    while let Some(offset) = lower[cursor..].find("line") {
        let start = cursor + offset;
        let before_ok = start == 0
            || !lower[..start]
                .chars()
                .next_back()
                .is_some_and(|character| character.is_ascii_alphanumeric());
        let mut rest = &lower[start + "line".len()..];
        if let Some(stripped) = rest.strip_prefix('s') {
            rest = stripped;
        }
        let rest = rest.trim_start();
        if before_ok && rest.starts_with(|character: char| character.is_ascii_digit()) {
            return true;
        }
        cursor = start + "line".len();
    }
    false
}

fn contains_exit_code_reference(lower: &str) -> bool {
    let mut cursor = 0usize;
    while let Some(offset) = lower[cursor..].find("exit") {
        let start = cursor + offset;
        let before_ok = start == 0
            || !lower[..start]
                .chars()
                .next_back()
                .is_some_and(|character| character.is_ascii_alphanumeric());
        let mut rest = &lower[start + "exit".len()..];
        rest = rest.trim_start_matches(['_', ' ', '-']);
        if let Some(stripped) = rest.strip_prefix("code") {
            rest = stripped.trim_start_matches(['_', ' ', '-']);
        }
        if before_ok && rest.starts_with(|character: char| character.is_ascii_digit()) {
            return true;
        }
        cursor = start + "exit".len();
    }
    false
}

fn contains_count_or_duration_result(lower: &str) -> bool {
    const COUNT_OR_DURATION_UNITS: [&str; 16] = [
        "test",
        "tests",
        "passed",
        "passing",
        "failed",
        "failing",
        "failure",
        "failures",
        "error",
        "errors",
        "warning",
        "warnings",
        "ms",
        "millisecond",
        "milliseconds",
        "sec",
    ];
    let tokens: Vec<&str> = lower
        .split_whitespace()
        .map(|token| {
            token
                .trim_matches(|character: char| {
                    matches!(
                        character,
                        '(' | ')'
                            | '['
                            | ']'
                            | '{'
                            | '}'
                            | '<'
                            | '>'
                            | '"'
                            | '\''
                            | ','
                            | ';'
                            | ':'
                            | '.'
                            | '!'
                            | '。'
                            | '，'
                            | '；'
                            | '！'
                    )
                })
                .trim_matches([':', ','])
        })
        .filter(|token| !token.is_empty())
        .collect();
    for (index, token) in tokens.iter().enumerate() {
        if COUNT_OR_DURATION_UNITS.contains(token)
            && index > 0
            && tokens[index - 1]
                .chars()
                .all(|character| character.is_ascii_digit() || character == ',' || character == '.')
            && tokens[index - 1]
                .chars()
                .any(|character| character.is_ascii_digit())
        {
            return true;
        }
        let split_at = token
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(0);
        if split_at > 0 {
            let unit = &token[split_at..];
            if COUNT_OR_DURATION_UNITS.contains(&unit) {
                return true;
            }
        }
    }
    false
}

fn contains_command_hint(lower: &str) -> bool {
    const COMMAND_HINTS: [&str; 29] = [
        "cargo ", "pnpm ", "npm ", "yarn ", "pytest", "tsc ", "vitest", "go test", "git ", "rg ",
        "grep ", "sed ", "sh ", "bash ", "node ", "python", "python3 ", "curl ", "ls ", "find ",
        "make ", "rustc ", "rustup ", "deno ", "bun ", "npx ", "jest", "eslint ", "clippy",
    ];
    COMMAND_HINTS
        .iter()
        .any(|hint| contains_word_phrase(lower, hint.trim_end()))
}

fn contains_word_phrase(haystack: &str, phrase: &str) -> bool {
    let mut cursor = 0usize;
    while let Some(offset) = haystack[cursor..].find(phrase) {
        let start = cursor + offset;
        let end = start + phrase.len();
        let boundary = |character: char| character.is_ascii_alphanumeric() || character == '_';
        let before_ok = start == 0 || !haystack[..start].chars().next_back().is_some_and(boundary);
        let after_ok =
            end == haystack.len() || !haystack[end..].chars().next().is_some_and(boundary);
        if before_ok && after_ok {
            return true;
        }
        cursor = start + phrase.len().max(1);
    }
    false
}

fn strip_inline_markdown(value: &str) -> String {
    value
        .chars()
        .filter(|character| !matches!(character, '*' | '`' | '_'))
        .collect()
}

const REPORT_FIELD_LABELS: [&str; 5] = ["verdict", "status", "summary", "evidence", "open items"];

/// Parse one labelled report field line, tolerating list/heading/quote prefixes and Markdown
/// emphasis around the label while preserving the raw value text after the label separator so
/// evidence values retain underscores, backticks, paths and identifiers.
fn parse_report_field_line<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    let mut start = 0usize;
    while start < line.len() {
        let character = line[start..].chars().next()?;
        if character.is_whitespace() || matches!(character, '-' | '#' | '>' | '*' | '_' | '`') {
            start += character.len_utf8();
        } else {
            break;
        }
    }
    let rest = &line[start..];
    let label_prefix = rest.get(..label.len())?;
    if !label_prefix.eq_ignore_ascii_case(label) {
        return None;
    }
    let raw_after = &rest[label.len()..];
    let after = raw_after.trim_start_matches(['*', '_', '`', ' ', '\t']);
    if let Some(separated) = after.strip_prefix(':').or_else(|| after.strip_prefix('：')) {
        return Some(separated.trim_start_matches(['*', '_']).trim());
    }
    if raw_after.starts_with(char::is_whitespace) {
        return Some(raw_after.trim());
    }
    if after.is_empty() {
        return Some("");
    }
    None
}

fn parse_report_field_prefix(line: &str) -> Option<&'static str> {
    REPORT_FIELD_LABELS
        .iter()
        .copied()
        .find(|label| parse_report_field_line(line, label).is_some())
}

fn trim_report_continuation(line: &str) -> &str {
    line.trim().trim_start_matches(['-', '#', '>', ' ']).trim()
}

/// Extract one report field and any continuation lines up to the next report field, preserving
/// inline backticks, underscores and identifiers in the field value.
fn extract_report_field_section(text: &str, label: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let Some(first) = parse_report_field_line(line, label) else {
            continue;
        };
        let mut collected = first.trim().to_owned();
        for next in &lines[index + 1..] {
            if parse_report_field_prefix(next).is_some() {
                break;
            }
            let next_trimmed = trim_report_continuation(next);
            if next_trimmed.is_empty() {
                continue;
            }
            if !collected.is_empty() {
                collected.push('\n');
            }
            collected.push_str(next_trimmed);
        }
        return Some(collected.trim().to_owned());
    }
    None
}

fn extract_report_field(text: &str, label: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let Some(value) = parse_report_field_line(line, label) else {
            continue;
        };
        let value = value.trim();
        if !value.is_empty() {
            return Some(value.to_owned());
        }
        for next in &lines[index + 1..] {
            if parse_report_field_prefix(next).is_some() {
                return Some(String::new());
            }
            let next_trimmed = trim_report_continuation(next);
            if next_trimmed.is_empty() {
                continue;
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

/// Whether a worker report's `Open items` field still lists a real unresolved blocker or
/// unverified gap.
///
/// Empty values and explicit `none`/`n/a`/`无` clear the field. When every item is explicitly
/// marked as non-blocking (`out of scope`, `non-blocking`, `optional follow-up only`, `范围外`,
/// `非阻塞`, `可选` and similar) and no real blocking or unverified keyword remains, the items do
/// not downgrade a done or approved verdict. Non-blocking markers are stripped first so that
/// `non-blocking` itself does not trigger the `blocking` keyword, while any remaining
/// `blocker`/`blocking`/`blocked`/`missing`/`failed`/`unresolved`/`未运行`/`未验证` keyword still
/// keeps the items unresolved even when a non-blocking marker is present.
fn open_items_are_unresolved(value: &str) -> bool {
    let normalized = strip_inline_markdown(value)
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

    const NO_BLOCKER_PHRASES: &[&str] = &[
        "no blocking items",
        "no blocking item",
        "no blockers",
        "no blocker",
        "no blocking",
        "无阻塞",
        "没有阻塞",
    ];
    const NON_BLOCKING_MARKERS: &[&str] = &[
        "out of scope",
        "out-of-scope",
        "nonblocking",
        "non-blocking",
        "non blocking",
        "not blocking",
        "follow-up only",
        "follow up only",
        "followup only",
        "optional",
        "范围外",
        "非阻塞",
        "不阻塞",
        "可选",
        "非必需",
    ];
    const BLOCKING_KEYWORDS: &[&str] = &[
        "blocker",
        "blocking",
        "blocked",
        "missing",
        "failed",
        "fail",
        "unresolved",
        "unverified",
        "not run",
        "not tested",
        "not verified",
        "阻塞",
        "缺失",
        "失败",
        "未验证",
        "未运行",
        "未测试",
        "未完成",
    ];

    let mut stripped = normalized.clone();
    for phrase in NO_BLOCKER_PHRASES {
        stripped = stripped.replace(phrase, " ");
    }
    let had_no_blocker_phrase = stripped != normalized;
    for marker in NON_BLOCKING_MARKERS {
        stripped = stripped.replace(marker, " ");
    }
    if BLOCKING_KEYWORDS
        .iter()
        .any(|keyword| stripped.contains(keyword))
    {
        return true;
    }
    let had_non_blocking_marker = had_no_blocker_phrase
        || NON_BLOCKING_MARKERS
            .iter()
            .any(|marker| normalized.contains(marker));
    if had_non_blocking_marker {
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

    fn report(status: &str, open_items: &str) -> String {
        format!(
            "**Status**: {status}\n**Summary**: checked the change\n**Evidence**: \
             `cargo test -p braid-core runtime::agent_team_verification` passed with 12 tests at \
             crates/braid-core/src/runtime/agent_team_verification.rs:80\n\
             **Open items**: {open_items}\n\nVERDICT: done"
        )
    }

    fn tool_execution(failed: usize, evidence_count: u32) -> AgentTeamToolExecutionSummary {
        AgentTeamToolExecutionSummary {
            failed_calls: (0..failed)
                .map(|index| braid_protocol::agent_team::AgentTeamToolFailure {
                    tool_call_id: format!("call-{index}"),
                    name: "mcp__braid-browser__web_search".to_owned(),
                    error: "timeout".to_owned(),
                })
                .collect(),
            evidence_count,
        }
    }

    #[test]
    fn done_with_failed_verification_downgrades_to_blocked() {
        let report = report("done", "none");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[verification_result(false, Some(3))],
                &report,
                &tool_execution(0, 0),
            ),
            AgentTeamVerdict::Blocked
        );
    }

    #[test]
    fn done_with_placeholder_result_downgrades_to_blocked() {
        let report = report("done", "none");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[verification_result(false, None)],
                &report,
                &tool_execution(0, 0),
            ),
            AgentTeamVerdict::Blocked
        );
    }

    #[test]
    fn done_with_clear_open_items_stays_done() {
        for open_items in ["`none`", "n/a", "无"] {
            let report = report("done", open_items);
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Done,
                    &[],
                    &report,
                    &tool_execution(0, 0),
                ),
                AgentTeamVerdict::Done
            );
        }
        let alt = "Status: done\nSummary: checked\nEvidence: `cargo test -p braid-core` passed (12 tests)\nOpen items: n/a\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(AgentTeamVerdict::Done, &[], alt, &tool_execution(0, 0),),
            AgentTeamVerdict::Done
        );
    }

    #[test]
    fn non_blocking_open_items_keep_done_or_approved_verdict() {
        for (verdict, status) in [
            (AgentTeamVerdict::Done, "done"),
            (AgentTeamVerdict::Approved, "approved"),
        ] {
            for open_items in [
                "README not updated (out of scope, non-blocking)",
                "Docs untouched (out-of-scope; optional follow-up only)",
                "文档未更新（范围外，非阻塞）",
                "no blocking items",
                "no blockers",
                "optional follow-up only",
            ] {
                let report = report(status, open_items);
                assert_eq!(
                    effective_agent_team_verdict(verdict, &[], &report, &tool_execution(0, 0)),
                    verdict,
                    "status `{status}` open items `{open_items}`"
                );
            }
        }
    }

    #[test]
    fn blocking_or_unverified_open_items_downgrade_even_with_non_blocking_marker() {
        for open_items in [
            "unit tests not run",
            "missing migration",
            "blocked by missing API key",
            "missing migration (out of scope, non-blocking)",
            "unit tests not run (optional)",
            "no blockers; missing migration",
            "未运行单元测试（可选）",
            "缺失迁移（范围外，非阻塞）",
        ] {
            let report = report("done", open_items);
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Done,
                    &[],
                    &report,
                    &tool_execution(0, 0),
                ),
                AgentTeamVerdict::Gap,
                "open items `{open_items}`"
            );
        }
    }

    #[test]
    fn done_with_unresolved_open_items_downgrades_to_gap() {
        let report = report("done", "need upstream check");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[],
                &report,
                &tool_execution(0, 0),
            ),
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
                &tool_execution(0, 0),
            ),
            AgentTeamVerdict::ChangesRequested
        );
    }

    #[test]
    fn approved_with_failing_check_downgrades_to_blocked() {
        let report = report("approved", "none");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Approved,
                &[verification_result(false, Some(2))],
                &report,
                &tool_execution(0, 0),
            ),
            AgentTeamVerdict::Blocked
        );
    }

    #[test]
    fn done_with_missing_or_empty_four_fields_downgrades_to_gap() {
        let complete = report("done", "none");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[],
                &complete,
                &tool_execution(0, 0),
            ),
            AgentTeamVerdict::Done
        );
        for incomplete in [
            "**Status**: done\n**Summary**: checked\n**Evidence**: `cargo test` passed\n\nVERDICT: done",
            "**Status**: done\n**Evidence**: `cargo test` passed\n**Open items**: none\n\nVERDICT: done",
            "**Status**: done\n**Summary**: checked\n**Open items**: none\n\nVERDICT: done",
            "**Summary**: checked\n**Evidence**: `cargo test` passed\n**Open items**: none\n\nVERDICT: done",
            "**Status**: \n**Summary**: checked\n**Evidence**: `cargo test` passed\n**Open items**: none\n\nVERDICT: done",
        ] {
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Done,
                    &[],
                    incomplete,
                    &tool_execution(0, 0),
                ),
                AgentTeamVerdict::Gap,
                "expected gap for incomplete report: {incomplete}"
            );
        }
    }

    #[test]
    fn vague_or_short_evidence_is_not_substantive_and_downgrades_to_gap() {
        for evidence in [
            "",
            "ok",
            "done",
            "verified",
            "ran checks",
            "tests pass",
            "无",
            "all good",
            "checked it manually",
        ] {
            let report = format!(
                "**Status**: done\n**Summary**: checked\n**Evidence**: {evidence}\n**Open items**: none\n\nVERDICT: done"
            );
            assert!(
                !report_has_substantive_evidence(&report),
                "evidence `{evidence}`"
            );
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Done,
                    &[],
                    &report,
                    &tool_execution(0, 0),
                ),
                AgentTeamVerdict::Gap,
                "evidence `{evidence}`"
            );
        }
        for evidence in [
            "crates/braid-core/src/runtime/agent_team_verification.rs:80",
            "`cargo test -p braid-core --lib runtime::agent_team_verification`",
            "https://example.com/report",
            "exit code 0 after 42 tests",
        ] {
            let report = format!(
                "**Status**: done\n**Summary**: checked\n**Evidence**: {evidence}\n**Open items**: none\n\nVERDICT: done"
            );
            assert!(
                report_has_substantive_evidence(&report),
                "evidence `{evidence}`"
            );
        }
    }

    #[test]
    fn vague_evidence_with_trailing_numbers_and_long_vague_sentences_are_not_substantive() {
        for evidence in [
            "ok 2",
            "looks good 1",
            "I reviewed the code carefully and everything looks correct",
            "I used the docs and finished the review",
        ] {
            let report = format!(
                "**Status**: done\n**Summary**: checked\n**Evidence**: {evidence}\n**Open items**: none\n\nVERDICT: done"
            );
            assert!(
                !report_has_substantive_evidence(&report),
                "evidence `{evidence}`"
            );
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Done,
                    &[],
                    &report,
                    &tool_execution(0, 0),
                ),
                AgentTeamVerdict::Gap,
                "evidence `{evidence}`"
            );
        }
    }

    #[test]
    fn failed_tool_with_successful_read_tool_and_vague_evidence_downgrades_to_gap() {
        for evidence in ["", "ok 2", "looks good 1"] {
            let report = format!(
                "**Status**: done\n**Summary**: read docs\n**Evidence**: {evidence}\n**Open items**: none\n\nVERDICT: done"
            );
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Done,
                    &[],
                    &report,
                    &tool_execution(1, 1),
                ),
                AgentTeamVerdict::Gap,
                "evidence `{evidence}`"
            );
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Approved,
                    &[],
                    &report,
                    &tool_execution(1, 1),
                ),
                AgentTeamVerdict::Gap,
                "evidence `{evidence}`"
            );
        }
    }

    #[test]
    fn concrete_filenames_commands_and_results_are_substantive() {
        for evidence in [
            "agent_team_worker_turns.rs",
            "pnpm vitest run agent-team",
            "tsc --noEmit",
            "42 tests passed",
            "line 12",
            "exit 0",
        ] {
            let report = format!(
                "**Status**: done\n**Summary**: checked\n**Evidence**: {evidence}\n**Open items**: none\n\nVERDICT: done"
            );
            assert!(
                report_has_substantive_evidence(&report),
                "evidence `{evidence}`"
            );
        }
        let report = "**Status**: done\n**Summary**: checked\n**Evidence**: \
                      agent_team_worker_turns.rs\n**Open items**: none\n\nVERDICT: done";
        assert_eq!(
            extract_report_field_section(report, "evidence").as_deref(),
            Some("agent_team_worker_turns.rs")
        );
    }

    #[test]
    fn field_parsing_tolerates_markdown_and_full_width_colons_while_preserving_values() {
        for line in [
            "**Status**: done",
            "- **Status**: `done`",
            "Status: done",
            "Status：done",
        ] {
            let text = format!(
                "{line}\n**Summary**: checked `agent_team_worker_turns.rs`\n**Evidence**: \
                 `cargo test` passed\n**Open items**: none\n\nVERDICT: done"
            );
            let status = extract_report_field(&text, "status").expect("status field");
            assert_eq!(strip_inline_markdown(&status), "done", "line `{line}`");
            assert_eq!(
                extract_report_field(&text, "summary").as_deref(),
                Some("checked `agent_team_worker_turns.rs`"),
                "line `{line}`"
            );
        }
    }

    #[test]
    fn failed_mcp_tool_with_missing_evidence_is_not_done() {
        let failed = tool_execution(1, 0);
        let missing =
            "**Status**: done\n**Summary**: searched docs\n**Open items**: none\n\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(AgentTeamVerdict::Done, &[], missing, &failed,),
            AgentTeamVerdict::Gap
        );
        let vague = "**Status**: done\n**Summary**: searched docs\n**Evidence**: ran checks\n**Open items**: none\n\nVERDICT: done";
        assert_eq!(
            effective_agent_team_verdict(AgentTeamVerdict::Done, &[], vague, &failed,),
            AgentTeamVerdict::Gap
        );
    }

    #[test]
    fn failed_tool_with_concrete_evidence_and_successful_evidence_tool_stays_done() {
        let complete = report("done", "none");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[verification_result(true, Some(0))],
                &complete,
                &tool_execution(1, 1),
            ),
            AgentTeamVerdict::Done
        );
    }

    #[test]
    fn failed_tool_without_successful_evidence_tool_downgrades_to_gap() {
        let complete = report("done", "none");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Approved,
                &[verification_result(true, Some(0))],
                &complete,
                &tool_execution(1, 0),
            ),
            AgentTeamVerdict::Gap
        );
    }

    #[test]
    fn complete_four_field_report_with_passing_verification_stays_done() {
        let complete = report("done", "none");
        assert_eq!(
            effective_agent_team_verdict(
                AgentTeamVerdict::Done,
                &[verification_result(true, Some(0))],
                &complete,
                &tool_execution(0, 1),
            ),
            AgentTeamVerdict::Done
        );
    }

    #[test]
    fn gap_or_blocked_status_downgrades_done_to_gap() {
        for status in ["gap", "blocked", "blocked by upstream"] {
            let report = report(status, "none");
            assert_eq!(
                effective_agent_team_verdict(
                    AgentTeamVerdict::Done,
                    &[],
                    &report,
                    &tool_execution(0, 0),
                ),
                AgentTeamVerdict::Gap,
                "status `{status}`"
            );
        }
    }
}
