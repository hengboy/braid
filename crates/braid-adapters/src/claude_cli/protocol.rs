//! Wire shapes of the Claude Code `stream-json` protocol.
//!
//! A turn is a pair of newline-delimited JSON streams: user and control-response frames on stdin,
//! system/assistant/user/result/control-request frames on stdout.

use braid_core::ports::{AdapterError, ResolvedAttachment};
use braid_protocol::domain::TurnUsage;
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::ChildStdout;

use crate::process;

/// Whether an attachment media type can be inlined as an Anthropic base64 image block.
pub(crate) fn is_inline_image(mime_type: &str) -> bool {
    matches!(
        mime_type,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

/// Builds the Anthropic content blocks of one user turn.
///
/// The user text comes first. Images are inlined as base64 `image` blocks carrying their exact
/// media type, while every other attachment becomes path metadata: a labelled text block followed
/// by the blob path in its own block, so the model receives an exact path it can open instead of
/// file bytes.
pub(crate) fn user_content(
    text: &str,
    attachments: &[ResolvedAttachment],
) -> Result<Vec<Value>, AdapterError> {
    let mut content = vec![json!({ "type": "text", "text": text })];
    for attachment in attachments {
        if is_inline_image(&attachment.mime_type) {
            let data = attachment.encode_base64()?;
            content.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": attachment.mime_type,
                    "data": data,
                },
            }));
        } else {
            content.push(json!({
                "type": "text",
                "text": format!(
                    "Attachment {} ({}) on disk:",
                    attachment.filename, attachment.mime_type
                ),
            }));
            content.push(json!({
                "type": "text",
                "text": attachment.path.to_string_lossy(),
            }));
        }
    }
    Ok(content)
}

/// Builds a user frame from already assembled Anthropic content blocks.
pub(crate) fn user_frame_with_content(content: Vec<Value>, session: Option<&str>) -> Value {
    let mut frame = json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": content,
        },
    });
    if let Some(session) = session {
        frame["session_id"] = Value::String(session.to_owned());
    }
    frame
}

/// Builds the answer to a `control_request` permission prompt.
pub(crate) fn control_response(request_id: &str, allow: bool, answer: Option<&str>) -> Value {
    let mut response = json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {
                "behavior": if allow { "allow" } else { "deny" },
            },
        },
    });
    if let Some(answer) = answer {
        response["response"]["response"]["message"] = Value::String(answer.to_owned());
    }
    response
}

/// Builds a `control_request` frame for the CLI's control channel.
pub(crate) fn control_request(request_id: &str, request: Value) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": request })
}

/// Waits for the `control_response` matching `request_id` and returns its payload.
///
/// The CLI wraps every answer as `{ "type": "control_response", "response": { "request_id": ...,
/// "response": <payload> } }`; unrelated frames on the same stream are skipped.
pub(crate) async fn await_control_response(
    reader: &mut BufReader<ChildStdout>,
    request_id: &str,
) -> Result<Value, AdapterError> {
    loop {
        let Some(line) = process::read_line(reader)
            .await
            .map_err(|error| AdapterError::Io(error.to_string()))?
        else {
            return Err(AdapterError::Io(
                "claude closed stdout during the control exchange".to_owned(),
            ));
        };
        if line.is_empty() {
            continue;
        }
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if frame.get("type").and_then(Value::as_str) != Some("control_response") {
            continue;
        }
        let Some(response) = frame.get("response") else {
            continue;
        };
        if response.get("request_id").and_then(Value::as_str) != Some(request_id) {
            continue;
        }
        if response.get("subtype").and_then(Value::as_str) == Some("error") {
            return Err(AdapterError::Protocol(
                "claude rejected the control request".to_owned(),
            ));
        }
        return Ok(response.get("response").cloned().unwrap_or(Value::Null));
    }
}

/// Extracts a command string from a tool input object.
pub(crate) fn command_text(input: Option<&Value>) -> Option<String> {
    let command = input?.get("command")?;
    match command {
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

/// Renders a tool result payload into a short preview.
pub(crate) fn result_preview(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            let joined = parts
                .iter()
                .filter_map(|part| {
                    part.get("text")
                        .and_then(Value::as_str)
                        .or_else(|| part.get("content").and_then(Value::as_str))
                })
                .collect::<Vec<_>>()
                .join("");
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

/// Maps the snake_case usage object reported by a result frame.
pub(crate) fn usage(value: Option<&Value>) -> Option<TurnUsage> {
    let value = value?;
    let input = value
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let output = value
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    Some(TurnUsage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: input + output,
        cost_usd: value.get("total_cost_usd").and_then(Value::as_f64),
    })
}

/// Whether a result error message indicates missing or rejected credentials.
pub(crate) fn mentions_auth(message: &str) -> bool {
    let lowered = message.to_lowercase();
    ["login", "api key", "auth"]
        .iter()
        .any(|needle| lowered.contains(needle))
}
