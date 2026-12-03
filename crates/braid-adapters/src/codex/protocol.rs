//! Wire shapes of the `codex app-server` JSON-RPC 2.0 protocol.
//!
//! One JSON object per line travels in each direction. The adapter sends requests and responses and
//! receives responses plus server-initiated notifications and approval requests.

use std::time::Duration;

use braid_core::ports::{AdapterError, ResolvedAttachment};
use braid_protocol::domain::{
    ApprovalRequest, ToolCallMetadata, ToolCallStatus, ToolFileChange, ToolSearchMetadata,
    ToolSkillMetadata, ToolWebMetadata, ToolWebResult, TurnUsage,
};
use braid_protocol::host::ModelDescriptor;
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::ChildStdout;

use crate::process;

/// How long the handshake may take before the adapter gives up on a silent provider.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Builds a request frame.
pub(crate) fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// Builds a response frame to a server-initiated request.
pub(crate) fn response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Waits for the response frame carrying `id`, skipping notifications and other responses.
pub(crate) async fn await_response(
    reader: &mut BufReader<ChildStdout>,
    id: u64,
) -> Result<Value, AdapterError> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        loop {
            let Some(line) = process::read_line(reader)
                .await
                .map_err(|error| AdapterError::Io(error.to_string()))?
            else {
                return Err(AdapterError::Io(
                    "provider closed stdout during the handshake".to_owned(),
                ));
            };
            if line.is_empty() {
                continue;
            }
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
                return Err(AdapterError::Protocol(error.to_string()));
            }
            return Ok(frame.get("result").cloned().unwrap_or(Value::Null));
        }
    })
    .await
    .map_err(|_| AdapterError::Io("timed out waiting for the provider handshake".to_owned()))?
}

/// Whether an attachment media type can travel as a `localImage` item.
pub(crate) fn is_inline_image(mime_type: &str) -> bool {
    matches!(
        mime_type,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

/// Builds the `input` array of a `turn/start` or `turn/steer` request.
///
/// The user text comes first, then one item per resolved attachment: images reference their blob
/// path as `localImage`, and every other type travels as local-file path metadata. Attachment bytes
/// are never inlined into the text input.
pub(crate) fn turn_input(text: &str, attachments: &[ResolvedAttachment]) -> Value {
    let mut input = vec![json!({ "type": "text", "text": text })];
    for attachment in attachments {
        let path = attachment.path.to_string_lossy();
        if is_inline_image(&attachment.mime_type) {
            input.push(json!({
                "type": "localImage",
                "path": path,
                "mimeType": attachment.mime_type,
            }));
        } else {
            input.push(json!({
                "type": "localFile",
                "path": path,
                "filename": attachment.filename,
                "mimeType": attachment.mime_type,
            }));
        }
    }
    Value::Array(input)
}

/// Whether `method` is a server-initiated approval request.
pub(crate) fn is_approval_method(method: &str) -> bool {
    matches!(
        method,
        "ExecCommandApproval"
            | "execCommandApproval"
            | "ApplyPatchApproval"
            | "applyPatchApproval"
            | "Item/commandExecution/requestApproval"
            | "Item/fileChange/requestApproval"
    ) || method.ends_with("requestApproval")
}

/// Stringifies a JSON-RPC id so it can travel as the normalised `request_id`.
pub(crate) fn id_to_string(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Normalises a server approval request into the provider-neutral shape.
///
/// The legacy server-request names exist in both PascalCase and camelCase spellings; each pair
/// describes the same tool and therefore normalises to the same tool name.
pub(crate) fn approval_request(method: &str, params: &Value) -> ApprovalRequest {
    let tool_name = match method {
        "ExecCommandApproval" | "execCommandApproval" => Some("exec_command".to_owned()),
        "ApplyPatchApproval" | "applyPatchApproval" => Some("apply_patch".to_owned()),
        "Item/commandExecution/requestApproval" => Some("command_execution".to_owned()),
        "Item/fileChange/requestApproval" => Some("file_change".to_owned()),
        other => Some(other.to_owned()),
    };
    ApprovalRequest {
        tool_name,
        command: command_text(params.get("command")),
        payload: params.clone(),
    }
}

/// Joins an argv-style command or returns a plain command string.
pub(crate) fn command_text(command: Option<&Value>) -> Option<String> {
    match command? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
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

/// Extracts the incremental text carried by a delta notification.
pub(crate) fn delta_text(params: &Value) -> Option<String> {
    params
        .get("delta")
        .or_else(|| params.get("text"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Extracts the item id from a notification `params` object.
pub(crate) fn item_id(params: &Value) -> String {
    params
        .get("itemId")
        .or_else(|| params.get("item_id"))
        .or_else(|| params.get("callId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Whether a `item/started`/`item/completed` item is a tool invocation rather than assistant text.
pub(crate) fn is_tool_item(item: &Value) -> bool {
    !matches!(
        item.get("type").and_then(Value::as_str),
        Some("agentMessage" | "reasoning" | "userMessage" | "system") | None
    )
}

/// The item's own identifier.
pub(crate) fn item_own_id(item: &Value) -> String {
    item.get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// The item's tool name, falling back to its protocol type.
pub(crate) fn item_name(item: &Value) -> String {
    item.get("type")
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_owned()
}

/// Terminal status reported by a completed tool item.
pub(crate) fn tool_status(item: &Value) -> ToolCallStatus {
    match item.get("status").and_then(Value::as_str) {
        Some("failed") => ToolCallStatus::Failed,
        Some("cancelled" | "declined") => ToolCallStatus::Cancelled,
        _ => ToolCallStatus::Completed,
    }
}

/// Best-effort textual output preview of a completed tool item.
pub(crate) fn tool_output_preview(item: &Value) -> Option<String> {
    ["aggregatedOutput", "output"]
        .iter()
        .find_map(|key| item.get(*key).and_then(Value::as_str))
        .map(str::to_owned)
}

/// Process exit code reported by a completed command item.
pub(crate) fn tool_exit_code(item: &Value) -> Option<i32> {
    ["exitCode", "exit_code"]
        .iter()
        .find_map(|key| item.get(*key).and_then(Value::as_i64))
        .and_then(|code| i32::try_from(code).ok())
}

/// Typed evidence a completed tool item carries in its provider shape.
///
/// Only fields the provider actually reported are mapped; an item without typed evidence yields
/// `None` instead of a fabricated default.
pub(crate) fn tool_metadata(item: &Value) -> Option<ToolCallMetadata> {
    let mut metadata = ToolCallMetadata::default();
    match item.get("type").and_then(Value::as_str) {
        Some("fileChange") => {
            if let Some(changes) = item.get("changes").and_then(Value::as_array) {
                metadata.files = changes.iter().filter_map(file_change_row).collect();
            }
        }
        Some("fileSearch") => {
            if let Some(pattern) = item.get("pattern").and_then(Value::as_str) {
                metadata.search = Some(ToolSearchMetadata {
                    pattern: pattern.to_owned(),
                    matches: string_rows(item, &["matches", "files", "results"]),
                });
            }
        }
        Some("webSearch") => {
            metadata.web = Some(ToolWebMetadata {
                query: item.get("query").and_then(Value::as_str).map(str::to_owned),
                url: None,
                results: web_result_rows(item),
                content: None,
            });
        }
        Some("webFetch") => {
            metadata.web = Some(ToolWebMetadata {
                query: None,
                url: item.get("url").and_then(Value::as_str).map(str::to_owned),
                results: Vec::new(),
                content: item
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
        Some("Skill") => {
            if let Some(name) = item.get("skill").and_then(Value::as_str) {
                metadata.skill = Some(ToolSkillMetadata {
                    name: name.to_owned(),
                    arguments: ["args", "arguments"]
                        .iter()
                        .find_map(|key| item.get(*key).and_then(Value::as_str))
                        .map(str::to_owned),
                });
            }
        }
        _ => {}
    }
    (metadata != ToolCallMetadata::default()).then_some(metadata)
}

/// One `changes[]` row of a file-change item.
fn file_change_row(change: &Value) -> Option<ToolFileChange> {
    let path = change.get("path").and_then(Value::as_str)?;
    Some(ToolFileChange {
        path: path.to_owned(),
        additions: change
            .get("additions")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
        deletions: change
            .get("deletions")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
        diff: change
            .get("diff")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// First list-shaped string field among `keys`.
fn string_rows(item: &Value, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|key| item.get(*key).and_then(Value::as_array))
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Result rows reported by a web-search item.
fn web_result_rows(item: &Value) -> Vec<ToolWebResult> {
    item.get("results")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(ToolWebResult {
                        title: ["title", "name"]
                            .iter()
                            .find_map(|key| row.get(*key).and_then(Value::as_str))?
                            .to_owned(),
                        url: ["url", "link"]
                            .iter()
                            .find_map(|key| row.get(*key).and_then(Value::as_str))?
                            .to_owned(),
                        snippet: ["snippet", "description"]
                            .iter()
                            .find_map(|key| row.get(*key).and_then(Value::as_str))
                            .map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Maps a `usage` object with camelCase token counts into the normalised usage type.
pub(crate) fn usage(value: Option<&Value>) -> Option<TurnUsage> {
    let value = value?;
    let input = value
        .get("inputTokens")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let output = value
        .get("outputTokens")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    Some(TurnUsage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: input + output,
        cost_usd: None,
    })
}

/// The non-empty page cursor a `model/list` reply reports for the next page.
///
/// Both the current camelCase spelling and an older snake_case spelling are accepted; an absent,
/// empty or non-string cursor means the catalog ended.
pub(crate) fn next_cursor(result: &Value) -> Option<String> {
    ["nextCursor", "next_cursor"]
        .iter()
        .find_map(|key| result.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned)
}

/// Builds the single descriptor for the model and effort the CLI reports as configured.
///
/// The configuration carries no label, so the display name mirrors the model id. A configured
/// effort stays in `reasoning_efforts` so the picker can keep offering it, while a configuration
/// without an effort contributes no invented level.
pub(crate) fn configured_model(result: &Value) -> Option<ModelDescriptor> {
    let config = result.get("config")?;
    let model_id = config
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_owned();
    let default_reasoning_effort = ["model_reasoning_effort", "modelReasoningEffort"]
        .iter()
        .find_map(|key| config.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(str::to_owned);
    Some(ModelDescriptor {
        display_name: model_id.clone(),
        model_id,
        reasoning_efforts: default_reasoning_effort.iter().cloned().collect(),
        default_reasoning_effort,
    })
}

/// Maps the `model/list` payload of the installed `app-server` into model descriptors.
///
/// The current v2 method answers `{ "data": [...], "nextCursor": null }`; older payloads carry the
/// same rows under `models`. Hidden rows and rows without an id are skipped, and an effort entry
/// may be either `{ "reasoningEffort": "low" }` or a bare level string.
pub(crate) fn model_catalog(result: &Value) -> Vec<ModelDescriptor> {
    let rows = result
        .get("data")
        .or_else(|| result.get("models"))
        .and_then(Value::as_array);
    let Some(rows) = rows else {
        return Vec::new();
    };
    rows.iter().filter_map(model_descriptor).collect()
}

/// Maps one catalog row, returning `None` for a hidden row or a row without an identifier.
fn model_descriptor(row: &Value) -> Option<ModelDescriptor> {
    if row.get("hidden").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let model_id = ["id", "model"]
        .iter()
        .find_map(|key| row.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_owned();
    let display_name = ["displayName", "display_name"]
        .iter()
        .find_map(|key| row.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(model_id.as_str())
        .to_owned();
    let default_reasoning_effort = ["defaultReasoningEffort", "default_reasoning_effort"]
        .iter()
        .find_map(|key| row.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(str::to_owned);
    Some(ModelDescriptor {
        model_id,
        display_name,
        reasoning_efforts: reasoning_efforts(row),
        default_reasoning_effort,
    })
}

/// Supported reasoning levels of one catalog row, in the order the provider reports them.
fn reasoning_efforts(row: &Value) -> Vec<String> {
    let Some(entries) = row
        .get("supportedReasoningEfforts")
        .or_else(|| row.get("supported_reasoning_efforts"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| match entry {
            Value::String(level) => Some(level.as_str()),
            entry => entry.get("reasoningEffort").and_then(Value::as_str),
        })
        .map(str::trim)
        .filter(|level| !level.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether an error code or message indicates lost or missing credentials.
pub(crate) fn is_auth_failure(code: &str, message: &str) -> bool {
    let combined = format!("{code} {message}").to_lowercase();
    ["auth", "login", "unauthorized", "api key"]
        .iter()
        .any(|needle| combined.contains(needle))
}
