//! Wire shapes of the Claude Code `stream-json` protocol.
//!
//! A turn is a pair of newline-delimited JSON streams: user and control-response frames on stdin,
//! system/assistant/user/result/control-request frames on stdout.

use braid_protocol::domain::TurnUsage;
use serde_json::{Value, json};

/// Builds the first or a steering user frame.
pub(crate) fn user_frame(text: &str, session: Option<&str>) -> Value {
    let mut frame = json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{ "type": "text", "text": text }],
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
