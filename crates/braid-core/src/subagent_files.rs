//! Changed-file projection for provider-native subagent runs.
//!
//! A child run streams its own bounded evidence items, and the host keeps only those items; the
//! parent projection deliberately carries no tool metadata. This module therefore reads one run's
//! own `kind = 'tool'` items, unwraps a truncated item from the blob store, parses the provider's
//! `"{name} {input}"` text and aggregates every write tool by path. Ownership is keyed by
//! `subagent_id` alone: a parent tool-call link can be wrong across threads, so it is never used to
//! guess which files belong to which run.

use std::collections::BTreeMap;

use braid_protocol::domain::{SubagentItem, SubagentItemKind, ToolCallCategory, ToolFileChange};
use serde_json::Value;
use sqlx::{Sqlite, Transaction};

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::runtime::tool_activity;
use crate::storage::Storage;

/// Largest unified-diff line count kept per file, matching the workbench's own bound.
pub const MAX_DIFF_LINES: usize = 120;

/// One write-tool invocation parsed out of a child item.
struct ParsedChange {
    path: String,
    additions: u32,
    deletions: u32,
    diff: String,
    is_new: bool,
}

/// Files one subagent run wrote, aggregated by path and ordered by path.
pub async fn changed_files_from_items(
    items: &[SubagentItem],
    blobs: &BlobStore,
) -> Vec<ToolFileChange> {
    let mut changes = Vec::new();
    for item in items {
        if item.kind != SubagentItemKind::Tool {
            continue;
        }
        let text = complete_item_text(item, blobs).await;
        collect_tool_text(&text, &mut changes);
    }
    aggregate(changes)
}

/// Files one subagent run wrote, read from storage.
pub async fn changed_files_for_subagent(
    storage: &Storage,
    blobs: &BlobStore,
    subagent_id: &str,
) -> Result<Vec<ToolFileChange>, CoreError> {
    let items = storage.list_subagent_tool_items(subagent_id).await?;
    Ok(changed_files_from_items(&items, blobs).await)
}

/// Files one subagent run wrote, read inside an in-flight command transaction.
pub async fn changed_files_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    blobs: &BlobStore,
    subagent_id: &str,
) -> Result<Vec<ToolFileChange>, CoreError> {
    let items = Storage::list_subagent_tool_items_in_tx(transaction, subagent_id).await?;
    Ok(changed_files_from_items(&items, blobs).await)
}

/// The item's full text, unmarshalling the spilled blob when the inline copy was truncated.
async fn complete_item_text(item: &SubagentItem, blobs: &BlobStore) -> String {
    if item.text_truncated
        && let Some(sha256) = item.blob_sha256.as_deref()
    {
        match blobs.get(sha256).await {
            Ok(bytes) => return String::from_utf8_lossy(&bytes).into_owned(),
            // A missing blob degrades to the bounded inline preview instead of failing the snapshot.
            Err(_) => return item.text.clone(),
        }
    }
    item.text.clone()
}

/// Splits `"{name} {input}"` and appends every write-tool change it names.
fn collect_tool_text(text: &str, into: &mut Vec<ParsedChange>) {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return;
    }
    let split = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let name = &trimmed[..split];
    let detail = trimmed[split..].trim();
    let normalized = normalize_name(name);
    if tool_activity::classify(name, &Value::Null).category != ToolCallCategory::FileChange {
        return;
    }
    let input = serde_json::from_str::<Value>(detail).ok();
    if let Some(value) = input.as_ref() {
        let creates_file = normalized == "createfile";
        let parsed = changes_from_json(value, creates_file);
        if !parsed.is_empty() {
            into.extend(parsed);
            return;
        }
    }
    if detail.contains("*** Begin Patch") || normalized == "applypatch" || normalized == "patch" {
        let parsed = changes_from_patch_text(detail);
        if !parsed.is_empty() {
            into.extend(parsed);
            return;
        }
    }
    if detail.contains("--- ") && detail.contains("+++ ") {
        into.extend(changes_from_unified_text(detail));
    }
}

/// Provider name with separators and case folded, as the classifier compares names.
fn normalize_name(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

/// Every write change a structured tool input names.
fn changes_from_json(value: &Value, creates_file: bool) -> Vec<ParsedChange> {
    let outer_path = file_path(value);
    let mut changes = Vec::new();

    if let Some(rows) = value.get("changes").and_then(Value::as_array) {
        for row in rows {
            if let Some(path) = file_path(row).or_else(|| outer_path.clone()) {
                changes.push(change_from_row(row, &path, creates_file));
            }
        }
        if !changes.is_empty() {
            return changes;
        }
    }

    if let Some(rows) = value.get("edits").and_then(Value::as_array) {
        for row in rows {
            if let Some(path) = file_path(row).or_else(|| outer_path.clone()) {
                changes.push(change_from_row(row, &path, creates_file));
            }
        }
        if !changes.is_empty() {
            return changes;
        }
    }

    if let Some(rows) = value.get("files").and_then(Value::as_array) {
        for row in rows {
            if let Some(path) = file_path(row) {
                changes.push(change_from_row(row, &path, creates_file));
            }
        }
        if !changes.is_empty() {
            return changes;
        }
    }

    if let Some(path) = outer_path {
        changes.push(change_from_row(value, &path, creates_file));
    }
    changes
}

/// One `changes[]`/`edits[]`/`files[]` row, falling back to the content shapes a write uses.
fn change_from_row(row: &Value, path: &str, creates_file: bool) -> ParsedChange {
    let old = string_field(row, &["oldString", "old_string", "oldText", "old_text"]);
    let new = string_field(row, &["newString", "new_string", "newText", "new_text"]);
    let content = string_field(row, &["content", "text", "newContent", "new_content"]);
    let explicit_diff = string_field(row, &["diff", "patch"]);
    let kind = string_field(row, &["kind", "type", "operation"]).unwrap_or_default();
    let creates = creates_file || matches!(kind, "add" | "create" | "created" | "new");
    let deletes = matches!(kind, "delete" | "deleted" | "remove");

    if let Some(old) = old
        && let Some(new) = new
    {
        let (diff, additions, deletions) = line_diff(path, old, new);
        return ParsedChange {
            path: path.to_owned(),
            additions,
            deletions,
            diff,
            is_new: false,
        };
    }
    if let Some(content) = content {
        let is_new = !deletes && creates;
        let (diff, additions) = new_file_diff(path, content, deletes, is_new);
        return ParsedChange {
            path: path.to_owned(),
            additions,
            deletions: 0,
            diff,
            is_new,
        };
    }
    if let Some(diff) = explicit_diff {
        let (additions, deletions) = count_diff_lines(diff);
        let additions = unsigned_field(row, "additions").unwrap_or(additions);
        let deletions = unsigned_field(row, "deletions").unwrap_or(deletions);
        return ParsedChange {
            path: path.to_owned(),
            additions,
            deletions,
            diff: bounded_diff(path, diff),
            is_new: !deletes && creates,
        };
    }
    ParsedChange {
        path: path.to_owned(),
        additions: unsigned_field(row, "additions").unwrap_or(0),
        deletions: unsigned_field(row, "deletions").unwrap_or(0),
        diff: String::new(),
        is_new: creates,
    }
}

/// First path-looking field of a structured tool input.
fn file_path(value: &Value) -> Option<String> {
    string_field(
        value,
        &[
            "path",
            "Path",
            "filePath",
            "file_path",
            "filename",
            "TargetFile",
            "AbsolutePath",
        ],
    )
    .map(str::to_owned)
}

fn string_field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    })
}

fn unsigned_field(value: &Value, key: &str) -> Option<u32> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
}

/// Parses the `*** Begin Patch` sections apply-patch tools emit as their input text.
fn changes_from_patch_text(text: &str) -> Vec<ParsedChange> {
    let mut changes = Vec::new();
    let mut current: Option<(String, bool, bool, Vec<String>)> = None;
    for line in text.replace("\r\n", "\n").lines() {
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            flush_patch(&mut current, &mut changes);
            current = Some((path.trim().to_owned(), true, false, Vec::new()));
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Update File: ") {
            flush_patch(&mut current, &mut changes);
            current = Some((path.trim().to_owned(), false, false, Vec::new()));
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Delete File: ") {
            flush_patch(&mut current, &mut changes);
            current = Some((path.trim().to_owned(), false, true, Vec::new()));
            continue;
        }
        if line.starts_with("*** End Patch") {
            flush_patch(&mut current, &mut changes);
            continue;
        }
        if let Some((_, _, _, lines)) = current.as_mut() {
            lines.push(line.to_owned());
        }
    }
    flush_patch(&mut current, &mut changes);
    changes
}

fn flush_patch(
    current: &mut Option<(String, bool, bool, Vec<String>)>,
    changes: &mut Vec<ParsedChange>,
) {
    let Some((path, is_new, deletes, lines)) = current.take() else {
        return;
    };
    let (additions, deletions) = lines.iter().fold((0u32, 0u32), |(adds, dels), line| {
        if line.starts_with('+') {
            (adds.saturating_add(1), dels)
        } else if line.starts_with('-') {
            (adds, dels.saturating_add(1))
        } else {
            (adds, dels)
        }
    });
    let mut rendered = Vec::with_capacity(lines.len() + 2);
    rendered.push(if is_new {
        "--- /dev/null".to_owned()
    } else {
        format!("--- a/{path}")
    });
    rendered.push(if deletes {
        "+++ /dev/null".to_owned()
    } else {
        format!("+++ b/{path}")
    });
    for line in lines {
        if line.starts_with('\\') {
            continue;
        }
        rendered.push(line);
    }
    changes.push(ParsedChange {
        path,
        additions,
        deletions,
        diff: cap_lines(rendered),
        is_new,
    });
}

/// Parses a pre-formatted unified diff text into one change per target file.
fn changes_from_unified_text(text: &str) -> Vec<ParsedChange> {
    let mut changes = Vec::new();
    let mut current: Option<(String, Vec<String>, u32, u32)> = None;
    for line in text.replace("\r\n", "\n").lines() {
        if let Some(target) = line.strip_prefix("+++ ") {
            if let Some((path, body, additions, deletions)) = current.take() {
                changes.push(unified_change(path, body, additions, deletions));
            }
            current = Some((diff_target(target), vec![line.to_owned()], 0, 0));
            continue;
        }
        if let Some((_, body, additions, deletions)) = current.as_mut() {
            body.push(line.to_owned());
            if line.starts_with('+') {
                *additions = additions.saturating_add(1);
            } else if line.starts_with('-') {
                *deletions = deletions.saturating_add(1);
            }
        }
    }
    if let Some((path, body, additions, deletions)) = current {
        changes.push(unified_change(path, body, additions, deletions));
    }
    changes
}

fn unified_change(path: String, body: Vec<String>, additions: u32, deletions: u32) -> ParsedChange {
    let mut rendered = Vec::with_capacity(body.len() + 2);
    rendered.push(format!("--- a/{path}"));
    rendered.push(format!("+++ b/{path}"));
    rendered.extend(body.into_iter().skip(1));
    ParsedChange {
        path,
        additions,
        deletions,
        diff: cap_lines(rendered),
        is_new: false,
    }
}

/// Target path of a unified diff `+++` header, without its `a/` or `b/` prefix.
fn diff_target(header: &str) -> String {
    let trimmed = header.trim().trim_start_matches("+++ ").trim();
    trimmed
        .strip_prefix("b/")
        .or_else(|| trimmed.strip_prefix("a/"))
        .unwrap_or(trimmed)
        .to_owned()
}

/// Builds a compact unified diff between two texts and reports its line counts.
fn line_diff(path: &str, old: &str, new: &str) -> (String, u32, u32) {
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    let removed = &old_lines[prefix..old_end];
    let added = &new_lines[prefix..new_end];
    let context_before = &old_lines[prefix.saturating_sub(2)..prefix];
    let context_after = &old_lines[old_end..(old_end + 2).min(old_lines.len())];
    let start = prefix.saturating_sub(context_before.len()) + 1;
    let old_count = context_before.len() + removed.len() + context_after.len();
    let new_count = context_before.len() + added.len() + context_after.len();

    let mut lines = Vec::with_capacity(old_count + new_count + 3);
    lines.push(format!("--- a/{path}"));
    lines.push(format!("+++ b/{path}"));
    lines.push(format!("@@ -{start},{old_count} +{start},{new_count} @@"));
    lines.extend(context_before.iter().map(|line| format!(" {line}")));
    lines.extend(removed.iter().map(|line| format!("-{line}")));
    lines.extend(added.iter().map(|line| format!("+{line}")));
    lines.extend(context_after.iter().map(|line| format!(" {line}")));
    (
        cap_lines(lines),
        u32::try_from(added.len()).unwrap_or(u32::MAX),
        u32::try_from(removed.len()).unwrap_or(u32::MAX),
    )
}

/// Builds a content diff, or a deletion diff when the row removed the file.
fn new_file_diff(path: &str, content: &str, deletes: bool, is_new: bool) -> (String, u32) {
    let lines = split_lines(content);
    let count = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    if deletes {
        let rendered = std::iter::once(format!("--- a/{path}"))
            .chain(std::iter::once("+++ /dev/null".to_owned()))
            .chain(lines.iter().map(|line| format!("-{line}")));
        return (cap_lines(rendered.collect()), 0);
    }
    let old_header = if is_new {
        "--- /dev/null".to_owned()
    } else {
        format!("--- a/{path}")
    };
    let hunk = if is_new {
        format!("@@ -0,0 +1,{count} @@")
    } else {
        format!("@@ -1,0 +1,{count} @@")
    };
    let rendered = std::iter::once(old_header)
        .chain(std::iter::once(format!("+++ b/{path}")))
        .chain(std::iter::once(hunk).chain(lines.iter().map(|line| format!("+{line}"))));
    (cap_lines(rendered.collect()), count)
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

fn count_diff_lines(diff: &str) -> (u32, u32) {
    diff.replace("\r\n", "\n")
        .lines()
        .fold((0u32, 0u32), |(adds, dels), line| {
            if line.starts_with("+++") || line.starts_with("---") {
                (adds, dels)
            } else if line.starts_with('+') {
                (adds.saturating_add(1), dels)
            } else if line.starts_with('-') {
                (adds, dels.saturating_add(1))
            } else {
                (adds, dels)
            }
        })
}

fn bounded_diff(path: &str, diff: &str) -> String {
    cap_lines(
        std::iter::once(format!("--- a/{path}"))
            .chain(std::iter::once(format!("+++ b/{path}")))
            .chain(
                diff.replace("\r\n", "\n")
                    .lines()
                    .map(str::to_owned)
                    .filter(|line| !line.starts_with("+++") && !line.starts_with("---")),
            )
            .collect(),
    )
}

fn cap_lines(lines: Vec<String>) -> String {
    let mut kept = lines;
    kept.truncate(MAX_DIFF_LINES);
    kept.join("\n")
}

/// Aggregates parsed changes by path, summing counts and keeping every diff section bounded.
fn aggregate(changes: Vec<ParsedChange>) -> Vec<ToolFileChange> {
    let mut by_path: BTreeMap<String, (u32, u32, u32, bool, Vec<String>)> = BTreeMap::new();
    for change in changes {
        if change.path.trim().is_empty() {
            continue;
        }
        let entry = by_path
            .entry(change.path)
            .or_insert((0, 0, 0, false, Vec::with_capacity(1)));
        entry.0 = entry.0.saturating_add(change.additions);
        entry.1 = entry.1.saturating_add(change.deletions);
        entry.2 = entry.2.saturating_add(1);
        entry.3 |= change.is_new;
        if !change.diff.is_empty() {
            entry.4.push(change.diff);
        }
    }
    by_path
        .into_iter()
        .map(
            |(path, (additions, deletions, edit_count, is_new, diffs))| {
                let diff = cap_lines(
                    diffs
                        .iter()
                        .flat_map(|section| section.lines())
                        .map(str::to_owned)
                        .collect(),
                );
                ToolFileChange {
                    path,
                    additions: Some(additions),
                    deletions: Some(deletions),
                    diff: (!diff.is_empty()).then_some(diff),
                    is_new: Some(is_new),
                    edit_count: Some(edit_count),
                }
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(values: &[&str]) -> Vec<ToolFileChange> {
        let mut changes = Vec::new();
        for value in values {
            collect_tool_text(value, &mut changes);
        }
        aggregate(changes)
    }

    #[test]
    fn parses_edit_old_and_new_text() {
        let files = texts(&[
            r#"edit {"file_path":"src/a.rs","oldString":"let a = 1;\nlet b = 2;","newString":"let a = 1;\nlet b = 3;"}"#,
        ]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/a.rs");
        assert_eq!(files[0].additions, Some(1));
        assert_eq!(files[0].deletions, Some(1));
        assert_eq!(files[0].edit_count, Some(1));
        assert!(!files[0].is_new.unwrap_or(true));
        let diff = files[0].diff.as_deref().unwrap_or_default();
        assert!(diff.contains("+let b = 3;"), "{diff}");
        assert!(diff.contains("-let b = 2;"), "{diff}");
    }

    #[test]
    fn parses_create_file_content_as_new_file() {
        let files =
            texts(&[r#"create_file {"file_path":"src/new.rs","content":"one\ntwo\nthree"}"#]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].additions, Some(3));
        assert_eq!(files[0].deletions, Some(0));
        assert_eq!(files[0].is_new, Some(true));
        assert!(
            files[0]
                .diff
                .as_deref()
                .unwrap_or_default()
                .contains("+three")
        );
    }

    #[test]
    fn write_content_is_not_assumed_to_create_a_file() {
        let files = texts(&[r#"write {"file_path":"src/existing.rs","content":"one\ntwo"}"#]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].is_new, Some(false));
        let diff = files[0].diff.as_deref().unwrap_or_default();
        assert!(diff.starts_with("--- a/src/existing.rs\n"), "{diff}");
        assert!(!diff.contains("/dev/null"), "{diff}");
    }

    #[test]
    fn files_array_edits_are_not_assumed_to_create_files() {
        let files = texts(&[r#"write {"files":[{"path":"src/existing.rs","content":"changed"}]}"#]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].is_new, Some(false));
    }

    #[test]
    fn aggregates_repeated_edits_of_one_file() {
        let files = texts(&[
            r#"edit {"file_path":"src/a.rs","oldString":"a","newString":"b"}"#,
            r#"edit {"path":"src/a.rs","old_string":"c","new_string":"d"}"#,
        ]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].edit_count, Some(2));
        assert_eq!(files[0].additions, Some(2));
        assert_eq!(files[0].deletions, Some(2));
    }

    #[test]
    fn ignores_non_write_tools_and_empty_input() {
        let files = texts(&[
            r#"bash {"command":"ls -la"}"#,
            r#"read {"file_path":"src/a.rs"}"#,
            "grep",
        ]);
        assert!(files.is_empty());
    }

    #[test]
    fn parses_apply_patch_sections() {
        let patch = "apply_patch *** Begin Patch\n*** Update File: src/a.rs\n@@\n-old\n+new\n*** Add File: src/b.rs\n+hello\n*** End Patch";
        let files = texts(&[patch]);
        assert_eq!(files.len(), 2);
        let update = files.iter().find(|file| file.path == "src/a.rs").unwrap();
        assert_eq!(update.additions, Some(1));
        assert_eq!(update.deletions, Some(1));
        let created = files.iter().find(|file| file.path == "src/b.rs").unwrap();
        assert_eq!(created.is_new, Some(true));
        assert_eq!(created.additions, Some(1));
    }

    #[test]
    fn caps_one_file_diff_at_the_line_budget() {
        let content = (0..400)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\\n");
        let text = format!(r#"write {{"file_path":"big.txt","content":"{content}"}}"#);
        let files = texts(&[&text]);
        assert!(files[0].diff.as_deref().unwrap_or_default().lines().count() <= MAX_DIFF_LINES);
    }

    #[tokio::test]
    async fn reads_a_truncated_item_from_the_blob_store() {
        let dir = tempfile::tempdir().expect("temp dir");
        let blobs = BlobStore::new(dir.path());
        let full = r#"edit {"file_path":"src/blob.rs","oldString":"before","newString":"after"}"#;
        let sha = blobs.put(full.as_bytes()).await.expect("store blob");
        let item = SubagentItem {
            item_id: "i-1".to_owned(),
            ordinal: 0,
            sequence: 1,
            kind: SubagentItemKind::Tool,
            text: "edit {\"file_path\":\"src/blob".to_owned(),
            text_truncated: true,
            blob_sha256: Some(sha),
            created_at: 1,
        };
        let files = changed_files_from_items(&[item], &blobs).await;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/blob.rs");
    }

    #[tokio::test]
    async fn a_readonly_run_projects_no_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let blobs = BlobStore::new(dir.path());
        let items = vec![
            SubagentItem {
                item_id: "i-1".to_owned(),
                ordinal: 0,
                sequence: 1,
                kind: SubagentItemKind::Message,
                text: "Reviewed the diff and found no issues.".to_owned(),
                text_truncated: false,
                blob_sha256: None,
                created_at: 1,
            },
            SubagentItem {
                item_id: "i-2".to_owned(),
                ordinal: 1,
                sequence: 2,
                kind: SubagentItemKind::Tool,
                text: r#"read {"file_path":"src/a.rs"}"#.to_owned(),
                text_truncated: false,
                blob_sha256: None,
                created_at: 2,
            },
        ];
        assert!(changed_files_from_items(&items, &blobs).await.is_empty());
    }
}
