//! Short generated text and portable handoff summaries.
//!
//! Cross-provider handoffs and commit messages need a small amount of text that a provider's
//! fastest model can produce cheaply. Thread titles are cheaper still: a thread's first completed
//! assistant reply already contains the subject, so the title is derived locally at zero token
//! cost. The model-backed generators are bounded by a caller supplied timeout and degrade to
//! deterministic local text, so a slow, unavailable or failing model never blocks a turn or leaves
//! an empty artifact behind.

use std::collections::HashSet;
use std::time::Duration;

use braid_protocol::agent_team::ThreadArtifact;
use braid_protocol::domain::{Turn, TurnStatus, Workspace};
use braid_protocol::http::TextGenerationSource;

use crate::error::CoreError;
use crate::ports::{LightweightKind, LightweightRequest, ProviderAdapter};

/// Turns of prior context a handoff summary carries.
const HANDOFF_TURNS: usize = 6;
/// Characters kept from one user or assistant message inside a handoff summary.
const HANDOFF_EXCERPT_CHARS: usize = 400;
/// Longest thread title the runtime keeps, in characters.
pub(crate) const SUGGESTED_TITLE_CHARS: usize = 200;
/// Longest locally derived thread title, in characters.
const DERIVED_TITLE_CHARS: usize = 60;
/// Shortest title worth keeping; a weaker line yields to the next prose line.
const MIN_DERIVED_TITLE_CHARS: usize = 4;
/// Acknowledgments and status phrases that must never become a title, longest prefix first.
const TITLE_OPENERS: &[&str] = &[
    "已完成",
    "没问题",
    "我们来",
    "好的",
    "当然",
    "可以",
    "明白",
    "收到",
    "完成",
    "我来",
    "我先",
    "让我",
    "Completed",
    "Finished",
    "Certainly",
    "Of course",
    "Okay",
    "Done",
    "Sure",
    "OK",
    "Let me",
    "Let's",
    "I will",
    "I'll",
    "好",
];
/// Lead-ins that introduce an action; Chinese writes them directly against the verb.
const ACTION_OPENERS: &[&str] = &["我们来", "我来", "我先", "让我"];

/// Ask a provider's fast model for `kind`, or `None` when it is unavailable, slow or empty.
async fn request(
    provider: Option<&dyn ProviderAdapter>,
    kind: LightweightKind,
    prompt: String,
    timeout: Duration,
) -> Option<String> {
    let provider = provider?;
    let request = LightweightRequest {
        kind,
        prompt,
        model: None,
        timeout,
    };
    match tokio::time::timeout(timeout, provider.generate_lightweight(request)).await {
        Ok(Ok(text)) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        // A timeout, provider failure or empty answer all mean the deterministic fallback is used.
        _ => None,
    }
}

/// Derive a thread title from a completed assistant reply without asking a model.
///
/// The first usable prose line is reduced to its leading clause after any acknowledgment opener is
/// removed: a short colon-prefixed claim wins, otherwise the first sentence, otherwise the first
/// comma-separated fragment. A line that only acknowledges, or that leaves fewer than four
/// characters, yields to the next prose line. Empty or markup-only replies yield an empty string so
/// the placeholder survives.
pub(crate) fn derive_title(text: &str) -> String {
    for line in usable_lines(text) {
        let stripped = strip_markup(&line);
        let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
        let without_openers = strip_openers(&collapsed);
        if without_openers.is_empty() {
            continue;
        }
        let truncated = cut_title(&without_openers);
        let title = truncated
            .trim_end_matches(is_title_trailing_punctuation)
            .trim();
        if title.chars().count() < MIN_DERIVED_TITLE_CHARS {
            continue;
        }
        return title.chars().take(DERIVED_TITLE_CHARS).collect();
    }
    String::new()
}

/// Derive a thread title from the first accepted user prompt without asking a model.
///
/// The same leading-clause rules as assistant replies run first so ordinary prompts title alike.
/// When they yield nothing (short, acknowledgment-only or markup-only text), the first usable
/// line and then the first non-fence line are cleaned of markup and trailing title punctuation,
/// and a final raw first non-empty line ensures any non-whitespace prompt produces a title. A
/// candidate equal to the `New Thread` placeholder is unusable and yields a distinct suffixed
/// title at the last resort so the placeholder is never stored. Whitespace-only text yields an
/// empty string; the submit path rejects it before reaching this fallback.
pub(crate) fn derive_prompt_title(text: &str) -> String {
    if let Some(title) = prompt_title_candidate(&derive_title(text)) {
        return title;
    }
    for line in usable_lines(text) {
        if let Some(title) = prompt_title_candidate(&clean_prompt_line(&line)) {
            return title;
        }
    }
    let non_fence_lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| !line.starts_with("```") && !line.starts_with("~~~"));
    for line in non_fence_lines {
        if let Some(title) = prompt_title_candidate(&clean_prompt_line(line)) {
            return title;
        }
    }
    let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return String::new();
    };
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = clean_prompt_line(line);
    if is_placeholder_title(&collapsed) || is_placeholder_title(&cleaned) {
        return placeholder_prompt_title();
    }
    prompt_title_candidate(&collapsed).unwrap_or_default()
}

/// Normalize a prompt title candidate, rejecting empty output and the thread placeholder.
fn prompt_title_candidate(candidate: &str) -> Option<String> {
    let title = candidate.trim();
    if title.is_empty() || is_placeholder_title(title) {
        return None;
    }
    Some(title.chars().take(DERIVED_TITLE_CHARS).collect())
}

/// Whether a title candidate is the host thread placeholder.
fn is_placeholder_title(title: &str) -> bool {
    title.trim() == crate::runtime::orchestrator::NEW_THREAD_TITLE
}

/// Deterministic title used when the prompt itself is the thread placeholder.
fn placeholder_prompt_title() -> String {
    format!("{} prompt", crate::runtime::orchestrator::NEW_THREAD_TITLE)
}

/// Clean one prompt line to a title candidate.
fn clean_prompt_line(line: &str) -> String {
    let stripped = strip_markup(line);
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches(is_prompt_trailing_punctuation)
        .trim()
        .to_owned()
}

/// Trailing punctuation removed from a prompt line, keeping brackets and braces that close code.
fn is_prompt_trailing_punctuation(c: char) -> bool {
    is_title_trailing_punctuation(c) && !matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>')
}

/// Every line that carries prose rather than a fence, heading, table row or markup separator.
fn usable_lines(text: &str) -> Vec<String> {
    let mut fenced = false;
    let mut lines = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.is_empty() || line.starts_with('#') || line.starts_with('|') {
            continue;
        }
        if !line.chars().any(char::is_alphanumeric) {
            continue;
        }
        lines.push(line.to_owned());
    }
    lines
}

/// Strip every acknowledgment or status opener that leads the line.
fn strip_openers(text: &str) -> String {
    let mut rest = text.trim();
    loop {
        let mut stripped = false;
        for opener in TITLE_OPENERS {
            let Some(after) = strip_opener_prefix(rest, opener) else {
                continue;
            };
            let boundary = after.chars().next().is_none_or(is_opener_boundary);
            if !boundary && !ACTION_OPENERS.contains(opener) {
                continue;
            }
            rest = trim_openers(after);
            stripped = true;
            break;
        }
        if !stripped || rest.is_empty() {
            return rest.to_owned();
        }
    }
}

/// Match one opener at the start of the text, ignoring ASCII case for English openers.
fn strip_opener_prefix<'a>(text: &'a str, opener: &str) -> Option<&'a str> {
    if opener.is_ascii() {
        let head = text.get(..opener.len())?;
        head.eq_ignore_ascii_case(opener)
            .then(|| &text[opener.len()..])
    } else {
        text.strip_prefix(opener)
    }
}

/// Drop the whitespace and separators that followed a stripped opener.
fn trim_openers(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_whitespace() || is_separator_punctuation(c))
}

/// Whether an opener ends at a word, clause or line boundary rather than inside a word.
fn is_opener_boundary(c: char) -> bool {
    c.is_whitespace()
        || c.is_ascii_punctuation()
        || matches!(
            c,
            '，' | '。'
                | '、'
                | '；'
                | '：'
                | '！'
                | '？'
                | '…'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '「'
                | '」'
                | '『'
                | '』'
                | '·'
        )
}

/// Separators that may follow a stripped opener before the actual title text.
fn is_separator_punctuation(c: char) -> bool {
    matches!(
        c,
        ',' | '.' | ';' | ':' | '!' | '?' | '，' | '。' | '、' | '；' | '：' | '！' | '？'
    )
}

/// Remove block and inline markdown while keeping the words it wraps.
fn strip_markup(line: &str) -> String {
    let mut text = line.trim();
    loop {
        let before = text;
        text = text.trim_start();
        if let Some(rest) = text
            .strip_prefix('#')
            .or_else(|| text.strip_prefix('>'))
            .or_else(|| text.strip_prefix('*'))
            .or_else(|| text.strip_prefix('-').filter(|rest| is_marker_tail(rest)))
        {
            text = rest;
        } else if let Some(rest) = strip_ordered_marker(text) {
            text = rest;
        } else {
            break;
        }
        if text == before {
            break;
        }
    }
    let text = strip_links(text);
    let text = text.replace(['*', '`', '~'], "");
    strip_emphasis_underscores(&text).trim().to_owned()
}

/// Whether text after a block marker starts the marker's content rather than a word.
fn is_marker_tail(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(char::is_whitespace)
}

/// Strip an ordered-list marker such as `1.` or `2)`.
fn strip_ordered_marker(text: &str) -> Option<&str> {
    let index = text.find(|c: char| !c.is_ascii_digit())?;
    if index == 0 {
        return None;
    }
    let rest = text[index..]
        .strip_prefix('.')
        .or_else(|| text[index..].strip_prefix(')'))?;
    is_marker_tail(rest).then_some(rest)
}

/// Replace `[label](target)` with `label`.
fn strip_links(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '['
            && let Some(label_end) = chars[index + 1..]
                .iter()
                .position(|&c| c == ']')
                .map(|offset| index + 1 + offset)
            && chars.get(label_end + 1) == Some(&'(')
            && let Some(target_end) = chars[label_end + 2..]
                .iter()
                .position(|&c| c == ')')
                .map(|offset| label_end + 2 + offset)
        {
            out.extend(&chars[index + 1..label_end]);
            index = target_end + 1;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// Drop emphasis underscores while keeping underscores inside identifiers.
fn strip_emphasis_underscores(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    for (index, &c) in chars.iter().enumerate() {
        if c == '_' {
            let prev = index.checked_sub(1).map(|before| chars[before]);
            let next = chars.get(index + 1).copied();
            if prev.is_some_and(char::is_alphanumeric) && next.is_some_and(char::is_alphanumeric) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Cut the cleaned line down to its leading clause.
fn cut_title(text: &str) -> &str {
    if let Some(index) = text.find(['：', ':'])
        && text[..index].chars().count() >= 4
    {
        return &text[..index];
    }
    if let Some(index) = text.find(['。', '！', '？', '.', '!', '?']) {
        return &text[..index];
    }
    if let Some(index) = text.find([',', '，', ';', '；']) {
        return &text[..index];
    }
    text
}

/// Punctuation that never belongs at a derived title's end.
fn is_title_trailing_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '。' | '！' | '？' | '，' | '、' | '；' | '：' | '…' | '·'
        )
}

/// Reduce a provider-suggested title to one bounded line.
pub(crate) fn normalize_title(raw: &str) -> String {
    raw.lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(SUGGESTED_TITLE_CHARS)
        .collect()
}

/// Build a portable handoff summary for the provider that continues the thread.
///
/// The provider's fast model writes the summary when it is reachable; otherwise the local summary
/// keeps the previous and next provider plus the most recent user and assistant context so the
/// replacement provider still starts from a truthful picture of the work.
pub async fn generate_handoff(
    provider: Option<&dyn ProviderAdapter>,
    previous_provider: &str,
    next_provider: &str,
    completed_turns: &[Turn],
    timeout: Duration,
) -> (String, TextGenerationSource) {
    let notes = handoff_notes(completed_turns);
    let prompt = format!(
        "Write a portable handoff summary for an agent that will continue this thread. \
         The previous provider was `{previous_provider}` and the next provider is \
         `{next_provider}`. Keep the summary factual and structured, and start it with \
         `Portable handoff`.\n\n{notes}"
    );
    match request(provider, LightweightKind::HandoffSummary, prompt, timeout).await {
        Some(summary) => (summary, TextGenerationSource::ProviderFast),
        None => (
            local_handoff(previous_provider, next_provider, completed_turns),
            TextGenerationSource::LocalFallback,
        ),
    }
}

/// Format the recent completed turns for a handoff prompt or local summary.
fn handoff_notes(turns: &[Turn]) -> String {
    let start = turns.len().saturating_sub(HANDOFF_TURNS);
    let mut notes = String::new();
    for turn in &turns[start..] {
        notes.push_str("- user: ");
        notes.push_str(&excerpt(&turn.user_message.text));
        notes.push('\n');
        if let Some(reply) = turn.assistant_message.as_deref() {
            notes.push_str("  assistant: ");
            notes.push_str(&excerpt(reply));
            notes.push('\n');
        }
    }
    if notes.is_empty() {
        notes.push_str("- no completed turns\n");
    }
    notes
}

/// Trim one message to a bounded single-line excerpt.
fn excerpt(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(HANDOFF_EXCERPT_CHARS).collect()
}

/// Deterministic handoff summary used when no fast model is available.
fn local_handoff(previous_provider: &str, next_provider: &str, turns: &[Turn]) -> String {
    let mut summary = format!(
        "Portable handoff\nPrevious provider: {previous_provider}\n\
         Next provider: {next_provider}\n\nPrior context:\n"
    );
    summary.push_str(&handoff_notes(turns));
    summary
}

/// Maximum size of a generated orchestrator handoff brief in UTF-8 bytes.
pub(crate) const ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES: usize = 16 * 1024;
/// Marker appended when the handoff brief exceeded its byte budget.
const HANDOFF_BRIEF_TRUNCATION_MARKER: &str = "\n\n[... handoff brief truncated to 16 KiB ...]";
/// Characters kept from one user goal inside the brief.
const BRIEF_GOAL_CHARS: usize = 320;
/// Characters kept from one assistant conclusion inside the brief.
const BRIEF_DECISION_CHARS: usize = 320;
/// Characters kept from one open item line inside the brief.
const BRIEF_OPEN_ITEM_CHARS: usize = 200;
/// Characters kept from one digest excerpt inside the brief.
const BRIEF_DIGEST_CHARS: usize = 240;
/// Characters kept from one referenced path or command.
const BRIEF_REFERENCE_CHARS: usize = 180;
/// Maximum number of unique goals listed.
const BRIEF_GOAL_LIMIT: usize = 12;
/// Byte budget of the goals section.
const BRIEF_GOAL_BYTES: usize = 2000;
/// Maximum number of unique conclusions listed.
const BRIEF_DECISION_LIMIT: usize = 10;
/// Byte budget of the conclusions section.
const BRIEF_DECISION_BYTES: usize = 2000;
/// Maximum number of unique referenced paths or commands listed.
const BRIEF_REFERENCE_LIMIT: usize = 60;
/// Byte budget of the referenced paths section.
const BRIEF_REFERENCE_BYTES: usize = 1800;
/// Maximum number of unique open items listed.
const BRIEF_OPEN_ITEM_LIMIT: usize = 15;
/// Byte budget of the open items section.
const BRIEF_OPEN_ITEM_BYTES: usize = 1200;
/// Byte budget of the artifacts section.
const BRIEF_ARTIFACTS_BYTES: usize = 1800;
/// Byte budget of the chronological turn digest.
const BRIEF_DIGEST_BYTES: usize = 4000;

/// Build a deterministic markdown handoff package for a thread being promoted to Orchestrator.
///
/// Every completed turn (sorted by ordinal) and every artifact feeds the extracted sections, so
/// goals, paths and open items are not lost when the chronological digest omits older turns to stay
/// within the 16 KiB budget. Non-completed turns are ignored. The result never exceeds
/// [`ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES`] and truncates only on a UTF-8 character boundary.
pub fn build_orchestrator_handoff_brief(
    turns: &[Turn],
    artifacts: &[ThreadArtifact],
    workspace: Option<&Workspace>,
) -> String {
    let mut completed: Vec<&Turn> = turns
        .iter()
        .filter(|turn| turn.status == TurnStatus::Completed)
        .collect();
    completed.sort_by_key(|turn| turn.ordinal);

    let mut brief = String::new();
    brief.push_str("# Conversation Handoff Brief — Orchestrator Takeover\n\n");
    brief.push_str(
        "You are the Orchestrator Team Leader taking over an in-progress conversation whose \
         earlier history is preserved: every prior turn and artifact remains in this thread. \
         Continue from the goals, conclusions and open items below without repeating settled \
         work.\n",
    );
    brief.push_str(&format!(
        "\nCompleted turns included in this handoff: {}.\n\n",
        completed.len()
    ));

    brief.push_str("## Workspace\n");
    match workspace {
        Some(workspace) => {
            let branch = workspace.branch_name.trim();
            let path = workspace.worktree_path.trim();
            brief.push_str(&format!(
                "- branch: {}\n- worktree: {}\n",
                if branch.is_empty() {
                    "(unknown)"
                } else {
                    branch
                },
                if path.is_empty() { "(unknown)" } else { path },
            ));
            if let Some(base) = workspace
                .base_branch
                .as_deref()
                .map(str::trim)
                .filter(|base| !base.is_empty())
            {
                brief.push_str(&format!("- base branch: {base}\n"));
            }
        }
        None => brief.push_str("- (no workspace recorded)\n"),
    }
    brief.push('\n');

    brief.push_str("## User goals & confirmed constraints\n");
    write_goal_section(&mut brief, &completed);
    brief.push('\n');

    brief.push_str("## Key conclusions / decisions\n");
    write_decision_section(&mut brief, &completed);
    brief.push('\n');

    brief.push_str("## Referenced files, paths and commands\n");
    write_reference_section(&mut brief, &completed);
    brief.push('\n');

    brief.push_str("## Open items / unresolved questions\n");
    write_open_item_section(&mut brief, &completed);
    brief.push('\n');

    brief.push_str("## Artifacts\n");
    write_artifact_section(&mut brief, artifacts);
    brief.push('\n');

    brief.push_str("## Chronological turn digest\n");
    write_digest_section(&mut brief, &completed);

    truncate_brief_to_budget(brief)
}

/// Collapse one message to a single bounded line.
fn brief_excerpt(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let mut excerpt: String = collapsed.chars().take(max_chars).collect();
    if collapsed.chars().count() > max_chars {
        excerpt.push('…');
    }
    excerpt
}

fn write_goal_section(brief: &mut String, completed: &[&Turn]) {
    let mut seen = HashSet::new();
    let mut listed = 0usize;
    let mut bytes = 0usize;
    for turn in completed {
        let item = brief_excerpt(&turn.user_message.text, BRIEF_GOAL_CHARS);
        if item.is_empty() || !seen.insert(item.clone()) {
            continue;
        }
        let cost = item.len() + 3;
        if listed >= BRIEF_GOAL_LIMIT || bytes + cost > BRIEF_GOAL_BYTES {
            break;
        }
        brief.push_str("- ");
        brief.push_str(&item);
        brief.push('\n');
        bytes += cost;
        listed += 1;
    }
    if listed == 0 {
        brief.push_str("- (no completed user turns)\n");
    }
}

fn write_decision_section(brief: &mut String, completed: &[&Turn]) {
    let mut seen = HashSet::new();
    let mut listed = 0usize;
    let mut bytes = 0usize;
    for turn in completed {
        let Some(reply) = turn.assistant_message.as_deref() else {
            continue;
        };
        let item = brief_excerpt(reply, BRIEF_DECISION_CHARS);
        if item.is_empty() || !seen.insert(item.clone()) {
            continue;
        }
        let cost = item.len() + 3;
        if listed >= BRIEF_DECISION_LIMIT || bytes + cost > BRIEF_DECISION_BYTES {
            break;
        }
        brief.push_str("- ");
        brief.push_str(&item);
        brief.push('\n');
        bytes += cost;
        listed += 1;
    }
    if listed == 0 {
        brief.push_str("- (no completed assistant conclusions)\n");
    }
}

/// Trim surrounding punctuation from one candidate token while keeping path structure intact.
fn trim_reference_token(token: &str) -> &str {
    token.trim_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '，'
                    | '。'
                    | '；'
                    | '：'
                    | '、'
                    | '（'
                    | '）'
            )
    })
}

/// Collect backticked spans, slash-bearing tokens and `cargo …` commands from one text.
fn collect_reference_candidates(text: &str, candidates: &mut Vec<String>) {
    let mut start: Option<usize> = None;
    for (index, ch) in text.char_indices() {
        if ch == '`' {
            if let Some(begin) = start.take() {
                let span = text[begin..index].trim();
                if !span.is_empty() {
                    candidates.push(span.to_owned());
                }
            } else {
                start = Some(index + 1);
            }
        }
    }
    for line in text.lines() {
        for raw in line.split_whitespace() {
            let token = trim_reference_token(raw);
            if token.len() >= 2 && token.contains('/') {
                candidates.push(token.to_owned());
            }
        }
        let lower = line.to_ascii_lowercase();
        if let Some(position) = lower.find("cargo ") {
            let command = line[position..]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !command.is_empty() {
                candidates.push(command);
            }
        }
    }
}

fn write_reference_section(brief: &mut String, completed: &[&Turn]) {
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for turn in completed {
        collect_reference_candidates(&turn.user_message.text, &mut candidates);
        if let Some(reply) = turn.assistant_message.as_deref() {
            collect_reference_candidates(reply, &mut candidates);
        }
    }
    let mut listed = 0usize;
    let mut bytes = 0usize;
    for candidate in candidates {
        let collapsed = candidate.split_whitespace().collect::<Vec<_>>().join(" ");
        let item = brief_excerpt(&collapsed, BRIEF_REFERENCE_CHARS);
        if item.is_empty() || !seen.insert(item.clone()) {
            continue;
        }
        let cost = item.len() + 3;
        if listed >= BRIEF_REFERENCE_LIMIT || bytes + cost > BRIEF_REFERENCE_BYTES {
            break;
        }
        brief.push_str("- ");
        brief.push_str(&item);
        brief.push('\n');
        bytes += cost;
        listed += 1;
    }
    if listed == 0 {
        brief.push_str("- (none extracted)\n");
    }
}

fn line_marks_open_item(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.contains("待确认")
        || line.contains("未决")
        || line.contains("???")
        || lower.contains("todo")
        || lower.contains("open question")
}

fn write_open_item_section(brief: &mut String, completed: &[&Turn]) {
    let mut seen = HashSet::new();
    let mut listed = 0usize;
    let mut bytes = 0usize;
    'turns: for turn in completed {
        let Some(reply) = turn.assistant_message.as_deref() else {
            continue;
        };
        for line in reply.lines() {
            if !line_marks_open_item(line) {
                continue;
            }
            let item = brief_excerpt(line, BRIEF_OPEN_ITEM_CHARS);
            if item.is_empty() || !seen.insert(item.clone()) {
                continue;
            }
            let cost = item.len() + 3;
            if listed >= BRIEF_OPEN_ITEM_LIMIT || bytes + cost > BRIEF_OPEN_ITEM_BYTES {
                break 'turns;
            }
            brief.push_str("- ");
            brief.push_str(&item);
            brief.push('\n');
            bytes += cost;
            listed += 1;
        }
    }
    if listed == 0 {
        brief.push_str("- (none recorded)\n");
    }
}

fn write_artifact_section(brief: &mut String, artifacts: &[ThreadArtifact]) {
    let mut listed = 0usize;
    let mut bytes = 0usize;
    for artifact in artifacts {
        let title = artifact.title.trim();
        let title = if title.is_empty() {
            artifact.path.trim()
        } else {
            title
        };
        let source = if artifact.source_worker_id.is_some() {
            let worker = artifact
                .source_worker_id
                .as_deref()
                .map(str::trim)
                .unwrap_or_default();
            format!(
                " — worker: {}",
                if worker.is_empty() {
                    "(unknown)"
                } else {
                    worker
                }
            )
        } else {
            String::new()
        };
        let line = format!(
            "- {title} — kind: {} — path: {} — artifact_id: {} — pinned: {}{source}",
            artifact.kind.as_str(),
            artifact.path.trim(),
            artifact.artifact_id.trim(),
            if artifact.pinned { "yes" } else { "no" },
        );
        let cost = line.len() + 1;
        if bytes + cost > BRIEF_ARTIFACTS_BYTES {
            let omitted = artifacts.len() - listed;
            brief.push_str(&format!(
                "- … {omitted} more artifact(s) omitted from this brief\n"
            ));
            return;
        }
        brief.push_str(&line);
        brief.push('\n');
        bytes += cost;
        listed += 1;
    }
    if listed == 0 {
        brief.push_str("- (none)\n");
    }
}

fn write_digest_section(brief: &mut String, completed: &[&Turn]) {
    if completed.is_empty() {
        brief.push_str("- (no completed turns)\n");
        return;
    }
    let mut entries: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    for turn in completed.iter().rev() {
        let user = brief_excerpt(&turn.user_message.text, BRIEF_DIGEST_CHARS);
        let user = if user.is_empty() {
            "(empty message)".to_owned()
        } else {
            user
        };
        let assistant = match turn.assistant_message.as_deref() {
            Some(reply) => {
                let excerpt = brief_excerpt(reply, BRIEF_DIGEST_CHARS);
                if excerpt.is_empty() {
                    "(no assistant reply)".to_owned()
                } else {
                    excerpt
                }
            }
            None => "(no assistant reply)".to_owned(),
        };
        let entry = format!(
            "- Turn {}\n  - user: {}\n  - assistant: {}\n",
            turn.ordinal, user, assistant
        );
        if bytes + entry.len() > BRIEF_DIGEST_BYTES && !entries.is_empty() {
            break;
        }
        bytes += entry.len();
        entries.push(entry);
    }
    let omitted = completed.len().saturating_sub(entries.len());
    if omitted > 0 {
        brief.push_str(&format!(
            "- … {omitted} earlier turn(s) omitted from the digest; the extracted sections above still cover every completed turn\n"
        ));
    }
    for entry in entries.iter().rev() {
        brief.push_str(entry);
    }
}

fn truncate_brief_to_budget(mut brief: String) -> String {
    if brief.len() <= ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES {
        return brief;
    }
    let limit =
        ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES.saturating_sub(HANDOFF_BRIEF_TRUNCATION_MARKER.len());
    let mut end = limit.min(brief.len());
    while end > 0 && !brief.is_char_boundary(end) {
        end -= 1;
    }
    brief.truncate(end);
    brief.push_str(HANDOFF_BRIEF_TRUNCATION_MARKER);
    brief
}

/// Generate a commit message for a working-tree diff.
///
/// A diff with no changed content is refused because there is nothing to describe; otherwise a
/// generator failure still yields a Conventional-Commit-shaped message derived from the diff.
pub async fn generate_commit_message(
    provider: &dyn ProviderAdapter,
    diff: &str,
    timeout: Duration,
) -> Result<(String, TextGenerationSource), CoreError> {
    if diff.trim().is_empty() {
        return Err(CoreError::InvalidState(
            "a commit message needs a non-empty diff".to_owned(),
        ));
    }
    let prompt = format!(
        "Write one Conventional Commits message for this diff. Reply with the message only.\n\n\
         {diff}"
    );
    match request(
        Some(provider),
        LightweightKind::CommitMessage,
        prompt,
        timeout,
    )
    .await
    {
        Some(message) => Ok((message, TextGenerationSource::ProviderFast)),
        None => Ok((
            fallback_commit_message(diff),
            TextGenerationSource::LocalFallback,
        )),
    }
}

/// Derive a Conventional-Commit-shaped message from the diff's changed-file and line counts.
fn fallback_commit_message(diff: &str) -> String {
    let files = diff
        .lines()
        .filter(|line| line.starts_with("diff --git "))
        .count()
        .max(1);
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    format!("chore: update {files} file(s) (+{added}/-{removed})")
}

#[cfg(test)]
mod tests {
    use braid_protocol::agent_team::{ThreadArtifact, ThreadArtifactKind, ThreadArtifactSource};
    use braid_protocol::domain::{Turn, TurnStatus, UserMessage, Workspace};

    use super::{
        ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES, build_orchestrator_handoff_brief,
        derive_prompt_title, derive_title,
    };

    fn completed_turn(ordinal: i64, user: &str, assistant: Option<&str>) -> Turn {
        Turn {
            turn_id: format!("turn-{ordinal}"),
            thread_id: "thread-1".to_owned(),
            ordinal,
            status: TurnStatus::Completed,
            user_message: UserMessage {
                text: user.to_owned(),
                attachments: Vec::new(),
            },
            assistant_message: assistant.map(str::to_owned),
            ..Turn::default()
        }
    }

    fn sample_artifact(index: usize) -> ThreadArtifact {
        ThreadArtifact {
            artifact_id: format!("artifact-{index}"),
            thread_id: "thread-1".to_owned(),
            path: format!("docs/plan-{index}.md"),
            title: format!("Plan {index}"),
            kind: ThreadArtifactKind::Plan,
            source: ThreadArtifactSource::AgentWorker,
            source_worker_id: Some("worker-1".to_owned()),
            pinned: index == 0,
            created_at: index as i64,
            updated_at: index as i64,
        }
    }

    #[test]
    fn orchestrator_brief_contains_header_goals_workspace_and_artifacts() {
        let turns = vec![
            completed_turn(
                1,
                "Add the orchestrator handoff brief for crates/braid-core.",
                Some(
                    "Decision: build it in handoff.rs and verify with `cargo test -p braid-core`. \
                     TODO: confirm the 16 KiB cap.",
                ),
            ),
            // Non-completed turns must not appear in the brief.
            Turn {
                turn_id: "turn-failed".to_owned(),
                thread_id: "thread-1".to_owned(),
                ordinal: 2,
                status: TurnStatus::Failed,
                user_message: UserMessage {
                    text: "SECRET_FAILED_TURN_GOAL".to_owned(),
                    attachments: Vec::new(),
                },
                ..Turn::default()
            },
        ];
        let artifacts = vec![sample_artifact(0)];
        let workspace = Workspace {
            branch_name: "feature/handoff".to_owned(),
            worktree_path: "/tmp/worktree/handoff".to_owned(),
            base_branch: Some("main".to_owned()),
            ..Workspace::default()
        };

        let brief = build_orchestrator_handoff_brief(&turns, &artifacts, Some(&workspace));

        assert!(brief.contains("Conversation Handoff Brief — Orchestrator Takeover"));
        assert!(brief.contains("earlier history is preserved"));
        assert!(brief.contains("branch: feature/handoff"));
        assert!(brief.contains("worktree: /tmp/worktree/handoff"));
        assert!(brief.contains("base branch: main"));
        assert!(brief.contains("Add the orchestrator handoff brief for crates/braid-core."));
        assert!(brief.contains("Decision: build it in handoff.rs"));
        assert!(brief.contains("crates/braid-core"));
        assert!(brief.contains("cargo test -p braid-core"));
        assert!(brief.contains("TODO: confirm the 16 KiB cap."));
        assert!(brief.contains("Plan 0"));
        assert!(brief.contains("kind: plan"));
        assert!(brief.contains("path: docs/plan-0.md"));
        assert!(brief.contains("artifact_id: artifact-0"));
        assert!(brief.contains("pinned: yes"));
        assert!(brief.contains("worker: worker-1"));
        assert!(brief.contains("Turn 1"));
        assert!(!brief.contains("SECRET_FAILED_TURN_GOAL"));
        assert!(!brief.contains("Turn 2"));
        assert!(brief.len() <= ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES);
    }

    #[test]
    fn orchestrator_brief_covers_many_turns_and_keeps_recent_digest() {
        let turns: Vec<Turn> = (1..=60)
            .map(|ordinal| {
                completed_turn(
                    ordinal,
                    &format!("Goal {ordinal}: update src/module-{ordinal}.rs for turn {ordinal}"),
                    Some(&format!(
                        "Conclusion {ordinal}: verified `cargo check -p braid-core` on \
                         src/module-{ordinal}.rs"
                    )),
                )
            })
            .collect();
        let brief = build_orchestrator_handoff_brief(&turns, &[], None);

        // Extracted sections reach beyond the digest budget and include early goals and paths.
        assert!(brief.contains("Goal 1: update src/module-1.rs"));
        assert!(brief.contains("src/module-1.rs"));
        // Most recent turns stay in the chronological digest with an omission marker.
        assert!(brief.contains("Turn 60"));
        assert!(brief.contains("earlier turn(s) omitted from the digest"));
        // Digest entries are chronological among the kept turns.
        let turn_60 = brief.find("Turn 60").expect("recent turn present");
        let turn_59 = brief.find("Turn 59").expect("previous turn present");
        assert!(turn_59 < turn_60);
        assert!(brief.len() <= ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES);
    }

    #[test]
    fn orchestrator_brief_stays_within_budget_for_huge_multibyte_input() {
        let huge = "超长输入🙂".repeat(2_000);
        let mut turns = vec![completed_turn(1, &huge, Some(&huge))];
        turns.push(completed_turn(
            2,
            &format!("见 `{huge}/path`"),
            Some("结论：待确认"),
        ));
        let mut artifacts = Vec::new();
        for index in 0..200 {
            let mut artifact = sample_artifact(index);
            artifact.path = format!("{huge}/artifact-{index}.md");
            artifact.title = huge.clone();
            artifacts.push(artifact);
        }
        let workspace = Workspace {
            branch_name: huge.clone(),
            worktree_path: huge.clone(),
            base_branch: Some(huge.clone()),
            ..Workspace::default()
        };

        let brief = build_orchestrator_handoff_brief(&turns, &artifacts, Some(&workspace));

        assert!(
            brief.len() <= ORCHESTRATOR_HANDOFF_BRIEF_MAX_BYTES,
            "brief must stay within 16 KiB, got {} bytes",
            brief.len()
        );
        assert!(brief.contains("truncated to 16 KiB"));
        assert!(std::str::from_utf8(brief.as_bytes()).is_ok());
    }

    #[test]
    fn orchestrator_brief_without_turns_or_workspace_is_still_structured() {
        let brief = build_orchestrator_handoff_brief(&[], &[], None);
        assert!(brief.contains("Conversation Handoff Brief — Orchestrator Takeover"));
        assert!(brief.contains("no workspace recorded"));
        assert!(brief.contains("none"));
    }

    #[test]
    fn derives_a_chinese_colon_prefixed_claim() {
        let title = derive_title("会话标题：本地生成，不额外调用模型\n\n更多细节");
        assert_eq!(title, "会话标题");
    }

    #[test]
    fn derives_an_english_first_sentence() {
        let title = derive_title("Fix the flaky checkpoint tests. Then update the docs.");
        assert_eq!(title, "Fix the flaky checkpoint tests");
    }

    #[test]
    fn skips_a_leading_fenced_code_block() {
        let title = derive_title("```rust\nfn main() {}\n```\n\nDerived from the reply body");
        assert_eq!(title, "Derived from the reply body");
    }

    #[test]
    fn strips_markdown_and_heading_noise() {
        let title =
            derive_title("## Heading\n\n**Bold** and `code` [label](https://example.com)\n---");
        assert_eq!(title, "Bold and code label");
    }

    #[test]
    fn empty_or_markup_only_reply_has_no_title() {
        assert_eq!(derive_title("   \n\t"), "");
        assert_eq!(derive_title("```\ncode only\n```"), "");
        assert_eq!(derive_title("---\n***"), "");
    }

    #[test]
    fn strips_chinese_acknowledgment_and_action_openers() {
        let title = derive_title("好的，我来处理这个问题。另外补充说明");
        assert_eq!(title, "处理这个问题");
    }

    #[test]
    fn strips_an_english_acknowledgment_opener() {
        let title = derive_title("Sure, here is the fix. More detail");
        assert_eq!(title, "here is the fix");
    }

    #[test]
    fn skips_a_completion_status_line_for_the_next_prose_line() {
        let title = derive_title("已完成。\n\n修复了会话标题的占位符");
        assert_eq!(title, "修复了会话标题的占位符");
    }

    #[test]
    fn skips_a_bare_done_line_for_the_next_prose_line() {
        let title = derive_title("Done.\n\nFixed the parser regression");
        assert_eq!(title, "Fixed the parser regression");
    }

    #[test]
    fn keeps_an_opener_prefix_that_is_part_of_a_word() {
        assert_eq!(
            derive_title("好的方法能解决这个问题"),
            "好的方法能解决这个问题"
        );
        assert_eq!(derive_title("Donegal is a county"), "Donegal is a county");
    }

    #[test]
    fn prompt_title_derives_short_english_and_chinese_prompts() {
        assert_eq!(derive_prompt_title("hi"), "hi");
        assert_eq!(derive_prompt_title("测试"), "测试");
    }

    #[test]
    fn prompt_title_keeps_acknowledgment_only_and_short_prompts() {
        assert_eq!(derive_prompt_title("OK"), "OK");
        assert_eq!(derive_prompt_title("Sure."), "Sure");
        assert_eq!(derive_prompt_title("好的"), "好的");
    }

    #[test]
    fn prompt_title_falls_back_for_code_and_markup_only_prompts() {
        assert_eq!(
            derive_prompt_title("```rust\nfn main() {}\n```"),
            "fn main() {}"
        );
        assert_eq!(derive_prompt_title("```\ncode only\n```"), "code only");
        assert_eq!(derive_prompt_title("---\n***"), "---");
        assert_eq!(derive_prompt_title("**hi**"), "hi");
    }

    #[test]
    fn prompt_title_never_returns_the_placeholder() {
        for input in [
            "New Thread",
            "New Thread.",
            "**New Thread**",
            "- New Thread",
            "1. New Thread",
        ] {
            let title = derive_prompt_title(input);
            assert!(
                !title.is_empty(),
                "placeholder variant {input:?} must yield a title"
            );
            assert_ne!(
                title, "New Thread",
                "placeholder variant {input:?} must not yield the placeholder"
            );
            assert_eq!(title, "New Thread prompt");
        }
    }

    #[test]
    fn prompt_title_is_empty_for_whitespace_only_text() {
        assert_eq!(derive_prompt_title(""), "");
        assert_eq!(derive_prompt_title("   \n\t"), "");
    }
}
