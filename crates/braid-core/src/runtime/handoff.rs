//! Short generated text and portable handoff summaries.
//!
//! Thread titles, cross-provider handoffs and commit messages all need a small amount of text that
//! a provider's fastest model can produce cheaply. Every generator here is bounded by a caller
//! supplied timeout and degrades to deterministic local text, so a slow, unavailable or failing
//! model never blocks a turn or leaves an empty artifact behind.

use std::time::Duration;

use braid_protocol::domain::Turn;
use braid_protocol::http::TextGenerationSource;

use crate::error::CoreError;
use crate::ports::{LightweightKind, LightweightRequest, ProviderAdapter};

/// Turns of prior context a handoff summary carries.
const HANDOFF_TURNS: usize = 6;
/// Characters kept from one user or assistant message inside a handoff summary.
const HANDOFF_EXCERPT_CHARS: usize = 400;
/// Characters kept from the first message line when deriving a title locally.
const TITLE_CHARS: usize = 60;

/// Ask a provider's fast model for `kind`, or `None` when it is unavailable, slow or empty.
async fn request(
    provider: Option<&dyn ProviderAdapter>,
    kind: LightweightKind,
    prompt: String,
    timeout: Duration,
) -> Option<String> {
    let provider = provider?;
    let request = LightweightRequest { kind, prompt };
    match tokio::time::timeout(timeout, provider.generate_lightweight(request)).await {
        Ok(Ok(text)) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        // A timeout, provider failure or empty answer all mean the deterministic fallback is used.
        _ => None,
    }
}

/// Generate a thread title, falling back to the first line of the first message.
pub async fn generate_title(
    provider: Option<&dyn ProviderAdapter>,
    text: &str,
    timeout: Duration,
) -> (String, TextGenerationSource) {
    let prompt = format!(
        "Write a concise thread title of at most eight words for this first message. \
         Reply with the title only.\n\n{text}"
    );
    match request(provider, LightweightKind::ThreadTitle, prompt, timeout).await {
        Some(title) => (title, TextGenerationSource::ProviderFast),
        None => (local_title(text), TextGenerationSource::LocalFallback),
    }
}

/// Derive a title from the first line of a message without asking a model.
fn local_title(text: &str) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    let title: String = first.chars().take(TITLE_CHARS).collect();
    if title.is_empty() {
        "New thread".to_owned()
    } else {
        title
    }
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
