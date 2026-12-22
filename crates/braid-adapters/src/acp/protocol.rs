//! Wire helpers shared by ACP v1 adapters (`AcpAdapter` and `AntigravityAdapter`).
//!
//! All framing stays pure and I/O-free: building typed JSON-RPC 2.0 requests against the pinned
//! `agent-client-protocol` v1 schema, matching permission options by `PermissionOptionKind`,
//! encoding attachments into ACP content blocks, and extracting tool diff metadata and token usage.

use std::path::Path;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    ClientCapabilities, ClientSessionCapabilities, ContentBlock, Diff, ElicitationCapabilities,
    ElicitationFormCapabilities, ImageContent, Implementation, InitializeRequest,
    InitializeResponse, PermissionOption, PermissionOptionKind, PromptResponse,
    RequestPermissionOutcome, RequestPermissionResponse, ResourceLink, SelectedPermissionOutcome,
    SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOptions, SessionModeState, SessionNotification, SessionUpdate, TextContent,
    ToolCallContent, ToolCallUpdate,
};
use agent_client_protocol::{JsonRpcMessage, JsonRpcNotification};
use braid_core::ports::{AdapterError, NormalizedAgentEvent, ResolvedAttachment, UserInputAnswers};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalOutcome, InteractionMode, PermissionMode, ToolCallMetadata,
    ToolFileChange, TurnUsage,
};
use serde_json::{Value, json};

use crate::executable;

/// Method names handled directly by the ACP client runtime.
pub(crate) const SESSION_UPDATE: &str = "session/update";
pub(crate) const REQUEST_PERMISSION: &str = "session/request_permission";
pub(crate) const ELICITATION_CREATE: &str = "elicitation/create";

/// JSON-RPC error code returned by ACP agents when credentials are missing or expired.
const ACP_AUTH_REQUIRED_CODE: i64 = -32000;

/// Builds the ACP v1 `initialize` request with client metadata, config-option capability and
/// form-based elicitation (structured user questions).
///
/// Filesystem, terminal and URL elicitation client capabilities stay unset because Braid does not
/// implement those reverse-RPC handlers, so conforming agents keep using their own tools.
pub(crate) fn build_initialize_request() -> InitializeRequest {
    let session_caps = ClientSessionCapabilities::new()
        .config_options(agent_client_protocol::v1::schema::SessionConfigOptionsCapabilities::new());
    let elicitation = ElicitationCapabilities::new().form(ElicitationFormCapabilities::new());
    let capabilities = ClientCapabilities::new()
        .session(session_caps)
        .elicitation(elicitation);
    InitializeRequest::new(ProtocolVersion::V1)
        .client_info(Implementation::new("braid", env!("CARGO_PKG_VERSION")))
        .client_capabilities(capabilities)
}

/// Parses an `initialize` result payload into its typed response when well-formed.
pub(crate) fn parse_initialize_response(value: &Value) -> Option<InitializeResponse> {
    serde_json::from_value(value.clone()).ok()
}

/// Extracts `sessionId` from a `session/new` or `session/fork` result payload.
pub(crate) fn extract_session_id(value: &Value) -> Option<String> {
    value
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// Extracts `modes` from a session creation or resume response payload.
pub(crate) fn parse_modes(value: &Value) -> Option<SessionModeState> {
    let modes = value.get("modes")?;
    serde_json::from_value(modes.clone()).ok()
}

/// Extracts `configOptions` from a session creation, resume or update payload.
pub(crate) fn parse_config_options(value: &Value) -> Option<Vec<SessionConfigOption>> {
    let options = value.get("configOptions")?;
    serde_json::from_value(options.clone()).ok()
}

/// Selects the ACP mode id matching Braid's permission and interaction modes, when supported and
/// different from the session's current mode.
pub(crate) fn resolve_target_mode(
    modes: Option<&SessionModeState>,
    permission_mode: PermissionMode,
    interaction_mode: InteractionMode,
) -> Option<String> {
    let modes = modes?;
    let desired = if interaction_mode == InteractionMode::Plan {
        "plan"
    } else {
        match permission_mode {
            PermissionMode::Supervised => "default",
            PermissionMode::AutoAcceptEdits => "accept-edits",
            PermissionMode::Auto => "auto",
            PermissionMode::FullAccess | PermissionMode::Unknown => return None,
        }
    };
    let available = modes
        .available_modes
        .iter()
        .any(|mode| mode.id.0.as_ref() == desired);
    if !available || modes.current_mode_id.0.as_ref() == desired {
        return None;
    }
    Some(desired.to_owned())
}

/// Resolved metadata for one select-shaped ACP session config option.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectConfigOption {
    pub id: String,
    pub current_value: String,
    pub allowed_values: Vec<String>,
}

/// Finds a select-shaped config option by semantic category or fallback option id.
pub(crate) fn find_select_config_option(
    options: &[SessionConfigOption],
    category: SessionConfigOptionCategory,
    fallback_id: &str,
) -> Option<SelectConfigOption> {
    let option = options
        .iter()
        .find(|entry| entry.category.as_ref() == Some(&category))
        .or_else(|| {
            options
                .iter()
                .find(|entry| entry.id.0.as_ref() == fallback_id)
        })?;
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    let allowed_values = match &select.options {
        SessionConfigSelectOptions::Ungrouped(items) => items
            .iter()
            .map(|item| item.value.0.as_ref().to_owned())
            .collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| {
                group
                    .options
                    .iter()
                    .map(|item| item.value.0.as_ref().to_owned())
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(SelectConfigOption {
        id: option.id.0.as_ref().to_owned(),
        current_value: select.current_value.0.as_ref().to_owned(),
        allowed_values,
    })
}

/// Encodes a `session/set_config_option` request without an extra `type: "select"` field.
pub(crate) fn set_config_option_frame(
    id: u64,
    session_id: &str,
    config_id: &str,
    value: &str,
) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/set_config_option",
        "params": {
            "sessionId": session_id,
            "configId": config_id,
            "value": value,
        },
    })
}

/// Builds the ordered ACP `ContentBlock` list for a user message and its resolved attachments.
///
/// A host instruction for a fresh session is appended as its own trailing text block, leaving the
/// user text and attachment blocks unchanged.
pub(crate) fn build_prompt_blocks(
    text: &str,
    attachments: &[ResolvedAttachment],
    supports_image: bool,
    session_instructions: Option<&str>,
) -> Result<Vec<ContentBlock>, AdapterError> {
    let mut blocks = Vec::with_capacity(attachments.len() + 2);
    for attachment in attachments {
        if supports_image && attachment.mime_type.starts_with("image/") {
            let encoded = attachment.encode_base64()?;
            blocks.push(ContentBlock::Image(ImageContent::new(
                encoded,
                attachment.mime_type.clone(),
            )));
        } else {
            let link = ResourceLink::new(attachment.filename.clone(), file_uri(&attachment.path))
                .mime_type(attachment.mime_type.clone());
            blocks.push(ContentBlock::ResourceLink(link));
        }
    }
    if !text.is_empty() || blocks.is_empty() {
        blocks.push(ContentBlock::Text(TextContent::new(text.to_owned())));
    }
    if let Some(instruction) = session_instructions.filter(|instruction| !instruction.is_empty()) {
        blocks.push(ContentBlock::Text(TextContent::new(instruction.to_owned())));
    }
    Ok(blocks)
}

/// Formats a local filesystem path as an RFC 8089 `file://` URI with percent-encoded path bytes.
pub(crate) fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(raw.len() + 8);
    if raw.starts_with('/') {
        encoded.push_str("file://");
    } else {
        encoded.push_str("file:///");
    }
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Encodes a typed v1 request as a JSON-RPC 2.0 request frame.
pub(crate) fn request_frame<R: JsonRpcMessage>(
    id: u64,
    request: &R,
) -> Result<Value, AdapterError> {
    let message = encode(request)?;
    Ok(json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": message.0,
        "params": message.1,
    }))
}

/// Encodes a typed v1 notification as a JSON-RPC 2.0 notification frame.
pub(crate) fn notification_frame<N: JsonRpcNotification>(
    notification: &N,
) -> Result<Value, AdapterError> {
    let message = encode(notification)?;
    Ok(json!({
        "jsonrpc": "2.0",
        "method": message.0,
        "params": message.1,
    }))
}

fn encode<M: JsonRpcMessage>(message: &M) -> Result<(String, Value), AdapterError> {
    let method = message.method().to_owned();
    let untyped = message
        .to_untyped_message()
        .map_err(|error| AdapterError::Protocol(format!("could not encode {method}: {error}")))?;
    Ok((method, untyped.params))
}

/// Reports whether a JSON-RPC error object indicates missing or rejected credentials.
pub(crate) fn is_auth_error(error: &Value) -> bool {
    if error.get("code").and_then(Value::as_i64) == Some(ACP_AUTH_REQUIRED_CODE) {
        return true;
    }
    let Some(message) = error.get("message").and_then(Value::as_str) else {
        return false;
    };
    let lowered = message.to_lowercase();
    lowered.contains("authentication required")
        || lowered.contains("auth required")
        || executable::mentions_auth_failure(message)
}

/// Parses permission prompt metadata and offered options from `session/request_permission` params.
pub(crate) fn extract_permission_request(
    params: &Value,
) -> (Option<String>, Option<String>, Vec<PermissionOption>) {
    let tool_name = params
        .pointer("/toolCall/name")
        .and_then(Value::as_str)
        .or_else(|| params.pointer("/toolCall/title").and_then(Value::as_str))
        .or_else(|| params.get("toolCallId").and_then(Value::as_str))
        .map(str::to_owned);
    let command = params
        .pointer("/toolCall/rawInput/command")
        .and_then(Value::as_str)
        .or_else(|| {
            params
                .pointer("/toolCall/rawInput/CommandLine")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            params
                .pointer("/toolCall/args/CommandLine")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            params
                .pointer("/toolCall/args/command")
                .and_then(Value::as_str)
        })
        .map(str::to_owned);
    let options = params
        .get("options")
        .and_then(|raw| serde_json::from_value::<Vec<PermissionOption>>(raw.clone()).ok())
        .unwrap_or_default();
    (tool_name, command, options)
}

/// Chooses the offered `optionId` matching `decision` by `PermissionOptionKind`.
///
/// Agents name their options differently (for example `allow`/`deny` in Antigravity vs
/// `allow_once`/`reject_once` in other ACP agents), so selection matches the semantic `kind`
/// advertised in the request and falls back to the standard id only when no options were offered.
pub(crate) fn select_permission_option_id(
    options: &[PermissionOption],
    decision: &ApprovalDecision,
) -> String {
    let preferred_kinds: &[PermissionOptionKind] = match decision.outcome {
        ApprovalOutcome::Approved | ApprovalOutcome::Answered => {
            if decision.modified_input.as_ref() == Some(&Value::String("always".to_owned())) {
                &[
                    PermissionOptionKind::AllowAlways,
                    PermissionOptionKind::AllowOnce,
                ]
            } else {
                &[
                    PermissionOptionKind::AllowOnce,
                    PermissionOptionKind::AllowAlways,
                ]
            }
        }
        _ => &[
            PermissionOptionKind::RejectOnce,
            PermissionOptionKind::RejectAlways,
        ],
    };

    for kind in preferred_kinds {
        if let Some(option) = options.iter().find(|entry| &entry.kind == kind) {
            return option.option_id.0.as_ref().to_owned();
        }
    }

    match decision.outcome {
        ApprovalOutcome::Approved | ApprovalOutcome::Answered => {
            if decision.modified_input.as_ref() == Some(&Value::String("always".to_owned())) {
                "allow_always".to_owned()
            } else {
                "allow_once".to_owned()
            }
        }
        _ => "reject_once".to_owned(),
    }
}

/// Builds the question payload of an ACP form elicitation, or nothing when the request uses a
/// mode or schema this host cannot render.
///
/// ACP form elicitation uses the same JSON Schema object as MCP forms: each property becomes one
/// ordered question with the field's own title/description and `enum`/`oneOf` choices, and an
/// array-typed enum becomes a multi-select field. An empty form carries nothing to ask and is
/// treated as unrenderable so the agent can fall back instead of blocking on a blank dialog.
pub(crate) fn elicitation_payload(params: &Value) -> Option<Value> {
    if params.get("mode").and_then(Value::as_str) != Some("form") {
        return None;
    }
    let schema = params.get("requestedSchema")?;
    let properties = schema.get("properties")?.as_object()?;
    if properties.is_empty() {
        return None;
    }
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|required| required.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let questions: Vec<Value> = elicitation_questions(properties)
        .into_iter()
        .map(|(key, property, other_key)| {
            let options = elicitation_options(property);
            let multiple = property.get("type").and_then(Value::as_str) == Some("array");
            let offered_options = !options.is_empty();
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
                "isOther": other_key.is_some() || !offered_options,
            })
        })
        .collect();
    Some(json!({
        "questions": questions,
        "message": params.get("message").cloned().unwrap_or(Value::Null),
    }))
}

/// Returns the ordered schema properties that become visible questions.
///
/// Antigravity pairs every question with a trailing `<key>_other` free-form property for write-in
/// answers. That companion is folded into its base question's custom-answer row rather than
/// surfacing as a second question.
fn elicitation_questions(
    properties: &serde_json::Map<String, Value>,
) -> Vec<(&String, &Value, Option<String>)> {
    properties
        .iter()
        .filter_map(|(key, property)| {
            if let Some(base) = key.strip_suffix("_other")
                && other_companion_key(properties, base).as_deref() == Some(key.as_str())
            {
                return None;
            }
            Some((key, property, other_companion_key(properties, key)))
        })
        .collect()
}

/// Finds the free-form companion property beside one offered question, when the schema has one.
fn other_companion_key(properties: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    let other_key = format!("{key}_other");
    let other = properties.get(&other_key)?;
    (other.get("type").and_then(Value::as_str) == Some("string")
        && elicitation_options(other).is_empty())
    .then_some(other_key)
}

/// Whether a submitted answer is a typed write-in rather than one of the question's offered values.
fn is_write_in(property: &Value, chosen: &str) -> bool {
    let offered = elicitation_options(property);
    !offered.is_empty()
        && !offered
            .iter()
            .any(|option| option.get("value").and_then(Value::as_str) == Some(chosen))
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

/// Builds the accepted result of an ACP form elicitation from the ordered answers.
///
/// ACP `elicitation/create` replies flatten `action` into the JSON-RPC result; content keys stay
/// the schema property names in the same order the question payload exposed them, and each value
/// is coerced to its declared schema type.
pub(crate) fn elicitation_accept_result(params: &Value, answers: &UserInputAnswers) -> Value {
    let mut content = serde_json::Map::new();
    if let Some(properties) = params
        .get("requestedSchema")
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
    {
        for (index, (key, property, other_key)) in
            elicitation_questions(properties).into_iter().enumerate()
        {
            let group = answers.groups.get(index);
            let selected: Vec<&String> = group
                .map(|values| {
                    values
                        .iter()
                        .filter(|value| !value.trim().is_empty())
                        .collect()
                })
                .unwrap_or_else(|| {
                    answers
                        .answers
                        .get(index)
                        .filter(|value| !value.trim().is_empty())
                        .into_iter()
                        .collect()
                });
            if selected.is_empty() {
                continue;
            }
            if let Some(other_key) = other_key
                && selected.len() == 1
                && is_write_in(property, selected[0])
            {
                content.insert(other_key, json!(selected[0]));
                continue;
            }
            content.insert(key.clone(), elicitation_value(property, &selected));
        }
    }
    json!({
        "action": "accept",
        "content": Value::Object(content),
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

/// Encodes a spec-compliant ACP v1 `session/request_permission` response.
pub(crate) fn permission_selected_reply(raw_id: Value, option_id: &str) -> Value {
    let response = RequestPermissionResponse::new(RequestPermissionOutcome::Selected(
        SelectedPermissionOutcome::new(option_id.to_owned()),
    ));
    let result = serde_json::to_value(&response).unwrap_or_else(|_| {
        json!({
            "outcome": {
                "outcome": "selected",
                "optionId": option_id,
            }
        })
    });
    json!({
        "jsonrpc": "2.0",
        "id": raw_id,
        "result": result,
    })
}

/// Parses a `session/update` notification into its session id and typed update.
pub(crate) fn session_update(frame: &Value) -> Option<(String, SessionUpdate)> {
    let params = frame.get("params")?;
    match SessionNotification::parse_message(SESSION_UPDATE, params) {
        Ok(notification) => Some((notification.session_id.to_string(), notification.update)),
        Err(error) => {
            tracing::debug!(%error, "ignored an unreadable ACP session update");
            None
        }
    }
}

/// Parses a raw `compaction_update` frame, including variants with optional token counts.
pub(crate) fn compaction_update(frame: &Value) -> Option<(String, NormalizedAgentEvent)> {
    let params = frame.get("params")?;
    let session = params.get("sessionId")?.as_str()?.to_owned();
    let update = params.get("update")?;
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("compaction_update") {
        return None;
    }
    let failed = update.get("status").and_then(Value::as_str) == Some("failed");
    Some((
        session,
        NormalizedAgentEvent::ContextCompacted {
            before_tokens: update.get("beforeTokens").and_then(Value::as_u64),
            after_tokens: update.get("afterTokens").and_then(Value::as_u64),
            failed,
            reason: failed.then(|| {
                update
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("context compaction failed")
                    .to_owned()
            }),
        },
    ))
}

/// Resolves tool call input, preferring typed `rawInput` and falling back to non-standard `args`.
pub(crate) fn extract_tool_call_input(frame: &Value, raw_input: Option<&Value>) -> Value {
    match raw_input {
        Some(value) if !value.is_null() => value.clone(),
        _ => frame
            .pointer("/params/update/args")
            .cloned()
            .unwrap_or(Value::Null),
    }
}

/// Extracts output preview, exit code and file diff metadata from one `ToolCallUpdate`.
pub(crate) fn extract_tool_update_details(
    update: &ToolCallUpdate,
) -> (Option<String>, Option<i32>, Option<ToolCallMetadata>) {
    let mut text_parts = Vec::new();
    let mut files = Vec::new();

    if let Some(items) = update.fields.content.as_deref() {
        for item in items {
            match item {
                ToolCallContent::Content(content) => {
                    if let ContentBlock::Text(text) = &content.content
                        && !text.text.is_empty()
                    {
                        text_parts.push(text.text.as_str());
                    }
                }
                ToolCallContent::Diff(diff) => {
                    files.push(tool_file_change_from_diff(diff));
                }
                _ => {}
            }
        }
    }

    let exit_code = update.fields.raw_output.as_ref().and_then(|raw| {
        raw.get("exit_code")
            .or_else(|| raw.get("exitCode"))
            .and_then(Value::as_i64)
            .and_then(|code| i32::try_from(code).ok())
    });

    let preview = if !text_parts.is_empty() {
        Some(text_parts.join(""))
    } else {
        update.fields.raw_output.as_ref().and_then(raw_output_text)
    };

    let metadata = (!files.is_empty()).then_some(ToolCallMetadata {
        files,
        ..ToolCallMetadata::default()
    });

    (preview, exit_code, metadata)
}

fn raw_output_text(raw: &Value) -> Option<String> {
    if let Some(text) = raw.as_str() {
        return (!text.is_empty()).then(|| text.to_owned());
    }
    raw.get("output")
        .or_else(|| raw.get("stdout"))
        .or_else(|| raw.get("text"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn tool_file_change_from_diff(diff: &Diff) -> ToolFileChange {
    let path = diff.path.to_string_lossy().into_owned();
    let old_lines: Vec<&str> = diff
        .old_text
        .as_deref()
        .map(|text| text.lines().collect())
        .unwrap_or_default();
    let new_lines: Vec<&str> = diff.new_text.lines().collect();

    let mut rendered = String::new();
    rendered.push_str(&format!("--- a/{path}\n+++ b/{path}\n"));
    for line in &old_lines {
        rendered.push('-');
        rendered.push_str(line);
        rendered.push('\n');
    }
    for line in &new_lines {
        rendered.push('+');
        rendered.push_str(line);
        rendered.push('\n');
    }

    ToolFileChange {
        path,
        additions: u32::try_from(new_lines.len()).ok(),
        deletions: u32::try_from(old_lines.len()).ok(),
        diff: Some(rendered),
        is_new: diff.old_text.is_none().then_some(true),
        edit_count: None,
    }
}

/// Extracts `TurnUsage` from an ACP `session/prompt` result payload.
pub(crate) fn extract_prompt_usage(result: &Value) -> Option<TurnUsage> {
    let parsed = serde_json::from_value::<PromptResponse>(result.clone()).ok()?;
    let usage = parsed.usage?;
    let total_tokens = if usage.total_tokens > 0 {
        usage.total_tokens
    } else {
        usage.input_tokens.saturating_add(usage.output_tokens)
    };
    Some(TurnUsage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        total_tokens,
        cost_usd: None,
        generation_ms: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn antigravity_form() -> Value {
        json!({
            "mode": "form",
            "message": "The agent has 2 questions.",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "Which architecture?",
                        "oneOf": [
                            { "const": "opt_a", "title": "Option A" },
                            { "const": "opt_b", "title": "Option B" },
                        ],
                    },
                    "q1_other": {
                        "type": "string",
                        "title": "Optional free-form answer to: Which architecture?",
                    },
                    "q2": {
                        "type": "array",
                        "title": "Which features?",
                        "items": { "type": "string", "enum": ["grab", "draw"] },
                    },
                    "q2_other": {
                        "type": "string",
                        "title": "Optional free-form answer to: Which features?",
                    },
                },
                "required": ["q1", "q2"],
            },
        })
    }

    #[test]
    fn elicitation_payload_folds_antigravity_other_companions_into_their_questions() {
        let payload = elicitation_payload(&antigravity_form()).expect("renderable form");
        let questions = payload["questions"].as_array().expect("questions");
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0]["id"], json!("q1"));
        assert_eq!(questions[0]["multiSelect"], json!(false));
        assert_eq!(questions[0]["isOther"], json!(true));
        assert_eq!(questions[1]["id"], json!("q2"));
        assert_eq!(questions[1]["multiSelect"], json!(true));
        assert_eq!(questions[1]["isOther"], json!(true));
    }

    #[test]
    fn elicitation_accept_result_routes_offered_and_write_in_answers_to_their_schema_keys() {
        let params = antigravity_form();
        let offered = elicitation_accept_result(
            &params,
            &UserInputAnswers {
                answers: vec!["opt_b".into(), "grab".into()],
                groups: vec![vec!["opt_b".into()], vec!["grab".into(), "draw".into()]],
            },
        );
        assert_eq!(
            offered["content"],
            json!({ "q1": "opt_b", "q2": ["grab", "draw"] })
        );

        let write_in = elicitation_accept_result(
            &params,
            &UserInputAnswers {
                answers: vec!["opt_a".into(), "ship it".into()],
                groups: vec![vec!["opt_a".into()], vec!["ship it".into()]],
            },
        );
        assert_eq!(
            write_in["content"],
            json!({ "q1": "opt_a", "q2_other": "ship it" })
        );
    }

    #[test]
    fn elicitation_payload_keeps_the_hidden_custom_row_for_plain_schemas_with_choices() {
        let params = json!({
            "mode": "form",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "region": {
                        "type": "string",
                        "title": "Which region?",
                        "enum": ["eu", "us"],
                    },
                },
            },
        });
        let payload = elicitation_payload(&params).expect("renderable form");
        assert_eq!(payload["questions"][0]["isOther"], json!(false));
    }
}
