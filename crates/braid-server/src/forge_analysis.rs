//! Bounded structured analysis for pull request pre-review and issue research.
//!
//! The host offers the prompt to a provider's lightweight text path when one is configured and
//! returns valid JSON; any missing, slow, unsupported or malformed provider answer degrades to a
//! deterministic local analysis derived from the bounded forge context. The reported
//! `provider_id` always names the source that actually produced the result.

use std::fmt::Write as _;
use std::sync::Arc;

use braid_core::ports::{
    ForgeIssueContext, ForgePullRequestCheck, ForgePullRequestContext, LightweightKind,
    LightweightRequest, ProviderAdapter,
};
use braid_core::text::sanitize_and_bound;
use braid_protocol::http::{ForgeAnalysisRunner, PrereviewResult, ResearchResult};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::state::ServerState;

/// Provider identifier reported when deterministic local analysis produced the result.
pub(crate) const LOCAL_ANALYSIS_PROVIDER: &str = "local";
/// Byte ceiling for one analysis prompt.
const MAX_ANALYSIS_PROMPT_BYTES: usize = 24 * 1024;
/// Byte ceiling for the diff excerpt included in a prompt.
const MAX_PROMPT_DIFF_BYTES: usize = 12 * 1024;
/// Byte ceiling for the body excerpt included in a prompt.
const MAX_PROMPT_BODY_BYTES: usize = 4 * 1024;
/// Byte ceiling for one result summary.
const MAX_RESULT_SUMMARY_BYTES: usize = 4096;
/// Byte ceiling for one short result text field.
const MAX_RESULT_TEXT_BYTES: usize = 1024;
/// Largest focus, plan, risk or split item list kept in a result.
const MAX_RESULT_ITEMS: usize = 20;
/// Largest file path list kept in a result.
const MAX_RESULT_FILE_ITEMS: usize = 200;
/// Byte ceiling for one result list item.
const MAX_RESULT_ITEM_BYTES: usize = 512;

/// One completed analysis together with the source that produced it.
pub(crate) struct Analysis<T> {
    pub(crate) result: T,
    pub(crate) provider_id: String,
}

/// Return the requested provider id when it is non-empty and not registered on this host.
pub(crate) fn invalid_runner_provider(
    state: &ServerState,
    runner: Option<&ForgeAnalysisRunner>,
) -> Option<String> {
    let provider_id = runner?.provider_id.as_deref()?.trim();
    if provider_id.is_empty() || state.providers.get(provider_id).is_some() {
        return None;
    }
    Some(provider_id.to_owned())
}

/// Produce a structured pre-review of one pull request.
pub(crate) async fn prereview(
    state: &ServerState,
    runner: Option<&ForgeAnalysisRunner>,
    context: &ForgePullRequestContext,
) -> Analysis<PrereviewResult> {
    let prompt = prereview_prompt(context);
    if let Some((result, provider_id)) =
        request_json::<PrereviewResult>(state, runner, LightweightKind::Prereview, prompt).await
    {
        return Analysis {
            result: bound_prereview(result),
            provider_id,
        };
    }
    Analysis {
        result: bound_prereview(local_prereview(context)),
        provider_id: LOCAL_ANALYSIS_PROVIDER.to_owned(),
    }
}

/// Produce structured implementation research for one issue.
pub(crate) async fn research(
    state: &ServerState,
    runner: Option<&ForgeAnalysisRunner>,
    context: &ForgeIssueContext,
) -> Analysis<ResearchResult> {
    let prompt = research_prompt(context);
    if let Some((result, provider_id)) =
        request_json::<ResearchResult>(state, runner, LightweightKind::Research, prompt).await
    {
        return Analysis {
            result: bound_research(result),
            provider_id,
        };
    }
    Analysis {
        result: bound_research(local_research(context)),
        provider_id: LOCAL_ANALYSIS_PROVIDER.to_owned(),
    }
}

fn candidate_provider(
    state: &ServerState,
    runner: Option<&ForgeAnalysisRunner>,
) -> Option<(String, Arc<dyn ProviderAdapter>)> {
    let requested = runner
        .and_then(|runner| runner.provider_id.as_deref())
        .map(str::trim)
        .filter(|provider_id| !provider_id.is_empty());
    let provider_id = match requested {
        Some(provider_id) => provider_id.to_owned(),
        None => state
            .providers
            .summaries()
            .into_iter()
            .map(|summary| summary.provider_id)
            .next()?,
    };
    let provider = state.providers.get(&provider_id)?;
    Some((provider_id, provider))
}

async fn request_json<T: DeserializeOwned>(
    state: &ServerState,
    runner: Option<&ForgeAnalysisRunner>,
    kind: LightweightKind,
    prompt: String,
) -> Option<(T, String)> {
    let (provider_id, provider) = candidate_provider(state, runner)?;
    let request = LightweightRequest {
        kind,
        prompt,
        model: None,
        timeout: state.lightweight_generation_timeout,
    };
    match tokio::time::timeout(
        state.lightweight_generation_timeout,
        provider.generate_lightweight(request),
    )
    .await
    {
        Ok(Ok(text)) => parse_model_json::<T>(&text).map(|result| (result, provider_id)),
        _ => None,
    }
}

fn parse_model_json<T: DeserializeOwned>(text: &str) -> Option<T> {
    let trimmed = text.trim();
    if let Ok(parsed) = serde_json::from_str::<T>(trimmed) {
        return Some(parsed);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<T>(&trimmed[start..=end]).ok()
}

fn prereview_prompt(context: &ForgePullRequestContext) -> String {
    let mut prompt = String::from(
        "Review this GitHub pull request and reply with one JSON object only, matching \
         {\"risk\":\"low|medium|high\",\"summary\":\"...\",\"files\":[\"...\"],\
         \"ci_note\":\"...\",\"focus\":[\"...\"]}.\n\n",
    );
    let _ = writeln!(prompt, "Title: {}", context.title);
    let _ = writeln!(
        prompt,
        "Branches: {} -> {}",
        context.head_branch, context.base_branch
    );
    let _ = writeln!(prompt, "State: {:?}", context.state);
    let _ = writeln!(
        prompt,
        "Changes: {} file(s), +{} / -{}",
        context.changed_files, context.additions, context.deletions
    );
    if !context.checks.is_empty() {
        prompt.push_str("CI checks:\n");
        for check in &context.checks {
            let _ = writeln!(prompt, "- {}: {}", check.name, check.status);
        }
    }
    if !context.body.trim().is_empty() {
        prompt.push_str("Description:\n");
        prompt.push_str(&sanitize_and_bound(&context.body, MAX_PROMPT_BODY_BYTES));
        prompt.push('\n');
    }
    if !context.files.is_empty() {
        prompt.push_str("Changed files:\n");
        for file in &context.files {
            let _ = writeln!(
                prompt,
                "- {} (+{}/-{})",
                file.path, file.additions, file.deletions
            );
        }
    }
    if !context.diff.trim().is_empty() {
        prompt.push_str("Diff:\n");
        prompt.push_str(&sanitize_and_bound(&context.diff, MAX_PROMPT_DIFF_BYTES));
        prompt.push('\n');
    }
    sanitize_and_bound(&prompt, MAX_ANALYSIS_PROMPT_BYTES)
}

fn research_prompt(context: &ForgeIssueContext) -> String {
    let mut prompt = String::from(
        "Research this GitHub issue and reply with one JSON object only, matching \
         {\"feasible\":\"likely|needs_info|unlikely\",\"summary\":\"...\",\"files\":[\"...\"],\
         \"plan\":[\"...\"],\"risks\":[\"...\"],\"split\":[\"...\"],\
         \"estimate\":\"small|medium|large\"}.\n\n",
    );
    let _ = writeln!(prompt, "Issue #{}: {}", context.number, context.title);
    let _ = writeln!(prompt, "State: {}", context.state);
    if !context.labels.is_empty() {
        let _ = writeln!(prompt, "Labels: {}", context.labels.join(", "));
    }
    if !context.body.trim().is_empty() {
        prompt.push_str("Description:\n");
        prompt.push_str(&sanitize_and_bound(&context.body, MAX_PROMPT_BODY_BYTES));
        prompt.push('\n');
    }
    if !context.comments.is_empty() {
        prompt.push_str("Comments:\n");
        for comment in &context.comments {
            let _ = writeln!(
                prompt,
                "- {}: {}",
                comment.author,
                sanitize_and_bound(&comment.body, MAX_PROMPT_BODY_BYTES / 4)
            );
        }
    }
    sanitize_and_bound(&prompt, MAX_ANALYSIS_PROMPT_BYTES)
}

fn bound_prereview(result: PrereviewResult) -> PrereviewResult {
    PrereviewResult {
        risk: sanitize_and_bound(result.risk.trim(), 64),
        summary: sanitize_and_bound(result.summary.trim(), MAX_RESULT_SUMMARY_BYTES),
        files: bound_list(result.files, MAX_RESULT_FILE_ITEMS, MAX_RESULT_ITEM_BYTES),
        ci_note: sanitize_and_bound(result.ci_note.trim(), MAX_RESULT_TEXT_BYTES),
        focus: bound_list(result.focus, MAX_RESULT_ITEMS, MAX_RESULT_ITEM_BYTES),
    }
}

fn bound_research(result: ResearchResult) -> ResearchResult {
    ResearchResult {
        feasible: sanitize_and_bound(result.feasible.trim(), 64),
        summary: sanitize_and_bound(result.summary.trim(), MAX_RESULT_SUMMARY_BYTES),
        files: bound_list(result.files, MAX_RESULT_FILE_ITEMS, MAX_RESULT_ITEM_BYTES),
        plan: bound_list(result.plan, MAX_RESULT_ITEMS, MAX_RESULT_ITEM_BYTES),
        risks: bound_list(result.risks, MAX_RESULT_ITEMS, MAX_RESULT_ITEM_BYTES),
        split: bound_list(result.split, MAX_RESULT_ITEMS, MAX_RESULT_ITEM_BYTES),
        estimate: sanitize_and_bound(result.estimate.trim(), 64),
    }
}

fn bound_list(items: Vec<String>, max_items: usize, max_bytes: usize) -> Vec<String> {
    items
        .into_iter()
        .map(|item| sanitize_and_bound(item.trim(), max_bytes))
        .filter(|item| !item.is_empty())
        .take(max_items)
        .collect()
}

fn excerpt(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}

fn local_prereview(context: &ForgePullRequestContext) -> PrereviewResult {
    let files = if context.files.is_empty() {
        diff_paths(&context.diff)
    } else {
        context.files.iter().map(|file| file.path.clone()).collect()
    };
    let changed = context.changed_files.max(files.len() as i64).max(0);
    let total_changes = context
        .additions
        .saturating_abs()
        .saturating_add(context.deletions.saturating_abs());
    let sensitive = files.iter().any(|path| {
        let lower = path.to_ascii_lowercase();
        lower.contains("migration")
            || lower.contains("schema")
            || lower.contains("auth")
            || lower.starts_with("crates/braid-core/")
            || lower.ends_with(".sql")
    });
    let risk = if changed > 20 || total_changes > 800 || (sensitive && total_changes > 100) {
        "high"
    } else if changed > 5 || total_changes > 200 || sensitive {
        "medium"
    } else {
        "low"
    };
    let title = context.title.trim();
    let mut summary = if title.is_empty() {
        format!(
            "Pull request #{} changes {changed} file(s), +{}/-{} ({} → {}).",
            context.number,
            context.additions,
            context.deletions,
            context.head_branch,
            context.base_branch
        )
    } else {
        format!(
            "{title} — {changed} file(s), +{}/-{} ({} → {}).",
            context.additions, context.deletions, context.head_branch, context.base_branch
        )
    };
    let body = context.body.trim();
    if !body.is_empty() {
        summary.push(' ');
        summary.push_str(&excerpt(body, 240));
    }

    let (failed, pending, passing) = check_buckets(&context.checks);
    let ci_note = if context.checks.is_empty() {
        "No CI checks reported.".to_owned()
    } else if !failed.is_empty() {
        format!(
            "CI: {} failing ({}); {passing} passing.",
            failed.len(),
            joined_preview(&failed)
        )
    } else if !pending.is_empty() {
        format!(
            "CI: {} pending ({}); {passing} passing.",
            pending.len(),
            joined_preview(&pending)
        )
    } else {
        format!("CI: {passing}/{} checks passing.", context.checks.len())
    };

    let mut focus = Vec::new();
    for name in failed.iter().take(3) {
        focus.push(format!("Resolve failing CI check: {name}"));
    }
    let mut ranked = context.files.clone();
    ranked.sort_by(|left, right| {
        let left_weight = left.additions.saturating_add(left.deletions);
        let right_weight = right.additions.saturating_add(right.deletions);
        right_weight
            .cmp(&left_weight)
            .then_with(|| left.path.cmp(&right.path))
    });
    for file in ranked.iter().take(5) {
        focus.push(format!(
            "Review {} (+{}/-{})",
            file.path, file.additions, file.deletions
        ));
    }
    if changed > 10 {
        focus.push(format!("Large change set: {changed} files"));
    }
    if body.is_empty() {
        focus.push("Pull request has no description; confirm the intended change.".to_owned());
    }
    if focus.is_empty() {
        focus.push("Inspect the diff before approving.".to_owned());
    }

    PrereviewResult {
        risk: risk.to_owned(),
        summary,
        files,
        ci_note,
        focus,
    }
}

fn local_research(context: &ForgeIssueContext) -> ResearchResult {
    let labels: Vec<String> = context
        .labels
        .iter()
        .map(|label| label.to_ascii_lowercase())
        .collect();
    let mut path_text = String::new();
    path_text.push_str(&context.title);
    path_text.push('\n');
    path_text.push_str(&context.body);
    for comment in &context.comments {
        path_text.push('\n');
        path_text.push_str(&comment.body);
    }
    let files = candidate_paths(&path_text);
    let body = context.body.trim();
    let body_chars = body.chars().count();
    let feasible = if body_chars < 20 {
        "needs_info"
    } else if labels
        .iter()
        .any(|label| label.contains("blocked") || label.contains("wontfix"))
    {
        "unlikely"
    } else {
        "likely"
    };
    let mut summary = format!("Issue #{}: {}", context.number, context.title.trim());
    if !body.is_empty() {
        summary.push_str(" — ");
        summary.push_str(&excerpt(body, 240));
    }
    if !context.comments.is_empty() {
        summary.push_str(&format!(" ({} comment(s))", context.comments.len()));
    }

    let mut plan = Vec::new();
    if !files.is_empty() {
        plan.push(format!(
            "Inspect {}",
            files.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
        ));
    } else {
        plan.push("Locate the code related to the issue".to_owned());
    }
    if context.comments.len() > 2 {
        plan.push("Review the discussion comments for constraints and decisions".to_owned());
    }
    plan.push("Implement the change described in the issue".to_owned());
    plan.push("Add or update tests covering the change".to_owned());
    plan.push("Run the relevant verification checks".to_owned());

    let mut risks = Vec::new();
    if body_chars < 20 {
        risks.push(
            "Issue description is brief; confirm acceptance criteria before implementation."
                .to_owned(),
        );
    }
    if context.comments.len() > 10 {
        risks.push(format!(
            "Large discussion ({} comments); summarize agreed decisions first.",
            context.comments.len()
        ));
    }
    if files.is_empty() {
        risks
            .push("Repository impact is unclear; inspect related files before editing.".to_owned());
    }
    if labels.iter().any(|label| label.contains("bug")) {
        risks.push("Bug fix: add a regression test for the reported behavior.".to_owned());
    }

    let split = if files.len() > 5 {
        vec![
            "Implement core changes".to_owned(),
            "Add or update tests".to_owned(),
            "Update docs".to_owned(),
            "Run verification".to_owned(),
        ]
    } else {
        vec![
            "Implement the change".to_owned(),
            "Add or update tests".to_owned(),
            "Run verification".to_owned(),
        ]
    };
    let estimate = if body_chars > 2000 || files.len() > 5 || context.comments.len() > 10 {
        "large"
    } else if body_chars > 400 || files.len() > 2 || context.comments.len() > 3 {
        "medium"
    } else {
        "small"
    };

    ResearchResult {
        feasible: feasible.to_owned(),
        summary,
        files,
        plan,
        risks,
        split,
        estimate: estimate.to_owned(),
    }
}

fn check_buckets(checks: &[ForgePullRequestCheck]) -> (Vec<String>, Vec<String>, usize) {
    let mut failed = Vec::new();
    let mut pending = Vec::new();
    let mut passing = 0usize;
    for check in checks {
        let status = check.status.to_ascii_lowercase();
        if matches!(
            status.as_str(),
            "failure" | "failed" | "error" | "timed_out" | "action_required" | "startup_failure"
        ) {
            failed.push(check.name.clone());
        } else if matches!(
            status.as_str(),
            "success" | "passed" | "neutral" | "skipped"
        ) {
            passing += 1;
        } else {
            pending.push(check.name.clone());
        }
    }
    (failed, pending, passing)
}

fn joined_preview(names: &[String]) -> String {
    let mut preview = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 3 {
        preview.push_str(", …");
    }
    preview
}

fn diff_paths(diff: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in diff.lines() {
        let Some(rest) = line.strip_prefix("diff --git ") else {
            continue;
        };
        let Some((_, target)) = rest.rsplit_once(" b/") else {
            continue;
        };
        if target.is_empty() || paths.iter().any(|existing| existing == target) {
            continue;
        }
        paths.push(target.to_owned());
    }
    paths
}

fn candidate_paths(text: &str) -> Vec<String> {
    const EXTENSIONS: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "json", "md", "toml", "yaml", "yml", "sql", "css", "html",
        "py", "go", "java", "sh",
    ];
    let mut paths: Vec<String> = Vec::new();
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|character: char| {
            matches!(
                character,
                '`' | '\''
                    | '"'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ','
                    | '.'
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '<'
                    | '>'
            )
        });
        if trimmed.is_empty()
            || trimmed.len() > 200
            || trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.contains('@')
        {
            continue;
        }
        let looks_like_path = trimmed.contains('/')
            || trimmed.rsplit_once('.').is_some_and(|(stem, extension)| {
                !stem.is_empty() && EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
            });
        if !looks_like_path || paths.iter().any(|existing| existing == trimmed) {
            continue;
        }
        paths.push(trimmed.to_owned());
        if paths.len() == 20 {
            break;
        }
    }
    paths
}

/// Hash a serialized context into a stable cache fingerprint.
pub(crate) fn context_fingerprint<T: serde::Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_paths_finds_paths_and_ignores_urls_and_noise() {
        let paths = candidate_paths(
            "Fix `src/app/App.tsx` and page.tsx. See https://example.com/a/b and e.g. version 1.2.3",
        );
        assert_eq!(paths, vec!["src/app/App.tsx", "page.tsx"]);
    }

    #[test]
    fn model_json_parses_plain_and_fenced_output() {
        let plain = parse_model_json::<PrereviewResult>(
            r#"{"risk":"low","summary":"ok","files":["a"],"ci_note":"none","focus":["read"]}"#,
        )
        .expect("plain JSON");
        assert_eq!(plain.risk, "low");
        let fenced = parse_model_json::<PrereviewResult>(
            "```json\n{\"risk\":\"high\",\"summary\":\"s\",\"files\":[],\"ci_note\":\"c\",\"focus\":[]}\n```",
        )
        .expect("fenced JSON");
        assert_eq!(fenced.risk, "high");
        assert!(parse_model_json::<PrereviewResult>("not json").is_none());
    }

    #[test]
    fn truncated_text_respects_utf8_boundaries() {
        let truncated = sanitize_and_bound("你好世界你好世界", 10);
        assert!(truncated.len() <= 10);
        assert!(truncated.ends_with('…'));
    }
}
