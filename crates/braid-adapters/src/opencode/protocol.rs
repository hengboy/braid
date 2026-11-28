//! Wire helpers for the OpenCode v2 HTTP and server-sent-event protocol.
//!
//! The server streams `data:` frames whose JSON payloads carry a `type` tag. This module decodes
//! those frames incrementally, normalises the events the host understands and builds the reply
//! bodies the server expects for approvals and forms.

use braid_core::ports::{NormalizedAgentEvent, UserInputAnswers};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ToolCallStatus, TurnUsage,
};
use serde_json::{Value, json};

/// Incremental decoder for one server-sent-event response body.
///
/// Transport chunks split at arbitrary byte boundaries, so complete lines are consumed from a
/// pending buffer and only a blank line ends a frame. Every field except `data` is ignored because
/// the host reacts to the JSON payload alone.
#[derive(Default)]
pub struct SseDecoder {
    pending: String,
    data: Vec<String>,
}

impl SseDecoder {
    /// Appends one transport chunk and returns every payload it completed.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.pending.push_str(chunk);
        let mut payloads = Vec::new();
        loop {
            let Some(index) = self.pending.find('\n') else {
                break;
            };
            let line: String = self.pending.drain(..=index).collect();
            let line = line.trim_end_matches('\n').trim_end_matches('\r');
            if line.is_empty() {
                if !self.data.is_empty() {
                    payloads.push(self.data.join("\n"));
                    self.data.clear();
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                self.data
                    .push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
            }
        }
        payloads
    }
}

/// Reports whether a decoded payload is the server's readiness announcement.
pub fn is_connected(payload: &str) -> bool {
    serde_json::from_str::<Value>(payload)
        .is_ok_and(|frame| frame.get("type").and_then(Value::as_str) == Some("server.connected"))
}

/// Translates one payload into a normalised event, dropping unknown types and foreign sessions.
///
/// OpenCode broadcasts every session on one stream, so an event that names another session must not
/// leak into this turn. Event types introduced by a newer server are ignored rather than failing
/// the whole stream.
pub fn translate(frame: &Value, session_id: &str) -> Option<NormalizedAgentEvent> {
    if let Some(event_session) = frame.get("session_id").and_then(Value::as_str)
        && event_session != session_id
    {
        return None;
    }
    let kind = frame.get("type").and_then(Value::as_str)?;
    Some(match kind {
        "session.text.delta" => NormalizedAgentEvent::TextDelta {
            text: non_empty(frame, "text")?,
        },
        "session.reasoning.delta" => NormalizedAgentEvent::ReasoningDelta {
            text: non_empty(frame, "text")?,
        },
        "session.tool.started" => NormalizedAgentEvent::ToolStarted {
            tool_call_id: text_field(frame, "tool_call_id"),
            name: frame
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_owned(),
            input: frame.get("input").cloned().unwrap_or(Value::Null),
        },
        "session.tool.output" => NormalizedAgentEvent::ToolOutput {
            tool_call_id: text_field(frame, "tool_call_id"),
            chunk: text_field(frame, "chunk"),
        },
        "session.tool.completed" => NormalizedAgentEvent::ToolCompleted {
            tool_call_id: text_field(frame, "tool_call_id"),
            status: tool_status(frame.get("status")),
            output_preview: frame
                .get("output_preview")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        "permission.asked" => NormalizedAgentEvent::ApprovalRequested {
            request_id: text_field(frame, "request_id"),
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest {
                tool_name: frame
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                command: frame
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                payload: frame.get("payload").cloned().unwrap_or(Value::Null),
            },
        },
        "form.created" => NormalizedAgentEvent::ApprovalRequested {
            request_id: text_field(frame, "request_id"),
            kind: ApprovalKind::UserInputQuestion,
            request: ApprovalRequest {
                tool_name: None,
                command: None,
                payload: frame.get("payload").cloned().unwrap_or(Value::Null),
            },
        },
        "session.execution.completed" => NormalizedAgentEvent::TurnCompleted {
            usage: usage(frame.get("usage")),
        },
        "session.execution.failed" => NormalizedAgentEvent::TurnFailed {
            error_code: frame
                .get("error_code")
                .and_then(Value::as_str)
                .unwrap_or("execution_failed")
                .to_owned(),
            message: frame
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("opencode reported a failed execution")
                .to_owned(),
        },
        _ => return None,
    })
}

/// Parses the running token accounting a `session.usage.updated` frame carries.
///
/// The server publishes usage before the completion frame, so the adapter keeps the newest value and
/// lets a completion without its own accounting reuse it. A frame naming another session is ignored
/// just like every other event of that foreign session.
pub fn usage_update(frame: &Value, session_id: &str) -> Option<TurnUsage> {
    if frame.get("type").and_then(Value::as_str) != Some("session.usage.updated") {
        return None;
    }
    if let Some(event_session) = frame.get("session_id").and_then(Value::as_str)
        && event_session != session_id
    {
        return None;
    }
    usage(frame.get("usage"))
}

/// Reads the session identifier a create or fork response carries.
pub fn session_id_of(response: &Value) -> Option<String> {
    response
        .get("session_id")
        .or_else(|| response.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Builds the permission reply body for one decision.
///
/// A plain approval grants the single request, an approval whose modified input is `always` stores
/// the broader grant, and a denial or an unknowable outcome rejects so a newer peer can never turn
/// an unrecognised value into consent.
pub fn permission_reply(decision: &ApprovalDecision) -> Value {
    match decision.outcome {
        ApprovalOutcome::Approved => {
            if decision.modified_input.as_ref().and_then(Value::as_str) == Some("always") {
                json!({ "response": "always" })
            } else {
                json!({ "response": "once" })
            }
        }
        ApprovalOutcome::Answered => {
            let mut body = json!({ "response": "once" });
            if let Some(answer) = decision
                .answer
                .as_deref()
                .or_else(|| decision.modified_input.as_ref().and_then(Value::as_str))
            {
                body["answer"] = Value::String(answer.to_owned());
            }
            body
        }
        ApprovalOutcome::Denied | ApprovalOutcome::Cancelled | ApprovalOutcome::Unknown => {
            json!({ "response": "reject" })
        }
    }
}

/// Builds the form reply body for the answers of one structured question.
pub fn form_reply(answers: &UserInputAnswers) -> Value {
    json!({ "answers": answers.answers })
}

/// Extracts the text of the last assistant message in a session-history response.
///
/// Reconciliation only needs the answer that the provider persisted, so every text part of the
/// newest assistant message is concatenated and a session without such a message yields `None`.
pub fn last_assistant_text(response: &Value) -> Option<String> {
    response
        .get("messages")?
        .as_array()?
        .iter()
        .rev()
        .find_map(|message| {
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            let text: String = message
                .get("parts")?
                .as_array()?
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect();
            (!text.is_empty()).then_some(text)
        })
}

/// Returns the part of the persisted answer that was never streamed to the host.
///
/// The streamed prefix is matched character by character against the recovered text; a recovered
/// answer that diverges after a shared prefix contributes only its own remainder, and an answer
/// already fully streamed contributes nothing.
pub fn unstreamed_suffix(streamed: &str, final_text: &str) -> Option<String> {
    let common = streamed
        .chars()
        .zip(final_text.chars())
        .take_while(|(streamed, recovered)| streamed == recovered)
        .count();
    let suffix: String = final_text.chars().skip(common).collect();
    (!suffix.is_empty()).then_some(suffix)
}

/// Parses the token accounting of a completion payload.
pub fn usage(value: Option<&Value>) -> Option<TurnUsage> {
    let value = value?;
    let input_tokens = value
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = value
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = value
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(input_tokens + output_tokens);
    Some(TurnUsage {
        input_tokens,
        output_tokens,
        total_tokens,
        cost_usd: value.get("cost_usd").and_then(Value::as_f64),
    })
}

fn text_field(frame: &Value, key: &str) -> String {
    frame
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn non_empty(frame: &Value, key: &str) -> Option<String> {
    frame
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn tool_status(value: Option<&Value>) -> ToolCallStatus {
    match value.and_then(Value::as_str) {
        Some("failed") => ToolCallStatus::Failed,
        Some("cancelled") => ToolCallStatus::Cancelled,
        Some("running") => ToolCallStatus::Running,
        _ => ToolCallStatus::Completed,
    }
}
