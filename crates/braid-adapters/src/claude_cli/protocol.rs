//! Wire shapes of the Claude Code `stream-json` protocol.
//!
//! A turn is a pair of newline-delimited JSON streams: user and control-response frames on stdin,
//! system/assistant/user/result/control-request frames on stdout.

use braid_core::ports::{AdapterError, ResolvedAttachment, UserInputAnswers};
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

pub(crate) fn control_response(request_id: &str, allow: bool, answer: Option<&str>) -> Value {
    let decision = if allow {
        json!({ "behavior": "allow" })
    } else {
        json!({
            "behavior": "deny",
            "message": "Permission denied by Braid host policy.",
        })
    };
    let mut response = json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": decision,
        },
    });
    if let Some(answer) = answer {
        response["response"]["response"]["message"] = Value::String(answer.to_owned());
    }
    response
}

pub(crate) fn control_request(request_id: &str, request: Value) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": request })
}

/// Builds the `answers` map of an `AskUserQuestion` reply.
///
/// The CLI keys the map by each question's own `question` text and accepts either one label or an
/// array for a multi-select question. Questions are zipped with the ordered answers the client
/// submitted, so a missing answer contributes no key instead of an invented one.
pub(crate) fn question_answers(questions: &[Value], answers: &UserInputAnswers) -> Value {
    let mut map = serde_json::Map::new();
    for (index, (question, answer)) in questions.iter().zip(answers.answers.iter()).enumerate() {
        let Some(key) = question
            .get("question")
            .and_then(Value::as_str)
            .or_else(|| question.get("header").and_then(Value::as_str))
            .filter(|key| !key.is_empty())
        else {
            continue;
        };
        let multi = question
            .get("multiSelect")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let selected: Vec<&String> = answers
            .groups
            .get(index)
            .map(|group| {
                group
                    .iter()
                    .filter(|value| !value.trim().is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let value = if multi {
            if selected.is_empty() {
                json!([])
            } else {
                json!(selected)
            }
        } else {
            json!(answer)
        };
        map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

/// Builds the allow reply of an `AskUserQuestion` control request.
///
/// The tool runs with `updatedInput` carrying the original questions and the answered map, which is
/// how the SDK hands a clarifying answer back to the model.
pub(crate) fn question_control_response(
    request_id: &str,
    questions: Value,
    answers: Value,
) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {
                "behavior": "allow",
                "updatedInput": {
                    "questions": questions,
                    "answers": answers,
                },
            },
        },
    })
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
        generation_ms: None,
    })
}

/// Current context-window occupancy of one request's `usage` object.
///
/// A request's context is its whole prompt — fresh input plus both cache buckets — together with
/// its completion; a field the provider omits counts as zero. An object carrying none of the four
/// token fields reports nothing.
pub(crate) fn context_tokens(usage: &Value) -> Option<u64> {
    let tokens: Vec<u64> = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .filter_map(|key| usage.get(*key).and_then(Value::as_u64))
    .collect();
    if tokens.is_empty() {
        return None;
    }
    Some(tokens.iter().sum())
}

/// Occupancy reported by a main `assistant` frame's `message.usage`.
pub(crate) fn assistant_context_tokens(frame: &Value) -> Option<u64> {
    frame.pointer("/message/usage").and_then(context_tokens)
}

/// The model context-window limit a `result` frame reports in its `modelUsage` map.
///
/// A known selected model only uses its own row: when the map has no row for it — or that row
/// carries no positive `contextWindow` — no window is reported, so another model's limit is never
/// borrowed for it. Only when the model is truly unknown is the first row with a positive limit
/// used.
pub(crate) fn model_context_window(frame: &Value, model: Option<&str>) -> Option<u64> {
    let map = frame.get("modelUsage")?.as_object()?;
    let window_of = |row: &Value| {
        row.get("contextWindow")
            .and_then(Value::as_u64)
            .filter(|window| *window > 0)
    };
    match model {
        Some(model) => map.get(model).and_then(window_of),
        None => map.values().find_map(window_of),
    }
}

/// Whether a result error message indicates missing or rejected credentials.
pub(crate) fn mentions_auth(message: &str) -> bool {
    let lowered = message.to_lowercase();
    ["login", "api key", "auth"]
        .iter()
        .any(|needle| lowered.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_control_response_carries_the_policy_message() {
        let denied = control_response("req-deny", false, None);
        assert_eq!(denied["type"], json!("control_response"));
        assert_eq!(denied["response"]["subtype"], json!("success"));
        assert_eq!(denied["response"]["request_id"], json!("req-deny"));
        assert_eq!(denied["response"]["response"]["behavior"], json!("deny"));
        assert_eq!(
            denied["response"]["response"]["message"],
            json!("Permission denied by Braid host policy.")
        );
        assert!(
            denied["response"]["response"]
                .get("updatedPermissions")
                .is_none()
        );

        let answered_denial = control_response("req-deny-answer", false, Some("blocked by user"));
        assert_eq!(
            answered_denial["response"]["response"]["message"],
            json!("blocked by user")
        );
    }

    #[test]
    fn allow_control_response_keeps_its_shape() {
        let allowed = control_response("req-allow", true, None);
        assert_eq!(allowed["response"]["response"]["behavior"], json!("allow"));
        assert!(allowed["response"]["response"].get("message").is_none());

        let answered = control_response("req-answered", true, Some("Use staging"));
        assert_eq!(
            answered["response"]["response"]["message"],
            json!("Use staging")
        );
    }
}
