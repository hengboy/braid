//! Provider-neutral classification of one tool invocation.
//!
//! Providers name and shape their tool calls differently, so the runtime turns a provider's name
//! and structured input into the shared [`ToolCallCategory`] vocabulary once, at the boundary where
//! the event enters persistence. Classification never guesses: an unrecognized name stays
//! `Unknown`, and the raw input is kept only as a bounded preview.

use braid_protocol::domain::{
    ToolCallCategory, ToolCallMetadata, ToolFileChange, ToolSearchMetadata, ToolSkillMetadata,
    ToolTodoItem, ToolTodoStatus, ToolWebMetadata, ToolWebResult,
};
use serde_json::Value;

/// Bytes of a display input kept inline before the explicit truncation marker is set.
pub const MAX_DISPLAY_INPUT_BYTES: usize = 8 * 1024;

/// Longest derived title kept for one tool row.
const MAX_TITLE_BYTES: usize = 120;

/// Provider-neutral classification of one tool invocation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassifiedTool {
    /// Shared category the tool belongs to.
    pub category: ToolCallCategory,
    /// Short human-readable title derived from the input where the category allows one.
    pub title: Option<String>,
    /// Bounded raw input preview for the client.
    pub display_input: Option<String>,
    /// Whether [`ClassifiedTool::display_input`] dropped any of the provider's input.
    pub input_truncated: Option<bool>,
    /// Typed evidence the classifier could derive from the input without guessing.
    pub metadata: Option<ToolCallMetadata>,
}

/// Classifies a provider tool call into the shared vocabulary.
pub fn classify(name: &str, input: &Value) -> ClassifiedTool {
    let category = category_for_name(name);
    let command = command_text(input);
    let path = file_path(input);
    let title = match category {
        ToolCallCategory::Command => command.as_deref().map(short_title),
        ToolCallCategory::FileRead => path
            .as_deref()
            .map(|path| short_title(&format!("Read {path}"))),
        ToolCallCategory::FileChange => path
            .as_deref()
            .map(|path| short_title(&format!("Edit {path}"))),
        ToolCallCategory::FileSearch => {
            string_field(input, &["pattern", "query", "Pattern", "Query"])
                .map(|pattern| short_title(&format!("Search {pattern}")))
        }
        ToolCallCategory::WebSearch => string_field(input, &["query", "Query"])
            .map(|query| short_title(&format!("Search {query}"))),
        ToolCallCategory::WebFetch => {
            string_field(input, &["url", "Url"]).map(|url| short_title(&format!("Fetch {url}")))
        }
        ToolCallCategory::TodoList => Some("Update todos".to_owned()),
        ToolCallCategory::Subagent => {
            string_field(input, &["prompt", "description", "Role", "Prompt"])
                .map(short_title)
                .or_else(|| Some("Subagent".to_owned()))
        }
        ToolCallCategory::ContextCompaction => Some("Context compacted".to_owned()),
        ToolCallCategory::Skill => string_field(input, &["skill", "name"])
            .map(|skill| short_title(&format!("Skill {skill}"))),
        // An unclassified tool only offers a provider-written description, never a guessed one.
        ToolCallCategory::Dynamic | ToolCallCategory::Unknown => {
            string_field(input, &["description", "summary", "title"]).map(short_title)
        }
    };
    let (display_input, input_truncated) = match display_input(category, input, command.as_deref())
    {
        Some(text) => {
            let (bounded_text, truncated) = bounded(&text);
            (Some(bounded_text), Some(truncated))
        }
        None => (None, None),
    };
    let metadata = metadata_for(category, input, path.as_deref());
    ClassifiedTool {
        category,
        title,
        display_input,
        input_truncated,
        metadata,
    }
}

/// Maps a provider name to the shared category vocabulary.
///
/// Names are compared case-insensitively and ignore separator characters, so `Bash`, `bash`,
/// `local_shell` and `commandExecution` all name the same command tool while an unrelated name is
/// never mapped to a guessed category.
fn category_for_name(name: &str) -> ToolCallCategory {
    let normalized: String = name
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect();
    match normalized.as_str() {
        "bash" | "shell" | "localshell" | "commandexecution" | "execcommand" | "runcommand"
        | "command" => ToolCallCategory::Command,
        "read" | "readfile" | "fileread" | "viewfile" | "viewfileoutline" | "viewcodeitem"
        | "listdir" => ToolCallCategory::FileRead,
        "write"
        | "edit"
        | "editfile"
        | "multiedit"
        | "applypatch"
        | "applydiff"
        | "filechange"
        | "writefile"
        | "createfile"
        | "writetofile"
        | "strreplace"
        | "strreplacefile"
        | "searchreplace"
        | "replaceinfile"
        | "patch"
        | "replacefilecontent"
        | "multireplacefilecontent"
        | "sedfile"
        | "notebookedit" => ToolCallCategory::FileChange,
        "grep" | "grepsearch" | "glob" | "filesearch" | "findbyname" => {
            ToolCallCategory::FileSearch
        }
        "websearch" | "searchweb" => ToolCallCategory::WebSearch,
        "webfetch" | "readurlcontent" | "openbrowserurl" | "readbrowserpage" => {
            ToolCallCategory::WebFetch
        }
        "todowrite" | "todolist" | "todos" | "updatesteps" | "updateplan" | "todo"
        | "updatetodos" | "writetodos" | "settodos" => ToolCallCategory::TodoList,
        "task" | "subagent" | "invokesubagent" | "definesubagent" | "managesubagents" => {
            ToolCallCategory::Subagent
        }
        "compact" | "compaction" | "contextcompaction" => ToolCallCategory::ContextCompaction,
        "skill" => ToolCallCategory::Skill,
        _ => ToolCallCategory::Unknown,
    }
}

/// Command text carried by a command-like input, whether it arrived as one string or an argv list.
fn command_text(input: &Value) -> Option<String> {
    match input.get("command").or_else(|| input.get("CommandLine")) {
        Some(Value::String(text)) => (!text.is_empty()).then(|| text.clone()),
        Some(Value::Array(parts)) => {
            let joined = parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

/// First path-looking field of a file tool input.
fn file_path(input: &Value) -> Option<String> {
    string_field(
        input,
        &[
            "path",
            "Path",
            "filePath",
            "file_path",
            "filename",
            "TargetFile",
            "AbsolutePath",
            "DirectoryPath",
        ],
    )
    .map(str::to_owned)
    .or_else(|| {
        let changes = input.get("changes")?.as_array()?;
        changes
            .iter()
            .find_map(|change| change.get("path").and_then(Value::as_str))
            .map(str::to_owned)
    })
}

/// First non-empty string field among `keys`.
fn string_field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        input
            .get(*key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    })
}

/// Builds the inline preview of a tool's raw input.
///
/// A command shows its command text, because that is the evidence a reader inspects; every other
/// category shows the compact JSON of the provider input. Both are bounded by
/// [`MAX_DISPLAY_INPUT_BYTES`].
fn display_input(
    category: ToolCallCategory,
    input: &Value,
    command: Option<&str>,
) -> Option<String> {
    if matches!(category, ToolCallCategory::Command)
        && let Some(command) = command
    {
        return Some(command.to_owned());
    }
    if let Some(text) = input.as_str() {
        return Some(text.to_owned());
    }
    if input.is_null() {
        return None;
    }
    serde_json::to_string(input).ok()
}

/// Bounds `text`, returning the retained prefix and whether anything was dropped.
fn bounded(text: &str) -> (String, bool) {
    if text.len() <= MAX_DISPLAY_INPUT_BYTES {
        return (text.to_owned(), false);
    }
    let end = floor_char_boundary(text, MAX_DISPLAY_INPUT_BYTES);
    (text[..end].to_owned(), true)
}

/// Bounds one provider-supplied metadata string within [`MAX_DISPLAY_INPUT_BYTES`], marking a cut
/// with a trailing ellipsis so the retained value visibly reads as truncated.
///
/// The marker is part of the retained string, so the whole value never exceeds the inline cap. A
/// value already within the cap is returned unchanged.
fn bounded_metadata(text: &str) -> String {
    let marker = '…';
    let marker_bytes = marker.len_utf8();
    if text.len() <= MAX_DISPLAY_INPUT_BYTES {
        return text.to_owned();
    }
    let end = floor_char_boundary(text, MAX_DISPLAY_INPUT_BYTES - marker_bytes);
    let mut bounded = String::with_capacity(end + marker_bytes);
    bounded.push_str(&text[..end]);
    bounded.push(marker);
    bounded
}

/// Keeps a title on one line and within [`MAX_TITLE_BYTES`], including the truncation marker.
fn short_title(text: &str) -> String {
    let first_line = text.trim().lines().next().unwrap_or_default().trim();
    if first_line.len() <= MAX_TITLE_BYTES {
        return first_line.to_owned();
    }
    let marker = '…';
    let marker_bytes = marker.len_utf8();
    let end = floor_char_boundary(first_line, MAX_TITLE_BYTES - marker_bytes);
    let mut title = String::with_capacity(end + marker_bytes);
    title.push_str(&first_line[..end]);
    title.push(marker);
    title
}

/// Largest byte offset at or below `limit` that lands on a UTF-8 boundary of `text`.
fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Derives typed evidence only from fields the provider actually supplied.
fn metadata_for(
    category: ToolCallCategory,
    input: &Value,
    path: Option<&str>,
) -> Option<ToolCallMetadata> {
    let mut metadata = ToolCallMetadata::default();
    match category {
        ToolCallCategory::FileRead => {
            if let Some(path) = path {
                metadata.files.push(ToolFileChange {
                    path: bounded_metadata(path),
                    additions: None,
                    deletions: None,
                    diff: None,
                    is_new: None,
                    edit_count: None,
                });
            }
        }
        ToolCallCategory::FileChange => {
            if let Some(changes) = input.get("changes").and_then(Value::as_array) {
                metadata.files = changes.iter().filter_map(file_change).collect();
            } else if let Some(path) = path {
                metadata.files.push(ToolFileChange {
                    path: bounded_metadata(path),
                    additions: unsigned_field(input, "additions"),
                    deletions: unsigned_field(input, "deletions"),
                    diff: string_field(input, &["diff"]).map(bounded_metadata),
                    is_new: None,
                    edit_count: None,
                });
            }
        }
        ToolCallCategory::FileSearch => {
            if let Some(pattern) = string_field(input, &["pattern", "query", "Pattern", "Query"]) {
                metadata.search = Some(ToolSearchMetadata {
                    pattern: bounded_metadata(pattern),
                    matches: string_list(input, &["matches", "files", "results"])
                        .into_iter()
                        .map(|matched| bounded_metadata(&matched))
                        .collect(),
                });
            }
        }
        ToolCallCategory::WebSearch => {
            metadata.web = Some(ToolWebMetadata {
                query: string_field(input, &["query", "Query"]).map(bounded_metadata),
                url: None,
                results: web_results(input),
                content: None,
            });
        }
        ToolCallCategory::WebFetch => {
            metadata.web = Some(ToolWebMetadata {
                query: None,
                url: string_field(input, &["url", "Url"]).map(bounded_metadata),
                results: Vec::new(),
                content: string_field(input, &["content"]).map(bounded_metadata),
            });
        }
        ToolCallCategory::TodoList => {
            metadata.todos = todo_items(input);
        }
        ToolCallCategory::Skill => {
            if let Some(name) = string_field(input, &["skill", "name"]) {
                metadata.skill = Some(ToolSkillMetadata {
                    name: bounded_metadata(name),
                    arguments: string_field(input, &["args", "arguments"]).map(bounded_metadata),
                });
            }
        }
        _ => {}
    }
    (metadata != ToolCallMetadata::default()).then_some(metadata)
}

/// One `changes[]` row of a file-change tool.
fn file_change(change: &Value) -> Option<ToolFileChange> {
    let path = change.get("path").and_then(Value::as_str)?;
    Some(ToolFileChange {
        path: bounded_metadata(path),
        additions: unsigned_field(change, "additions"),
        deletions: unsigned_field(change, "deletions"),
        diff: string_field(change, &["diff"]).map(bounded_metadata),
        is_new: matches!(
            change.get("kind").and_then(Value::as_str),
            Some("add" | "create" | "created" | "new")
        )
        .then_some(true),
        edit_count: None,
    })
}

/// One string row of a list-shaped field.
fn string_list(input: &Value, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|key| input.get(*key).and_then(Value::as_array))
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Result rows of a web-search tool.
fn web_results(input: &Value) -> Vec<ToolWebResult> {
    input
        .get("results")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(ToolWebResult {
                        title: bounded_metadata(string_field(row, &["title", "name"])?),
                        url: bounded_metadata(string_field(row, &["url", "link"])?),
                        snippet: string_field(row, &["snippet", "description"])
                            .map(bounded_metadata),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Todo rows of a planning tool.
fn todo_items(input: &Value) -> Vec<ToolTodoItem> {
    ["todos", "steps", "plan", "items"]
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_array))
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let text =
                        string_field(row, &["text", "content", "step", "title", "description"])?;
                    let status = todo_status(string_field(row, &["status"]));
                    Some(ToolTodoItem {
                        text: bounded_metadata(text),
                        status,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Maps a provider step status onto the shared todo status vocabulary.
fn todo_status(status: Option<&str>) -> ToolTodoStatus {
    match status.map(str::to_ascii_lowercase).as_deref() {
        Some("completed" | "done" | "finished") => ToolTodoStatus::Completed,
        Some("in_progress" | "inprogress" | "in-progress" | "active" | "running") => {
            ToolTodoStatus::InProgress
        }
        _ => ToolTodoStatus::Pending,
    }
}

/// An unsigned numeric field, accepting a JSON integer.
fn unsigned_field(input: &Value, key: &str) -> Option<u32> {
    input
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_antigravity_tool_names_and_pascal_case_arguments() {
        let cmd = classify("run_command", &json!({ "CommandLine": "cargo test" }));
        assert_eq!(cmd.category, ToolCallCategory::Command);
        assert_eq!(cmd.title.as_deref(), Some("cargo test"));
        assert_eq!(cmd.display_input.as_deref(), Some("cargo test"));

        let read = classify("view_file", &json!({ "AbsolutePath": "/repo/src/main.rs" }));
        assert_eq!(read.category, ToolCallCategory::FileRead);
        assert_eq!(read.title.as_deref(), Some("Read /repo/src/main.rs"));

        let edit = classify("edit_file", &json!({ "Path": "/repo/src/lib.rs" }));
        assert_eq!(edit.category, ToolCallCategory::FileChange);
        assert_eq!(edit.title.as_deref(), Some("Edit /repo/src/lib.rs"));

        let search = classify("grep_search", &json!({ "Query": "Antigravity" }));
        assert_eq!(search.category, ToolCallCategory::FileSearch);
        assert_eq!(search.title.as_deref(), Some("Search Antigravity"));

        let web = classify("search_web", &json!({ "Query": "ACP v1" }));
        assert_eq!(web.category, ToolCallCategory::WebSearch);

        let sub = classify("invoke_subagent", &json!({ "Role": "Code Reviewer" }));
        assert_eq!(sub.category, ToolCallCategory::Subagent);
        assert_eq!(sub.title.as_deref(), Some("Code Reviewer"));
    }
}
