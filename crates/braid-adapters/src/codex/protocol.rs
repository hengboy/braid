//! Wire shapes of the `codex app-server` JSON-RPC 2.0 protocol.
//!
//! One JSON object per line travels in each direction. The adapter sends requests and responses and
//! receives responses plus server-initiated notifications and approval requests.

use std::time::Duration;

use braid_core::ports::{AdapterError, ResolvedAttachment, UserInputAnswers};
use braid_protocol::domain::{
    ApprovalRequest, ToolCallMetadata, ToolCallStatus, ToolFileChange, ToolSearchMetadata,
    ToolSkillMetadata, ToolTodoItem, ToolTodoStatus, ToolWebMetadata, ToolWebResult, TurnUsage,
};
use braid_protocol::host::ModelDescriptor;
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::ChildStdout;

use crate::process;

/// How long the handshake may take before the adapter gives up on a silent provider.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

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

/// The approval family a server-initiated request belongs to.
///
/// Each family validates a different reply shape: the current v2 item requests take a
/// `{"decision": ...}` body, the v2 permissions request takes `{permissions, scope}`, and a legacy
/// v1 request takes a `ReviewDecision` string such as `approved` or `denied`. Returning `None`
/// keeps an unknown `*requestApproval` name out of the approval path instead of answering it with
/// the wrong body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApprovalFamily {
    /// A `{"decision": "accept"|"acceptForSession"|"decline"|"cancel"}` reply.
    Decision,
    /// A `{permissions, scope}` reply granting the requested additional permissions.
    Permissions,
    /// A bare `ReviewDecision` string such as `approved` or `denied`.
    ReviewDecision,
}

/// Classifies a server-initiated approval request by the reply body it validates.
pub(crate) fn approval_family(method: &str) -> Option<ApprovalFamily> {
    match method {
        "item/commandExecution/requestApproval"
        | "Item/commandExecution/requestApproval"
        | "item/fileChange/requestApproval"
        | "Item/fileChange/requestApproval" => Some(ApprovalFamily::Decision),
        "item/permissions/requestApproval" | "Item/permissions/requestApproval" => {
            Some(ApprovalFamily::Permissions)
        }
        "ExecCommandApproval"
        | "execCommandApproval"
        | "ApplyPatchApproval"
        | "applyPatchApproval" => Some(ApprovalFamily::ReviewDecision),
        _ => None,
    }
}

/// Builds the reply body for one approval family and client decision.
///
/// A permissions request always grants what the provider asked for when the client approves, so
/// the payload's `permissions` object is echoed back with a turn-scoped grant; a denial grants
/// nothing. Only this narrow path is answered: a request whose payload cannot be read is answered
/// with an empty grant, which the provider reports as "nothing granted" instead of leaving the
/// permission request waiting forever.
pub(crate) fn approval_reply(
    family: ApprovalFamily,
    params: &Value,
    approved: bool,
    session_wide: bool,
) -> Value {
    match family {
        ApprovalFamily::Decision => json!({
            "decision": if !approved {
                "decline"
            } else if session_wide {
                "acceptForSession"
            } else {
                "accept"
            },
        }),
        ApprovalFamily::Permissions => json!({
            "permissions": if approved {
                params
                    .get("permissions")
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            } else {
                json!({})
            },
            "scope": if session_wide { "session" } else { "turn" },
        }),
        ApprovalFamily::ReviewDecision => json!({
            "decision": if !approved {
                "denied"
            } else if session_wide {
                "approved_for_session"
            } else {
                "approved"
            },
        }),
    }
}

/// Whether `method` is a server-initiated structured user-input request.
pub(crate) fn is_user_input_method(method: &str) -> bool {
    method == "item/tool/requestUserInput"
}

/// Whether `method` is an MCP server's request for structured user input.
pub(crate) fn is_elicitation_method(method: &str) -> bool {
    method == "mcpServer/elicitation/request"
}

/// Builds the question payload of a form-mode MCP elicitation, or nothing when the request uses a
/// mode this host cannot render.
///
/// The MCP form schema is an object whose properties are primitive fields; each property becomes one
/// ordered question with the field's own title/description and enum choices, and an array-typed
/// enum becomes a multi-select field.
pub(crate) fn elicitation_payload(params: &Value) -> Option<Value> {
    if params.get("mode").and_then(Value::as_str) != Some("form") {
        return None;
    }
    let schema = params.get("requestedSchema")?;
    let properties = schema.get("properties")?.as_object()?;
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|required| required.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let questions: Vec<Value> = properties
        .iter()
        .map(|(key, property)| {
            let options = elicitation_options(property);
            let multiple = property.get("type").and_then(Value::as_str) == Some("array");
            json!({
                "id": key,
                "text": property
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|title| !title.trim().is_empty())
                    .or_else(|| property.get("description").and_then(Value::as_str))
                    .unwrap_or(key),
                "required": required.iter().any(|name| name == key),
                "multiSelect": multiple,
                "options": options,
            })
        })
        .collect();
    Some(json!({
        "questions": questions,
        "message": params.get("message").cloned().unwrap_or(Value::Null),
        "serverName": params.get("serverName").cloned().unwrap_or(Value::Null),
    }))
}

/// Reads the offered choices of one elicitation property.
///
/// A single-select enum uses `enum` or `oneOf[{const,title}]`; a multi-select enum keeps the same
/// shape under `items`, and the optional titled `anyOf` spelling is read as well.
fn elicitation_options(property: &Value) -> Vec<Value> {
    let schema = if property.get("type").and_then(Value::as_str) == Some("array") {
        property.get("items").unwrap_or(property)
    } else {
        property
    };
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        return values
            .iter()
            .filter_map(Value::as_str)
            .map(|value| json!({ "value": value, "label": value }))
            .collect();
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(items) = schema.get(key).and_then(Value::as_array) {
            return items
                .iter()
                .filter_map(|item| {
                    let value = item.get("const").and_then(Value::as_str)?;
                    let label = item.get("title").and_then(Value::as_str).unwrap_or(value);
                    Some(json!({ "value": value, "label": label }))
                })
                .collect();
        }
    }
    Vec::new()
}

/// Builds the accepted reply of a form-mode MCP elicitation from the ordered answers.
pub(crate) fn elicitation_response(params: &Value, answers: &UserInputAnswers) -> Value {
    let mut content = serde_json::Map::new();
    if let Some(properties) = params
        .get("requestedSchema")
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
    {
        for (index, (key, property)) in properties.iter().enumerate() {
            let Some(group) = answers.groups.get(index) else {
                continue;
            };
            let selected: Vec<&String> = group
                .iter()
                .filter(|value| !value.trim().is_empty())
                .collect();
            if selected.is_empty() {
                continue;
            }
            content.insert(key.clone(), elicitation_value(property, &selected));
        }
    }
    json!({
        "action": "accept",
        "content": Value::Object(content),
        "_meta": Value::Null,
    })
}

/// Coerces the selected strings of one elicitation field to the type its schema declares.
fn elicitation_value(property: &Value, selected: &[&String]) -> Value {
    match property.get("type").and_then(Value::as_str) {
        Some("array") => Value::Array(
            selected
                .iter()
                .map(|value| Value::String((*value).clone()))
                .collect(),
        ),
        Some("boolean") => Value::Bool(selected[0].trim().eq_ignore_ascii_case("true")),
        Some("integer") => selected[0]
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| json!(selected[0])),
        Some("number") => selected[0]
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| json!(selected[0])),
        _ => json!(selected[0]),
    }
}

/// Builds a non-accepting reply for an elicitation this host cannot render.
pub(crate) fn elicitation_declined(action: &str) -> Value {
    json!({ "action": action, "content": Value::Null, "_meta": Value::Null })
}

/// Reads the ordered question ids of a `request_user_input` request.
///
/// The server validates the reply against its own question ids, so the ids are kept in the order
/// the questions were asked; the submitted answers follow that same order.
pub(crate) fn user_input_question_ids(params: &Value) -> Vec<String> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .map(|questions| {
            questions
                .iter()
                .filter_map(|question| question.get("id").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Normalises a `request_user_input` request into the provider-neutral shape.
pub(crate) fn user_input_request(params: &Value) -> ApprovalRequest {
    ApprovalRequest {
        tool_name: Some("request_user_input".to_owned()),
        command: None,
        payload: params.clone(),
    }
}

/// Builds the reply mapping each asked question id to its ordered answers.
pub(crate) fn user_input_response(question_ids: &[String], answers: &UserInputAnswers) -> Value {
    let mut response = serde_json::Map::new();
    for (index, question_id) in question_ids.iter().enumerate() {
        let group = answers.groups.get(index);
        let selected: Vec<&String> = group
            .map(|group| {
                group
                    .iter()
                    .filter(|value| !value.trim().is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let value = if selected.is_empty() {
            let answer = answers.answers.get(index).cloned().unwrap_or_default();
            json!({ "answers": [answer] })
        } else {
            json!({ "answers": selected })
        };
        response.insert(question_id.clone(), value);
    }
    json!({ "answers": Value::Object(response) })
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
        "Item/commandExecution/requestApproval" | "item/commandExecution/requestApproval" => {
            Some("command_execution".to_owned())
        }
        "Item/fileChange/requestApproval" | "item/fileChange/requestApproval" => {
            Some("file_change".to_owned())
        }
        "Item/permissions/requestApproval" | "item/permissions/requestApproval" => {
            Some("request_permissions".to_owned())
        }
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

pub(crate) fn delta_text(params: &Value) -> Option<String> {
    params
        .get("delta")
        .or_else(|| params.get("text"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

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

/// Projects one `turn/plan/updated` notification's ordered steps into shared todo evidence.
///
/// The provider sends `{ step, status }` rows with `pending`, `inProgress` or `completed` statuses;
/// an unknown status stays pending and a row without step text is skipped.
pub(crate) fn plan_todos(params: &Value) -> Vec<ToolTodoItem> {
    let Some(rows) = params.get("plan").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let text = ["step", "text", "content", "title", "description"]
                .iter()
                .find_map(|key| row.get(*key).and_then(Value::as_str))
                .filter(|text| !text.is_empty())?;
            let status = match row
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("completed" | "done" | "finished") => ToolTodoStatus::Completed,
                Some("in_progress" | "inprogress" | "in-progress" | "active" | "running") => {
                    ToolTodoStatus::InProgress
                }
                _ => ToolTodoStatus::Pending,
            };
            Some(ToolTodoItem {
                text: text.to_owned(),
                status,
            })
        })
        .collect()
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
        is_new: matches!(
            change.get("kind").and_then(Value::as_str),
            Some("add" | "create" | "created" | "new")
        )
        .then_some(true),
        edit_count: None,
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
        generation_ms: None,
    })
}

/// Extracts the cumulative and latest API-call usage from a `thread/tokenUsage/updated`
/// notification's `tokenUsage` payload.
///
/// The notification reports the thread's running `total` and the `last` request's breakdown, so
/// the adapter can turn the cumulative total into one turn's usage without relying on a
/// `turn/completed` frame that never carries token counts.
pub(crate) fn thread_token_usage(params: &Value) -> Option<(TurnUsage, TurnUsage)> {
    let token_usage = params.get("tokenUsage")?;
    let total = usage(token_usage.get("total"))?;
    let last = usage(token_usage.get("last")).unwrap_or_else(|| total.clone());
    Some((total, last))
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
