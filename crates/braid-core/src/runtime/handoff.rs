//! Short generated text and portable handoff summaries.
//!
//! Cross-provider handoffs and commit messages need a small amount of text that a provider's
//! fastest model can produce cheaply. Thread titles are cheaper still: a thread's first completed
//! assistant reply already contains the subject, so the title is derived locally at zero token
//! cost. The model-backed generators are bounded by a caller supplied timeout and degrade to
//! deterministic local text, so a slow, unavailable or failing model never blocks a turn or leaves
//! an empty artifact behind.

use std::time::Duration;

use braid_protocol::domain::Turn;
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
    use super::{derive_prompt_title, derive_title};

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
