//! Wire helpers for the OpenCode v2 HTTP and server-sent-event protocol.
//!
//! The server streams `data:` frames whose JSON payloads carry a `type` tag. This module decodes
//! those frames incrementally, normalises the events the host understands and builds the reply
//! bodies the server expects for approvals and forms.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::provider_message::sanitize_provider_message;
use braid_core::ports::{NormalizedAgentEvent, UserInputAnswers};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, BackgroundTaskStatus,
    PermissionMode, SubagentItemKind, SubagentStatus, ToolCallMetadata, ToolCallStatus, TurnUsage,
};
use braid_protocol::host::ModelDescriptor;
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

/// Reports whether a `GET /api/model` response carries at least one raw catalog row.
///
/// A server that just started answers with an empty `data` array until its providers are loaded, so
/// only a non-empty array proves the catalog has settled. An absent or non-array `data` is not a
/// settled catalog either.
pub fn catalog_has_rows(response: &Value) -> bool {
    response
        .get("data")
        .and_then(Value::as_array)
        .is_some_and(|rows| !rows.is_empty())
}

/// The enabled providers of a `GET /api/provider` answer and the model restriction they imply.
///
/// Enablement is carried by each provider's activation, while the `models` object is an optional
/// additional restriction: a provider that declares one admits only the model ids it lists, and a
/// provider that declares none admits every model the server already lists for it.
#[derive(Debug, Default)]
pub struct EnabledProviders {
    /// Enabled providers, each mapped to its listed model ids or to `None` when unrestricted.
    providers: HashMap<String, Option<HashSet<String>>>,
    /// Whether any provider row declares a model map, which makes the restriction authoritative.
    has_model_maps: bool,
}

impl EnabledProviders {
    /// Reports whether an enabled provider admits one catalog row's model.
    ///
    /// A provider absent from the snapshot admits nothing, which keeps rows of an auto-detected
    /// provider out of a configured catalog. A provider without a model map admits every model of
    /// its own rows; one with a map admits only the ids that map lists.
    fn admits(&self, provider: &str, model: &str) -> bool {
        self.providers
            .get(provider)
            .is_some_and(|models| models.as_ref().is_none_or(|models| models.contains(model)))
    }
}

/// Reads the enabled-provider snapshot a `GET /api/provider` answer carries.
///
/// Returns `None` when the answer has no provider `data` array or an empty one, because such a
/// snapshot cannot describe the catalog and the caller must keep the stable catalog unfiltered.
/// Only a provider whose activation is `enabled` is kept; one that instead reports a plain `enabled`
/// flag is accepted only when no activation field is present. Each kept provider carries its
/// `models` ids when that field is a JSON object, even an empty one, and carries no restriction when
/// the field is absent or not an object, so an answer that only reports activation never removes a
/// provider's rows. The snapshot also remembers whether any provider row declared a model map.
pub fn enabled_providers(response: &Value) -> Option<EnabledProviders> {
    let providers = response.get("data")?.as_array()?;
    if providers.is_empty() {
        return None;
    }
    let mut snapshot = EnabledProviders::default();
    for provider in providers {
        let activation = provider.get("activation").and_then(Value::as_str);
        let is_enabled = activation == Some("enabled")
            || (activation.is_none()
                && provider.get("enabled").and_then(Value::as_bool) == Some(true));
        let models = provider.get("models").and_then(Value::as_object);
        if models.is_some() {
            snapshot.has_model_maps = true;
        }
        if !is_enabled {
            continue;
        }
        let Some(id) = non_blank(provider.get("id")) else {
            continue;
        };
        snapshot.providers.insert(
            id.to_owned(),
            models.map(|models| models.keys().cloned().collect()),
        );
    }
    Some(snapshot)
}

/// Maps a `GET /api/model` response to the enabled models, keyed by `<providerID>/<modelID>`.
///
/// The server returns every model it knows, including disabled ones and rows without a provider or
/// model id, so only a row that carries both ids and is explicitly enabled becomes selectable. When
/// an enabled-provider snapshot is supplied, a row is also kept only if its provider is enabled and,
/// when that provider declares a model map, the map lists the model; without a snapshot the stable
/// catalog is returned unchanged. A snapshot that carries no model map at all narrows by activation
/// alone, so a result that removes every row cannot be told apart from an activation snapshot that
/// does not describe this catalog: the settled catalog is then kept unfiltered. An explicit model
/// map stays authoritative and may legitimately exclude every row. A variant id becomes a reasoning
/// effort in the server's order, a blank display name falls back to the qualified id, and no default
/// level is invented because the server supplies none.
pub fn catalog_models(
    response: &Value,
    providers: Option<&EnabledProviders>,
) -> Vec<ModelDescriptor> {
    let Some(rows) = response.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let models: Vec<ModelDescriptor> = rows
        .iter()
        .filter_map(|row| descriptor_of(row, providers))
        .collect();
    if models.is_empty() && providers.is_some_and(|providers| !providers.has_model_maps) {
        return rows
            .iter()
            .filter_map(|row| descriptor_of(row, None))
            .collect();
    }
    models
}

/// Builds one descriptor from a catalog row, applying an optional enabled-provider restriction.
fn descriptor_of(row: &Value, providers: Option<&EnabledProviders>) -> Option<ModelDescriptor> {
    if row.get("enabled").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let provider = non_blank(row.get("providerID"))?;
    let model = non_blank(row.get("modelID"))?;
    if let Some(providers) = providers
        && !providers.admits(provider, model)
    {
        return None;
    }
    let model_id = format!("{provider}/{model}");
    let display_name = non_blank(row.get("name"))
        .map(str::to_owned)
        .unwrap_or_else(|| model_id.clone());
    let reasoning_efforts = row
        .get("variants")
        .and_then(Value::as_array)
        .map(|variants| {
            variants
                .iter()
                .filter_map(|variant| non_blank(variant.get("id")))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(ModelDescriptor {
        model_id,
        display_name,
        reasoning_efforts,
        default_reasoning_effort: None,
    })
}

/// Maps each catalog row's `<providerID>/<modelID>` to the model's `limit.context` window.
///
/// Rows without both ids or without a positive `limit.context` report no window, so a model the
/// catalog does not describe stays unknown instead of receiving a guessed limit.
pub fn catalog_context_windows(response: &Value) -> HashMap<String, u64> {
    let Some(rows) = response.get("data").and_then(Value::as_array) else {
        return HashMap::new();
    };
    rows.iter()
        .filter_map(|row| {
            let provider = non_blank(row.get("providerID"))?;
            let model = non_blank(row.get("modelID"))?;
            let window = row
                .pointer("/limit/context")
                .and_then(Value::as_u64)
                .filter(|window| *window > 0)?;
            Some((format!("{provider}/{model}"), window))
        })
        .collect()
}

/// Builds the permission ruleset a session carries for one permission mode.
///
/// The v2 server applies rules in order and the last matching rule wins, so one catch-all rule
/// expresses supervised (ask for every action), an ask catch-all followed by an `edit` allow
/// expresses auto-accept edits, and one allow catch-all expresses full access.
pub fn permission_rules(mode: PermissionMode) -> Value {
    let mut rules = match mode {
        PermissionMode::FullAccess => {
            vec![json!({ "action": "*", "resource": "*", "effect": "allow" })]
        }
        PermissionMode::AutoAcceptEdits => vec![
            json!({ "action": "*", "resource": "*", "effect": "ask" }),
            json!({ "action": "edit", "resource": "*", "effect": "allow" }),
        ],
        _ => vec![json!({ "action": "*", "resource": "*", "effect": "ask" })],
    };
    // Provider-native browser/skill access is always denied so Braid agents use
    // the injected braid-browser MCP tools instead of OpenCode's desktop-only
    // browser namespace (which fails with browser.not_attached on headless hosts).
    rules.push(json!({ "action": "browser", "resource": "*", "effect": "deny" }));
    rules.push(json!({ "action": "skill", "resource": "browser", "effect": "deny" }));
    Value::Array(rules)
}

/// Parses a provider-qualified model selection into the server's model reference.
///
/// Only `<providerID>/<modelID>` names a concrete model. The neutral `opencode/default` fallback and
/// any unqualified name leave the reference absent so the server's own default model applies.
pub fn model_reference(model: &str, reasoning_effort: Option<&str>) -> Option<Value> {
    let (provider, id) = model.split_once('/')?;
    if provider.is_empty() || id.is_empty() || model == "opencode/default" {
        return None;
    }
    let mut reference = json!({ "id": id, "providerID": provider });
    if let Some(variant) = reasoning_effort.filter(|variant| !variant.is_empty()) {
        reference["variant"] = json!(variant);
    }
    Some(reference)
}

/// Builds the percent-encoded `file:` URI of one attachment path.
///
/// Every byte outside the unreserved set plus `/` becomes `%XX`, so spaces and non-ASCII bytes form
/// a valid URI while the path separators stay readable.
pub fn file_uri(path: &Path) -> String {
    let path = path.to_string_lossy();
    let mut uri = String::from("file://");
    for byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            uri.push(*byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// Translates one payload into a normalised event, dropping unknown types and foreign sessions.
///
/// OpenCode wraps every payload in a top-level `data` object and broadcasts every session on one
/// stream, so an event that names another session or no session at all must not leak into this
/// turn. The form frame names its session inside `data.form` while every other current event type
/// names it at `data.sessionID`. Event types introduced by a newer server are ignored rather than
/// failing the whole stream.
pub fn translate(frame: &Value, session_id: &str) -> Option<NormalizedAgentEvent> {
    let kind = frame.get("type").and_then(Value::as_str)?;
    let data = frame.get("data")?;
    let event_session = match kind {
        "form.created" => data
            .get("form")
            .and_then(|form| form.get("sessionID"))
            .and_then(Value::as_str),
        _ => data.get("sessionID").and_then(Value::as_str),
    };
    if event_session != Some(session_id) {
        return None;
    }
    let segment_id = {
        let msg = data
            .get("assistantMessageID")
            .or_else(|| data.get("messageID"))
            .and_then(Value::as_str);
        let ordinal = data.get("ordinal").and_then(Value::as_i64);
        let part_id = data.get("partID").and_then(Value::as_str);
        match (msg, ordinal, part_id) {
            (Some(msg), Some(ordinal), _) => Some(format!("{msg}:{ordinal}")),
            (Some(msg), None, Some(part_id)) => Some(format!("{msg}:{part_id}")),
            (Some(msg), None, None) => Some(msg.to_owned()),
            (None, None, Some(part_id)) => Some(part_id.to_owned()),
            _ => None,
        }
    };
    Some(match kind {
        "session.text.delta" => NormalizedAgentEvent::TextDelta {
            text: non_empty(data, "delta")?,
            segment_id,
        },
        "session.reasoning.delta" => NormalizedAgentEvent::ReasoningDelta {
            text: non_empty(data, "delta")?,
            segment_id,
        },
        "session.tool.input.started" => NormalizedAgentEvent::ToolStarted {
            tool_call_id: text_field(data, "id"),
            name: data
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_owned(),
            input: data.get("input").cloned().unwrap_or(Value::Null),
        },
        // The provider publishes the parsed arguments only once their stream settles, so this
        // frame upgrades the running row that `session.tool.input.started` already created.
        "session.tool.called" => NormalizedAgentEvent::ToolInput {
            tool_call_id: text_field(data, "id"),
            input: data.get("input").cloned().unwrap_or(Value::Null),
        },
        "session.tool.success" => NormalizedAgentEvent::ToolCompleted {
            tool_call_id: text_field(data, "id"),
            status: ToolCallStatus::Completed,
            output_preview: first_text_content(data),
            exit_code: tool_exit_code(data),
            metadata: tool_metadata(data),
        },
        "session.tool.failed" => NormalizedAgentEvent::ToolCompleted {
            tool_call_id: text_field(data, "id"),
            status: ToolCallStatus::Failed,
            output_preview: first_text_content(data).or_else(|| {
                data.get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }),
            exit_code: tool_exit_code(data),
            metadata: tool_metadata(data),
        },
        "permission.asked" => NormalizedAgentEvent::ApprovalRequested {
            request_id: text_field(data, "id"),
            kind: ApprovalKind::ToolApproval,
            request: permission_request(data),
        },
        "form.created" => {
            let form = data.get("form").cloned().unwrap_or(Value::Null);
            NormalizedAgentEvent::ApprovalRequested {
                request_id: form
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                kind: ApprovalKind::UserInputQuestion,
                request: ApprovalRequest {
                    tool_name: None,
                    command: None,
                    payload: form,
                },
            }
        }
        "session.compacted" => NormalizedAgentEvent::ContextCompacted {
            before_tokens: data.get("beforeTokens").and_then(Value::as_u64),
            after_tokens: data.get("afterTokens").and_then(Value::as_u64),
            failed: data.get("failed").and_then(Value::as_bool).unwrap_or(false),
            reason: data
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        "session.execution.succeeded" => NormalizedAgentEvent::TurnCompleted { usage: None },
        "session.execution.failed" => {
            let error = data.get("error");
            NormalizedAgentEvent::TurnFailed {
                error_code: error
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("execution_failed")
                    .to_owned(),
                message: sanitize_provider_message(
                    error
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("opencode reported a failed execution"),
                ),
            }
        }
        "session.execution.interrupted" => {
            let reason = data.get("reason").and_then(Value::as_str);
            // OpenCode tears a turn down with `shutdown` when its session location disappears
            // (for example an agent removing its own worktree). Keep that reason explicit so the
            // host can finish the turn as delivered instead of reporting an interruption failure.
            let error_code = match reason {
                Some("shutdown") => "execution_shutdown",
                _ => "execution_interrupted",
            };
            NormalizedAgentEvent::TurnFailed {
                error_code: error_code.to_owned(),
                message: sanitize_provider_message(&match reason {
                    Some(reason) => format!("opencode execution interrupted: {reason}"),
                    None => "opencode execution interrupted".to_owned(),
                }),
            }
        }
        _ => return None,
    })
}

/// Reads the new title a `session.renamed` frame names, with the session it belongs to.
///
/// The server broadcasts a rename of any session on the same stream, so the caller must compare the
/// returned session id with its own before publishing the title. A blank id or title is not a
/// usable rename.
pub fn title_updated(frame: &Value) -> Option<(String, String)> {
    if frame.get("type").and_then(Value::as_str) != Some("session.renamed") {
        return None;
    }
    let data = frame.get("data")?;
    let session_id = non_blank(data.get("sessionID"))?;
    let title = non_blank(data.get("title"))?;
    Some((session_id.to_owned(), title.to_owned()))
}

/// Reads the title a `GET /api/session/{id}` answer carries.
///
/// The answer wraps the session in a `data` envelope, so only `data.title` names a title; an absent
/// or blank title yields `None`.
pub fn session_title_of(response: &Value) -> Option<String> {
    non_blank(response.get("data").and_then(|data| data.get("title"))).map(str::to_owned)
}

/// The provider session a standard v2 frame names in its payload.
pub fn frame_session(frame: &Value) -> Option<&str> {
    frame
        .get("data")
        .and_then(|data| data.get("sessionID"))
        .and_then(Value::as_str)
        .filter(|session| !session.is_empty())
}

/// One child session the server announced under the parent session.
pub struct ChildSession {
    pub session_id: String,
    pub title: String,
}

/// Reads a child-session announcement from a `session.created` frame.
///
/// The server names the new session and its parent in that frame, so only a frame whose parent is
/// the active turn's session is a child of this turn. A foreign or root session is not a child.
pub fn child_session(frame: &Value, parent_session: &str) -> Option<ChildSession> {
    if frame.get("type").and_then(Value::as_str) != Some("session.created") {
        return None;
    }
    let data = frame.get("data")?;
    let session_id = non_blank(data.get("sessionID"))?;
    if session_id == parent_session || non_blank(data.get("parentID")) != Some(parent_session) {
        return None;
    }
    Some(ChildSession {
        session_id: session_id.to_owned(),
        title: non_blank(data.get("title")).unwrap_or_default().to_owned(),
    })
}

/// The launching task tool call a fresh child session will be paired with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingLaunch {
    pub tool_call_id: String,
    pub title: String,
    pub prompt: String,
}

/// What a parent tool frame says about a child session launch.
///
/// A real OpenCode v2 stream first announces the tool name on `session.tool.input.started`
/// (without `input`) and only publishes the parsed arguments on `session.tool.called`. A call that
/// names an existing `sessionID` continues that child session instead of creating a new one, so it
/// must never occupy a launch slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskLaunch {
    /// A fresh child session will be created and paired with this launch.
    New(PendingLaunch),
    /// A follow-up call continues an existing child session.
    FollowUp {
        tool_call_id: String,
        target_session_id: String,
    },
}

/// Extracts `(tool_call_id, tool_name)` from a `session.tool.input.started` frame so a subsequent
/// `session.tool.called` frame (which omits `name` in OpenCode v2) can recover its tool name.
pub fn tool_started_name(frame: &Value, session_id: &str) -> Option<(String, String)> {
    if frame.get("type").and_then(Value::as_str) != Some("session.tool.input.started") {
        return None;
    }
    if frame_session(frame) != Some(session_id) {
        return None;
    }
    let data = frame.get("data")?;
    let id = non_blank(data.get("id"))?.to_owned();
    let name = non_blank(data.get("name"))?.to_owned();
    Some((id, name))
}

/// Reads a parent `session.tool.input.started` or `session.tool.called` frame that launches a child task.
///
/// OpenCode v2 emits `session.tool.input.started` first (with `name`, without `input`) and
/// `session.tool.called` next (with `input`, without `name`). Supplying `known_name` from the
/// earlier `input.started` frame lets `tool.called` enrich the launch with its full prompt/title.
/// An `input.started` frame without `input` carries no launch decision at all: the caller has
/// already cached its tool name and must not enqueue a placeholder launch. A follow-up that names
/// an existing child in `input.sessionID` is reported as [`TaskLaunch::FollowUp`] instead.
pub fn task_launch_with_name(
    frame: &Value,
    session_id: &str,
    known_name: Option<&str>,
) -> Option<TaskLaunch> {
    let frame_type = frame.get("type").and_then(Value::as_str)?;
    if frame_type != "session.tool.input.started" && frame_type != "session.tool.called" {
        return None;
    }
    if frame_session(frame) != Some(session_id) {
        return None;
    }
    let data = frame.get("data")?;
    let name = non_blank(data.get("name")).or(known_name)?;
    if !name.eq_ignore_ascii_case("task") && !name.eq_ignore_ascii_case("subagent") {
        return None;
    }
    let tool_call_id = non_blank(data.get("id")).unwrap_or_default().to_owned();
    let input = data.get("input").filter(|input| !input.is_null());
    if let Some(target) = input.and_then(|input| non_blank(input.get("sessionID"))) {
        return Some(TaskLaunch::FollowUp {
            tool_call_id,
            target_session_id: target.to_owned(),
        });
    }
    if frame_type == "session.tool.input.started" {
        // Real v2 sends the name first with no input; only the later `called` frame can decide
        // whether this call creates or continues a child session.
        let input = input?;
        let prompt = non_blank(input.get("prompt"))
            .unwrap_or_default()
            .to_owned();
        let title = non_blank(input.get("description"))
            .or_else(|| non_blank(input.get("title")))
            .unwrap_or(name)
            .to_owned();
        return Some(TaskLaunch::New(PendingLaunch {
            tool_call_id,
            title,
            prompt,
        }));
    }
    let prompt = input
        .and_then(|input| non_blank(input.get("prompt")))
        .unwrap_or_default()
        .to_owned();
    let title = input
        .and_then(|input| non_blank(input.get("description")))
        .or_else(|| input.and_then(|input| non_blank(input.get("title"))))
        .unwrap_or(name)
        .to_owned();
    Some(TaskLaunch::New(PendingLaunch {
        tool_call_id,
        title,
        prompt,
    }))
}

/// One child-session frame normalised into a parent-stream item.
pub struct ChildItem {
    pub kind: SubagentItemKind,
    pub text: String,
}

/// Reads one child-session frame as a bounded subagent item, recovering the tool name recorded at
/// `session.tool.input.started` when OpenCode v2 emits `session.tool.called` without `data.name`.
pub fn child_item_with_tool_name(
    frame: &Value,
    child_session: &str,
    known_name: Option<&str>,
) -> Option<ChildItem> {
    if frame.get("data")?.get("sessionID").and_then(Value::as_str) != Some(child_session) {
        return None;
    }
    match frame.get("type").and_then(Value::as_str)? {
        "session.reasoning.delta" => Some(ChildItem {
            kind: SubagentItemKind::Reasoning,
            text: non_empty(frame.get("data")?, "delta")?,
        }),
        "session.text.delta" => Some(ChildItem {
            kind: SubagentItemKind::Message,
            text: non_empty(frame.get("data")?, "delta")?,
        }),
        "session.tool.called" => {
            let data = frame.get("data")?;
            let name = non_blank(data.get("name")).or(known_name).unwrap_or("tool");
            let text = match data.get("input").filter(|input| !input.is_null()) {
                Some(input) => format!("{name} {input}"),
                None => name.to_owned(),
            };
            Some(ChildItem {
                kind: SubagentItemKind::Tool,
                text,
            })
        }
        // Older fixtures attached `input` directly on `session.tool.input.started`; real
        // OpenCode v2 omits `input` here and sends it on `session.tool.called` right after.
        "session.tool.input.started" => {
            let data = frame.get("data")?;
            let input = data.get("input").filter(|input| !input.is_null())?;
            let name = non_blank(data.get("name")).or(known_name).unwrap_or("tool");
            Some(ChildItem {
                kind: SubagentItemKind::Tool,
                text: format!("{name} {input}"),
            })
        }
        _ => None,
    }
}

/// Builds the provider-neutral approval request of one `permission.asked` payload.
///
/// Only command-like actions name a shell command in `resources[0]`; read-only actions such as
/// `read`, `glob`, `grep` and `list` name file paths, so their resources stay in `payload` and
/// never reach the host's command classifier as a command.
fn permission_request(data: &Value) -> ApprovalRequest {
    let tool_name = data
        .get("action")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let command_like = tool_name.as_deref().is_some_and(|action| {
        let normalized: String = action
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .map(|character| character.to_ascii_lowercase())
            .collect();
        matches!(
            normalized.as_str(),
            "bash"
                | "shell"
                | "localshell"
                | "command"
                | "commandexecution"
                | "execcommand"
                | "runcommand"
                | "exec"
                | "terminal"
        )
    });
    let command = command_like
        .then(|| {
            data.get("resources")
                .and_then(Value::as_array)
                .and_then(|resources| resources.first())
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .flatten();
    ApprovalRequest {
        tool_name,
        command,
        payload: data.clone(),
    }
}

/// Reads a child-session permission request into the provider-neutral approval shape.
pub fn child_permission(frame: &Value, child_session: &str) -> Option<(String, ApprovalRequest)> {
    if frame.get("type").and_then(Value::as_str) != Some("permission.asked") {
        return None;
    }
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(child_session) {
        return None;
    }
    Some((text_field(data, "id"), permission_request(data)))
}

/// Reads one `form.created` frame into its form id and approval request.
///
/// A form names its session inside `data.form` rather than at `data.sessionID`, so the parent's
/// generic session filter never sees a child's form; the caller decides whether the named session
/// is the parent or a known child.
pub fn form_request(frame: &Value) -> Option<(String, ApprovalRequest)> {
    if frame.get("type").and_then(Value::as_str) != Some("form.created") {
        return None;
    }
    let form = frame.get("data")?.get("form")?;
    Some((
        form.get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        ApprovalRequest {
            tool_name: None,
            command: None,
            payload: form.clone(),
        },
    ))
}

/// A terminal child-session execution frame.
pub struct ChildTerminal {
    pub status: SubagentStatus,
    pub result_preview: Option<String>,
    pub error_code: Option<String>,
}

/// Reads the terminal execution frame of one child session.
pub fn child_terminal(frame: &Value, child_session: &str) -> Option<ChildTerminal> {
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(child_session) {
        return None;
    }
    match frame.get("type").and_then(Value::as_str)? {
        "session.execution.succeeded" => Some(ChildTerminal {
            status: SubagentStatus::Completed,
            result_preview: None,
            error_code: None,
        }),
        "session.execution.failed" => {
            let error = data.get("error");
            Some(ChildTerminal {
                status: SubagentStatus::Failed,
                result_preview: None,
                error_code: Some(
                    error
                        .and_then(|error| error.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("execution_failed")
                        .to_owned(),
                ),
            })
        }
        "session.execution.interrupted" => Some(ChildTerminal {
            status: SubagentStatus::Cancelled,
            result_preview: None,
            error_code: Some("execution_interrupted".to_owned()),
        }),
        _ => None,
    }
}

/// A completed parent task tool call that carries the child's final result.
pub struct TaskResult {
    pub tool_call_id: String,
    pub result_preview: Option<String>,
    pub failed: bool,
    /// The tool returned while its child kept running in the background.
    pub background: bool,
    /// The child session the tool result names in `metadata.sessionID`, when the provider sent it.
    pub child_session_id: Option<String>,
}

/// Reads the parent tool completion that ends a launched child task.
///
/// The completion of the launching native subagent tool carries the child's final content, which
/// is the result preview of the child run; a failure frame keeps its error text as the preview. A
/// background launch reports `metadata.status = "running"`: its text only acknowledges the launch,
/// so it is never the child's result and the run closes at the child's own terminal instead.
/// `metadata.sessionID` names the child session directly, which pairs the result even when the
/// launch and announcement frames arrived out of order.
pub fn task_result(frame: &Value, parent_session: &str) -> Option<TaskResult> {
    let kind = frame.get("type").and_then(Value::as_str)?;
    let failed = match kind {
        "session.tool.success" => false,
        "session.tool.failed" => true,
        _ => return None,
    };
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(parent_session) {
        return None;
    }
    let tool_call_id = non_blank(data.get("id"))?.to_owned();
    let metadata = data
        .get("metadata")
        .filter(|value| !value.is_null())
        .or_else(|| {
            data.get("state")
                .and_then(|state| state.get("metadata"))
                .filter(|value| !value.is_null())
        })
        .or_else(|| {
            data.get("provider")
                .and_then(|provider| provider.get("metadata"))
                .filter(|value| !value.is_null())
        });
    let metadata_status = metadata
        .and_then(|metadata| metadata.get("status"))
        .and_then(Value::as_str);
    let preview = first_text_content(data).or_else(|| {
        data.get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
            .map(str::to_owned)
    });
    // The acknowledgement text is the stable fallback when a build omits metadata: it names the
    // child session and proves the launcher returned while that child stayed in the background.
    let acknowledged = preview
        .as_deref()
        .and_then(background_ack_session_id)
        .map(str::to_owned);
    let background =
        metadata_status == Some("running") || (metadata_status.is_none() && acknowledged.is_some());
    let child_session_id = metadata
        .and_then(|metadata| non_blank(metadata.get("sessionID")))
        .map(str::to_owned)
        .or(acknowledged);
    Some(TaskResult {
        tool_call_id,
        result_preview: preview,
        failed,
        background,
        child_session_id,
    })
}

/// Extracts the child session id from the native background acknowledgement text.
fn background_ack_session_id(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("The subagent is working in the background (sessionID: ")?;
    let end = rest.find(')')?;
    let session_id = rest[..end].trim();
    (!session_id.is_empty() && session_id.starts_with("ses_")).then_some(session_id)
}

/// Server timestamp of a durable or ephemeral event frame in epoch milliseconds.
pub fn frame_created(frame: &Value) -> Option<u64> {
    frame.get("created").and_then(Value::as_u64)
}

fn step_timestamp(frame: &Value, session_id: &str, kind: &str) -> Option<u64> {
    if frame.get("type").and_then(Value::as_str) != Some(kind) {
        return None;
    }
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(session_id) {
        return None;
    }
    frame_created(frame)
}

/// Server timestamp when this turn's parent model step started.
pub fn step_started_at(frame: &Value, session_id: &str) -> Option<u64> {
    step_timestamp(frame, session_id, "session.step.started")
}

/// Server timestamp when this turn's parent model step finished streaming its last token.
pub fn step_streamed_at(frame: &Value, session_id: &str) -> Option<u64> {
    step_timestamp(frame, session_id, "session.step.streamed")
}

/// Parses the per-step token accounting a durable `session.step.ended` frame carries.
///
/// Every finished model step reports its own tokens and cost, before the execution-success frame
/// is published. The ephemeral `session.usage.updated` broadcast is projected asynchronously and
/// may arrive after completion, so step usage is the reliable accounting source for a turn.
/// Reasoning tokens are completion tokens too and count toward output tokens.
pub fn step_usage(frame: &Value, session_id: &str) -> Option<TurnUsage> {
    if frame.get("type").and_then(Value::as_str) != Some("session.step.ended") {
        return None;
    }
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(session_id) {
        return None;
    }
    let tokens = data.get("tokens")?;
    let input_tokens = tokens.get("input").and_then(Value::as_u64).unwrap_or(0);
    let output_tokens = tokens
        .get("output")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(tokens.get("reasoning").and_then(Value::as_u64).unwrap_or(0));
    Some(TurnUsage {
        input_tokens,
        output_tokens,
        total_tokens: input_tokens + output_tokens,
        cost_usd: data.get("cost").and_then(Value::as_f64),
        generation_ms: None,
    })
}

/// Current context-window occupancy of the model step a durable `session.step.ended` frame closes.
///
/// A step's context is its prompt `input` plus its `output` and `reasoning` completion tokens and
/// both `cache` buckets; fields the server omits count as zero. A step whose `tokens` object
/// carries none of those fields reports nothing. The session-wide `session.usage.updated` counter
/// is cumulative spend across the session and never describes current occupancy.
pub fn step_context_tokens(frame: &Value, session_id: &str) -> Option<u64> {
    if frame.get("type").and_then(Value::as_str) != Some("session.step.ended") {
        return None;
    }
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(session_id) {
        return None;
    }
    let tokens = data.get("tokens")?;
    let mut seen = false;
    let mut total = 0u64;
    for value in [
        tokens.get("input"),
        tokens.get("output"),
        tokens.get("reasoning"),
        tokens.pointer("/cache/read"),
        tokens.pointer("/cache/write"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_u64)
    {
        seen = true;
        total = total.saturating_add(value);
    }
    seen.then_some(total)
}

/// Parses the running token accounting a `session.usage.updated` frame carries.
///
/// The server publishes cumulative usage for the session inside `data` before the completion
/// frame, so the adapter subtracts the usage already accumulated by earlier turns and lets a
/// completion without its own accounting reuse that per-turn delta. The total is the sum of input
/// and output tokens and the frame's `cost` is the cost in US dollars. A frame naming another
/// session is ignored just like every other event of that foreign session.
pub fn usage_update(frame: &Value, session_id: &str) -> Option<TurnUsage> {
    if frame.get("type").and_then(Value::as_str) != Some("session.usage.updated") {
        return None;
    }
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(session_id) {
        return None;
    }
    let input_tokens = data
        .get("tokens")
        .and_then(|tokens| tokens.get("input"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = data
        .get("tokens")
        .and_then(|tokens| tokens.get("output"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(
            data.get("tokens")
                .and_then(|tokens| tokens.get("reasoning"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
    Some(TurnUsage {
        input_tokens,
        output_tokens,
        total_tokens: input_tokens + output_tokens,
        cost_usd: data.get("cost").and_then(Value::as_f64),
        generation_ms: None,
    })
}

/// Reads the session identifier a create or fork response carries.
///
/// The v2 server wraps results in a `data` envelope, so a create response names its new session at
/// `data.id`; a fork answer that publishes a bare top-level `id` or `session_id` is still accepted.
pub fn session_id_of(response: &Value) -> Option<String> {
    response
        .get("data")
        .and_then(|data| data.get("id"))
        .and_then(Value::as_str)
        .or_else(|| response.get("id").and_then(Value::as_str))
        .or_else(|| response.get("session_id").and_then(Value::as_str))
        .map(str::to_owned)
}

/// Reads the inbox identifier a `POST /api/session/{id}/prompt` response carries.
///
/// OpenCode v2 returns `{"data": {"id": "msg_...", ...}}` where `data.id` matches the `inboxID`
/// emitted by `session.inbox.delivered` and `session.inbox.cancelled`. Minimal or legacy responses
/// without `data.id` yield `None`.
pub fn prompt_inbox_id(response: &Value) -> Option<String> {
    non_blank(response.get("data").and_then(|data| data.get("id"))).map(str::to_owned)
}

/// Reports whether an interrupt response indicates an active execution was signalled to stop.
///
/// OpenCode v2 answers `{"interrupted": false}` when the session was already idle and will not
/// broadcast an asynchronous `session.execution.interrupted`. Any other answer (including `true`
/// or an empty body) conservatively assumes an interrupt frame may still arrive on the stream.
pub fn interrupt_acknowledged(response: &Value) -> bool {
    response.get("interrupted").and_then(Value::as_bool) != Some(false)
}

/// Returns the delivered inbox id when `frame` is `session.inbox.delivered` for `session_id`.
pub fn inbox_delivered<'a>(frame: &'a Value, session_id: &str) -> Option<&'a str> {
    if frame.get("type").and_then(Value::as_str) != Some("session.inbox.delivered") {
        return None;
    }
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(session_id) {
        return None;
    }
    non_blank(data.get("inboxID"))
}

/// Returns the cancelled inbox id when `frame` is `session.inbox.cancelled` for `session_id`.
pub fn inbox_cancelled<'a>(frame: &'a Value, session_id: &str) -> Option<&'a str> {
    if frame.get("type").and_then(Value::as_str) != Some("session.inbox.cancelled") {
        return None;
    }
    let data = frame.get("data")?;
    if data.get("sessionID").and_then(Value::as_str) != Some(session_id) {
        return None;
    }
    non_blank(data.get("inboxID"))
}

/// Reports whether `frame` is `session.execution.interrupted` for `session_id`.
pub fn is_execution_interrupted(frame: &Value, session_id: &str) -> bool {
    frame.get("type").and_then(Value::as_str) == Some("session.execution.interrupted")
        && frame_session(frame) == Some(session_id)
}

/// Reports whether `frame` marks a new execution starting on `session_id`.
pub fn is_execution_started(frame: &Value, session_id: &str) -> bool {
    matches!(
        frame.get("type").and_then(Value::as_str),
        Some("session.execution.started" | "session.step.started")
    ) && frame_session(frame) == Some(session_id)
}

/// Reports whether `frame` is a fresh `session.execution.started` (not a model step heartbeat) for
/// `session_id`, which is the provider wake signal after a completed turn.
pub fn is_new_execution_started(frame: &Value, session_id: &str) -> bool {
    frame.get("type").and_then(Value::as_str) == Some("session.execution.started")
        && frame_session(frame) == Some(session_id)
}

/// One background job status change of the session stream.
pub struct JobStatus {
    /// Identifier the job keeps across every status change.
    pub job_id: String,
    /// Provider-supplied job title, when the frame carries one.
    pub title: Option<String>,
    /// Command the job runs, which a shell job always names.
    pub command: Option<String>,
    /// Result or failure text the provider attached, when the frame carries any.
    pub output_preview: Option<String>,
    /// Lifecycle status projected onto the host's background-task vocabulary.
    pub status: BackgroundTaskStatus,
}

/// Reads a background job status change that belongs to `session_id`.
///
/// OpenCode runs a tool call that outlives its execution as a background job and wakes the session
/// with the result once it finishes; the adapter tracks job status updates independently so they
/// still reach the host after the owning turn completes. The nested `info.sessionID` names the
/// owning session, the job kinds share one status vocabulary, and a subagent job is projected
/// through the child-session tracker instead. The wire job carries a title and, for a shell job,
/// its command; a result or error field is read only when a frame actually supplies one, so a
/// missing field stays `None` instead of a guess.
pub fn job_update(frame: &Value, session_id: &str) -> Option<JobStatus> {
    if frame.get("type").and_then(Value::as_str) != Some("experimental.job.updated") {
        return None;
    }
    let info = frame.get("data")?.get("info")?;
    if info.get("kind").and_then(Value::as_str) == Some("subagent")
        || info.get("sessionID").and_then(Value::as_str) != Some(session_id)
    {
        return None;
    }
    let status = match info.get("status").and_then(Value::as_str) {
        Some("running") => BackgroundTaskStatus::Running,
        Some("error") => BackgroundTaskStatus::Failed,
        Some("cancelled") => BackgroundTaskStatus::Cancelled,
        _ => BackgroundTaskStatus::Completed,
    };
    Some(JobStatus {
        job_id: non_blank(info.get("id"))?.to_owned(),
        title: first_field(info, &["title", "name", "label"]),
        command: first_field(info, &["command"]),
        output_preview: first_field(info, &["output", "output_preview", "result", "error"]),
        status,
    })
}

/// First non-blank string among `keys`, so a renamed or additive job field still lands.
fn first_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| non_blank(value.get(*key)))
        .map(str::to_owned)
}

/// Builds the permission reply body for one decision.
///
/// A plain approval grants the single request, an approval whose modified input is `always` stores
/// the broader grant, and a denial or an unknowable outcome rejects so a newer peer can never turn
/// an unrecognised value into consent. An answered question grants the single request as well.
pub fn permission_reply(decision: &ApprovalDecision) -> Value {
    match decision.outcome {
        ApprovalOutcome::Approved => {
            if decision.modified_input.as_ref().and_then(Value::as_str) == Some("always") {
                json!({ "decision": "always" })
            } else {
                json!({ "decision": "once" })
            }
        }
        ApprovalOutcome::Answered => json!({ "decision": "once" }),
        ApprovalOutcome::Denied | ApprovalOutcome::Cancelled | ApprovalOutcome::Unknown => {
            json!({ "decision": "reject" })
        }
    }
}

/// Value type a form field expects in its reply.
///
/// The v2 server validates every answered field against its own type, so a reply that sends a
/// plain string for a `multiselect`, `number`, `integer` or `boolean` field is rejected with
/// `FormInvalidAnswerError` and the turn keeps waiting. Unknown and absent types fall back to the
/// string form, which is what a provider-neutral question payload carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormFieldType {
    String,
    Number,
    Integer,
    Boolean,
    MultiSelect,
}

impl FormFieldType {
    fn from_wire(value: Option<&str>) -> Self {
        match value {
            Some("number") => Self::Number,
            Some("integer") => Self::Integer,
            Some("boolean") => Self::Boolean,
            Some("multiselect") => Self::MultiSelect,
            _ => Self::String,
        }
    }
}

/// One question of a structured form: the key the server expects and the value type it validates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormField {
    pub key: String,
    pub field_type: FormFieldType,
}

/// Reads the ordered fields of a structured form payload.
///
/// A form is the raw `data.form` object, so its questions are `fields[].key` with `fields[].type`.
/// The fields are kept in the order the server asked them, which is the order the submitted
/// answers follow.
pub fn form_fields(form: &Value) -> Vec<FormField> {
    form.get("fields")
        .and_then(Value::as_array)
        .map(|fields| {
            fields
                .iter()
                .filter_map(|field| {
                    field
                        .get("key")
                        .and_then(Value::as_str)
                        .map(|key| FormField {
                            key: key.to_owned(),
                            field_type: FormFieldType::from_wire(
                                field.get("type").and_then(Value::as_str),
                            ),
                        })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Builds the form reply body for the answers of one structured question.
///
/// The v2 server expects an `answer` object keyed by the form's own field keys, with each value
/// shaped by the field's type: an array of strings for `multiselect`, a number for `number` and
/// `integer`, a boolean for `boolean`, and a string otherwise. The recorded fields are zipped with
/// the submitted answers in order. A form that was never observed contributes no key rather than
/// an invented one.
pub fn form_reply(fields: &[FormField], answers: &UserInputAnswers) -> Value {
    let mut answer = serde_json::Map::new();
    for (index, (field, value)) in fields.iter().zip(answers.answers.iter()).enumerate() {
        let group = answers.groups.get(index).map_or(&[][..], Vec::as_slice);
        answer.insert(
            field.key.clone(),
            form_value(field.field_type, value, group),
        );
    }
    json!({ "answer": Value::Object(answer) })
}

/// Encodes one submitted answer as the value the field's type validates.
///
/// A value that cannot be parsed as its declared type stays a string: the server then rejects it
/// with its own message instead of the host silently inventing a default.
fn form_value(field_type: FormFieldType, value: &str, group: &[String]) -> Value {
    match field_type {
        FormFieldType::String => Value::String(value.to_owned()),
        FormFieldType::MultiSelect => {
            let selected: Vec<&String> = group
                .iter()
                .filter(|value| !value.trim().is_empty())
                .collect();
            if selected.is_empty() {
                json!([])
            } else {
                json!(selected)
            }
        }
        FormFieldType::Boolean => match value.trim().to_ascii_lowercase().as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(value.to_owned()),
        },
        FormFieldType::Integer => value
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| Value::String(value.to_owned())),
        FormFieldType::Number => value
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(value.to_owned())),
    }
}

/// Extracts the text of the last assistant message in a session-history response.
///
/// The v2 history is `{"data": [messages]}` and an assistant message carries its `content` parts,
/// so the newest message whose `type` is `assistant` contributes every text part concatenated. A
/// session without such a message yields `None`.
pub fn last_assistant_text(response: &Value) -> Option<String> {
    response
        .get("data")?
        .as_array()?
        .iter()
        .rev()
        .find_map(|message| {
            if message.get("type").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            let text: String = message
                .get("content")?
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

fn text_field(frame: &Value, key: &str) -> String {
    frame
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn non_blank(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn non_empty(frame: &Value, key: &str) -> Option<String> {
    frame
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Reads the text of the first `content` item of a tool frame, ignoring non-text items.
fn first_text_content(data: &Value) -> Option<String> {
    data.get("content")
        .and_then(Value::as_array)?
        .iter()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .and_then(|item| item.get("text").and_then(Value::as_str))
        .map(str::to_owned)
}

/// Process exit code a completed tool frame carries.
fn tool_exit_code(data: &Value) -> Option<i32> {
    ["exitCode", "exit_code"]
        .iter()
        .find_map(|key| data.get(*key).and_then(Value::as_i64))
        .and_then(|code| i32::try_from(code).ok())
}

/// Typed evidence a completed tool frame carries; absent evidence stays absent.
fn tool_metadata(data: &Value) -> Option<ToolCallMetadata> {
    data.get("metadata")
        .cloned()
        .and_then(|value| serde_json::from_value::<ToolCallMetadata>(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_message::MAX_PROVIDER_MESSAGE_BYTES;

    fn job_frame(info: Value) -> Value {
        json!({ "type": "experimental.job.updated", "data": { "info": info } })
    }

    #[test]
    fn job_update_reads_shell_fields_and_projects_the_status() {
        let running = job_update(
            &job_frame(json!({
                "id": "job-1",
                "kind": "shell",
                "sessionID": "session-1",
                "status": "running",
                "title": " pnpm verify ",
                "command": "pnpm verify",
            })),
            "session-1",
        )
        .expect("a running shell job");
        assert_eq!(running.job_id, "job-1");
        assert_eq!(running.title.as_deref(), Some("pnpm verify"));
        assert_eq!(running.command.as_deref(), Some("pnpm verify"));
        assert_eq!(running.output_preview, None);
        assert_eq!(running.status, BackgroundTaskStatus::Running);

        let failed = job_update(
            &job_frame(json!({
                "id": "job-1",
                "kind": "shell",
                "sessionID": "session-1",
                "status": "error",
                "title": "pnpm verify",
                "command": "pnpm verify",
                "error": "exit 1",
            })),
            "session-1",
        )
        .expect("a failed shell job");
        assert_eq!(failed.status, BackgroundTaskStatus::Failed);
        assert_eq!(failed.output_preview.as_deref(), Some("exit 1"));
    }

    #[test]
    fn job_update_projects_a_cancelled_status() {
        let cancelled = job_update(
            &job_frame(json!({
                "id": "job-1",
                "kind": "shell",
                "sessionID": "session-1",
                "status": "cancelled",
                "title": "pnpm verify",
                "command": "pnpm verify",
            })),
            "session-1",
        )
        .expect("a cancelled shell job");
        assert_eq!(cancelled.status, BackgroundTaskStatus::Cancelled);
    }

    #[test]
    fn job_update_skips_subagent_and_foreign_session_frames() {
        assert!(
            job_update(
                &job_frame(json!({
                    "id": "job-sub",
                    "kind": "subagent",
                    "sessionID": "session-1",
                    "status": "running",
                })),
                "session-1",
            )
            .is_none(),
            "a subagent job belongs to the child-session tracker"
        );
        assert!(
            job_update(
                &job_frame(json!({
                    "id": "job-2",
                    "kind": "shell",
                    "sessionID": "session-2",
                    "status": "running",
                })),
                "session-1",
            )
            .is_none(),
            "another session's job is never this turn's task"
        );
    }

    #[test]
    fn task_result_reads_the_real_v2_background_acknowledgement() {
        let frame = json!({
            "type": "session.tool.success",
            "data": {
                "sessionID": "ses-parent",
                "id": "call_00_9ge8u1yq1fkg7053kys1kkp0",
                "content": [{
                    "type": "text",
                    "text": "The subagent is working in the background (sessionID: ses-child).",
                }],
                "metadata": {
                    "sessionID": "ses-child",
                    "status": "running",
                    "truncated": false,
                },
                "executed": true,
            },
        });
        let result =
            task_result(&frame, "ses-parent").expect("a background subagent acknowledgement");
        assert_eq!(result.tool_call_id, "call_00_9ge8u1yq1fkg7053kys1kkp0");
        assert_eq!(result.child_session_id.as_deref(), Some("ses-child"));
        assert!(
            result.background,
            "metadata.status=running is a background ack"
        );
        assert!(!result.failed);
    }

    #[test]
    fn task_result_keeps_a_blocking_result_preview_without_background_metadata() {
        let frame = json!({
            "type": "session.tool.success",
            "data": {
                "sessionID": "ses-parent",
                "id": "call-blocking",
                "content": [{ "type": "text", "text": "child finished" }],
                "executed": true,
            },
        });
        let result = task_result(&frame, "ses-parent").expect("a blocking subagent result");
        assert_eq!(result.result_preview.as_deref(), Some("child finished"));
        assert!(!result.background);
        assert!(result.child_session_id.is_none());
    }

    #[test]
    fn task_result_falls_back_to_the_acknowledgement_text_without_metadata() {
        let frame = json!({
            "type": "session.tool.success",
            "data": {
                "sessionID": "ses-parent",
                "id": "call-ack",
                "content": [{
                    "type": "text",
                    "text": "The subagent is working in the background (sessionID: ses_child_123). You will receive a result.",
                }],
                "executed": true,
            },
        });
        let result = task_result(&frame, "ses-parent").expect("ack text fallback");
        assert_eq!(result.child_session_id.as_deref(), Some("ses_child_123"));
        assert!(result.background);
    }

    #[test]
    fn task_result_reads_metadata_under_a_state_envelope() {
        let frame = json!({
            "type": "session.tool.success",
            "data": {
                "sessionID": "ses-parent",
                "id": "call-state",
                "content": [{ "type": "text", "text": "ack" }],
                "state": {
                    "metadata": {
                        "sessionID": "ses-child-state",
                        "status": "running",
                    }
                },
                "executed": true,
            },
        });
        let result = task_result(&frame, "ses-parent").expect("state metadata");
        assert_eq!(result.child_session_id.as_deref(), Some("ses-child-state"));
        assert!(result.background);
    }

    #[test]
    fn failed_and_interrupted_messages_are_redacted_and_bounded() {
        let token = "0123456789abcdef".repeat(4);
        let failed = translate(
            &json!({
                "type": "session.execution.failed",
                "data": {
                    "sessionID": "session-1",
                    "error": { "type": "provider_error", "message": format!("Bearer {token}") },
                },
            }),
            "session-1",
        );
        let Some(NormalizedAgentEvent::TurnFailed { message, .. }) = failed else {
            panic!("expected TurnFailed");
        };
        assert!(!message.contains(&token), "{message}");
        assert!(message.contains("[redacted]"), "{message}");

        let long = "é".repeat(MAX_PROVIDER_MESSAGE_BYTES);
        let interrupted = translate(
            &json!({
                "type": "session.execution.interrupted",
                "data": { "sessionID": "session-1", "reason": long },
            }),
            "session-1",
        );
        let Some(NormalizedAgentEvent::TurnFailed { message, .. }) = interrupted else {
            panic!("expected TurnFailed");
        };
        assert!(message.len() <= MAX_PROVIDER_MESSAGE_BYTES);
    }

    #[test]
    fn read_permission_keeps_the_file_path_out_of_the_command_field() {
        for action in ["read", "glob", "grep", "list", "file_read"] {
            let frame = json!({
                "type": "permission.asked",
                "data": {
                    "id": "perm-read",
                    "sessionID": "session-1",
                    "action": action,
                    "resources": ["src/math.js"],
                },
            });
            let Some(NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind,
                request,
            }) = translate(&frame, "session-1")
            else {
                panic!("expected an approval request for `{action}`");
            };
            assert_eq!(request_id, "perm-read");
            assert_eq!(kind, ApprovalKind::ToolApproval);
            assert_eq!(request.tool_name.as_deref(), Some(action));
            assert_eq!(
                request.command, None,
                "read-only `{action}` must not turn a file path into a command"
            );
            assert_eq!(
                request.payload["resources"][0],
                json!("src/math.js"),
                "the file path remains available in the payload"
            );
        }

        let shell = json!({
            "type": "permission.asked",
            "data": {
                "id": "perm-shell",
                "sessionID": "session-1",
                "action": "bash",
                "resources": ["ls -la"],
            },
        });
        let Some(NormalizedAgentEvent::ApprovalRequested { request, .. }) =
            translate(&shell, "session-1")
        else {
            panic!("expected a shell approval request");
        };
        assert_eq!(request.command.as_deref(), Some("ls -la"));
    }

    #[test]
    fn child_read_permission_keeps_the_file_path_out_of_the_command_field() {
        let frame = json!({
            "type": "permission.asked",
            "data": {
                "id": "perm-child-read",
                "sessionID": "session-child",
                "action": "read",
                "resources": ["src/math.js"],
            },
        });
        let (request_id, request) =
            child_permission(&frame, "session-child").expect("child read permission");
        assert_eq!(request_id, "perm-child-read");
        assert_eq!(request.tool_name.as_deref(), Some("read"));
        assert_eq!(request.command, None);
        assert_eq!(request.payload["resources"][0], json!("src/math.js"));
    }
}
