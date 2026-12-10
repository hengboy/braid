//! Native desktop notifications for the local embedded host.
//!
//! The shell observes the host runtime bus rather than the host-level command hooks, so a
//! notification belongs to the desktop app (Braid icon, Braid permission entry) and works while
//! the window is hidden. Only the local embedded host is observed: a remote headless host must not
//! post banners on the machine it happens to run on.
//!
//! A notification names the action, the project and thread, and the concrete object that needs
//! attention. The host display name is deliberately absent.

use std::collections::HashSet;

use braid_core::runtime::RuntimeHandle;
use braid_core::storage::Storage;
use braid_protocol::domain::{ApprovalKind, ServerEvent, Turn, TurnStatus};
use serde_json::Value;
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_notification::NotificationExt;

/// Longest detail shown in one banner before macOS truncates it.
const MAX_DETAIL_CHARS: usize = 120;
/// Longest complete body, including project and thread context.
const MAX_BODY_CHARS: usize = 180;
/// Most terminal turn ids remembered for duplicate suppression.
const MAX_REMEMBERED_TURNS: usize = 512;
/// Sound used for work that blocks the agent.
const ALERT_SOUND: &str = "Glass";

/// One notification before project and thread context are resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NotificationDraft {
    title: &'static str,
    detail: String,
    sound: Option<&'static str>,
    thread_id: Option<String>,
    workspace_id: Option<String>,
    /// Present only for terminal turn events, so one turn never notifies twice.
    turn_id: Option<String>,
}

/// Project and thread labels resolved from the host projection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ThreadContext {
    project: Option<String>,
    thread: Option<String>,
}

/// Register the notification click handler and start consuming the local host event stream.
pub fn start<R: Runtime>(app: AppHandle<R>, runtime: RuntimeHandle, storage: Storage) {
    let window_app = app.clone();
    if let Err(error) = app.notification().on_action(move |action| {
        if action.action_id() != "tap" {
            return;
        }
        if let Some(window) = window_app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.set_focus();
        }
    }) {
        tracing::warn!(%error, "native notification click handler could not be registered");
    }

    tauri::async_runtime::spawn(async move {
        let mut events = runtime.events();
        let mut notified_turns = HashSet::new();
        loop {
            let envelope = match events.recv().await {
                Ok(envelope) => envelope,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::debug!(skipped, "native notification stream lagged");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let Some(draft) = plan_event(&envelope.event) else {
                continue;
            };
            if let Some(turn_id) = &draft.turn_id {
                if !notified_turns.insert(turn_id.clone()) {
                    continue;
                }
                if notified_turns.len() > MAX_REMEMBERED_TURNS {
                    notified_turns.clear();
                    notified_turns.insert(turn_id.clone());
                }
            }
            let context = load_context(
                &storage,
                draft.thread_id.as_deref(),
                draft.workspace_id.as_deref(),
            )
            .await;
            let body = format_body(
                context.project.as_deref(),
                context.thread.as_deref(),
                &draft.detail,
            );
            show(&app, draft.title, &body, draft.sound);
        }
    });
}

/// Map one committed event onto a notification, or `None` for events that stay quiet.
fn plan_event(event: &ServerEvent) -> Option<NotificationDraft> {
    match event {
        ServerEvent::ApprovalRequested { approval } => {
            let (title, detail) = if approval.kind == ApprovalKind::UserInputQuestion {
                ("Answer needed", question_detail(approval))
            } else {
                ("Approval needed", tool_detail(approval))
            };
            Some(NotificationDraft {
                title,
                detail,
                sound: Some(ALERT_SOUND),
                thread_id: Some(approval.thread_id.clone()),
                workspace_id: None,
                turn_id: None,
            })
        }
        ServerEvent::ActionApprovalRequested {
            approval,
            workspace_id,
            ..
        } => Some(NotificationDraft {
            title: "Quick Action approval",
            detail: action_detail(approval),
            sound: Some(ALERT_SOUND),
            thread_id: approval.thread_id.clone(),
            workspace_id: Some(workspace_id.clone()),
            turn_id: None,
        }),
        ServerEvent::AuthRequired {
            thread_id,
            provider,
            message,
        } => Some(NotificationDraft {
            title: "Authentication required",
            detail: join_nonempty(provider, message, ": "),
            sound: Some(ALERT_SOUND),
            thread_id: Some(thread_id.clone()),
            workspace_id: None,
            turn_id: None,
        }),
        ServerEvent::TurnCompleted { turn } => turn_draft(turn),
        ServerEvent::TurnUpdated { turn } if is_terminal(turn.status) => turn_draft(turn),
        ServerEvent::TurnInterrupted { thread_id, turn_id } => Some(NotificationDraft {
            title: "Turn interrupted",
            detail: "Open Braid to review the turn".to_owned(),
            sound: None,
            thread_id: Some(thread_id.clone()),
            workspace_id: None,
            turn_id: Some(turn_id.clone()),
        }),
        _ => None,
    }
}

/// Turn outcome copy; completed and failed carry their own detail.
fn turn_draft(turn: &Turn) -> Option<NotificationDraft> {
    let (title, sound, detail) = match turn.status {
        TurnStatus::Completed => (
            "Turn completed",
            None,
            first_line(turn.assistant_message.as_deref())
                .unwrap_or_else(|| "Open Braid to review the turn".to_owned()),
        ),
        TurnStatus::Failed => (
            "Turn failed",
            Some(ALERT_SOUND),
            turn.error_code
                .clone()
                .filter(|code| !code.trim().is_empty())
                .unwrap_or_else(|| "Open Braid to review the turn".to_owned()),
        ),
        TurnStatus::Interrupted => (
            "Turn interrupted",
            None,
            "Open Braid to review the turn".to_owned(),
        ),
        TurnStatus::Cancelled => (
            "Turn cancelled",
            None,
            "Open Braid to review the turn".to_owned(),
        ),
        _ => return None,
    };
    Some(NotificationDraft {
        title,
        detail,
        sound,
        thread_id: Some(turn.thread_id.clone()),
        workspace_id: None,
        turn_id: Some(turn.turn_id.clone()),
    })
}

/// Whether a turn status ends the turn.
fn is_terminal(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Completed
            | TurnStatus::Interrupted
            | TurnStatus::Failed
            | TurnStatus::Cancelled
    )
}

/// Human description of a tool approval.
fn tool_detail(approval: &braid_protocol::domain::Approval) -> String {
    let tool = approval
        .request
        .tool_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Tool");
    let command = approval
        .request
        .command
        .as_deref()
        .map(collapse)
        .filter(|command| !command.is_empty());
    let detail = match command {
        Some(command) => format!("{tool}: {command}"),
        None => tool.to_owned(),
    };
    if approval.subagent_id.is_some() {
        format!("Subagent · {detail}")
    } else {
        detail
    }
}

/// Human description of a structured question.
fn question_detail(approval: &braid_protocol::domain::Approval) -> String {
    let payload = &approval.request.payload;
    let question = question_text(payload)
        .or_else(|| approval.request.command.as_deref().map(collapse))
        .or_else(|| approval.request.tool_name.clone())
        .unwrap_or_else(|| "Open Braid to answer the question".to_owned());
    let count = question_count(payload);
    if count > 1 {
        format!("{question} ({count} questions)")
    } else {
        question
    }
}

/// First question label from the provider-specific payload.
fn question_text(payload: &Value) -> Option<String> {
    for list in ["questions", "fields"] {
        if let Some(first) = payload
            .get(list)
            .and_then(Value::as_array)
            .and_then(|items| items.first())
        {
            for key in ["question", "header", "prompt", "label", "message"] {
                if let Some(text) = first.get(key).and_then(Value::as_str) {
                    let text = collapse(text);
                    if !text.is_empty() {
                        return Some(text);
                    }
                }
            }
        }
    }
    for key in ["question", "prompt", "message"] {
        if let Some(text) = payload.get(key).and_then(Value::as_str) {
            let text = collapse(text);
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// Number of questions in a structured payload, defaulting to one.
fn question_count(payload: &Value) -> usize {
    for list in ["questions", "fields"] {
        if let Some(questions) = payload.get(list).and_then(Value::as_array) {
            return questions.len().max(1);
        }
    }
    1
}

/// Human description of a Quick Action approval.
fn action_detail(approval: &braid_protocol::domain::ActionApproval) -> String {
    let action = approval.action_id.trim();
    let command = approval
        .canonical_commands
        .first()
        .map(|command| collapse(command))
        .filter(|command| !command.is_empty());
    match command {
        Some(command) if !action.is_empty() => format!("{action}: {command}"),
        Some(command) => command,
        None if !action.is_empty() => action.to_owned(),
        None => "Open Braid to review the Quick Action".to_owned(),
    }
}

/// Join two labels, skipping the empty one.
fn join_nonempty(left: &str, right: &str, separator: &str) -> String {
    match (left.trim().is_empty(), right.trim().is_empty()) {
        (false, false) => format!("{}{separator}{}", left.trim(), right.trim()),
        (false, true) => left.trim().to_owned(),
        (true, false) => right.trim().to_owned(),
        (true, true) => "Open Braid to sign in again".to_owned(),
    }
}

/// Resolve the project and thread labels a banner shows.
async fn load_context(
    storage: &Storage,
    thread_id: Option<&str>,
    workspace_id: Option<&str>,
) -> ThreadContext {
    if let Some(thread_id) = thread_id {
        let Ok(Some(thread)) = storage.get_thread(thread_id).await else {
            return ThreadContext::default();
        };
        let project = storage
            .get_project(&thread.project_id)
            .await
            .ok()
            .flatten()
            .and_then(|project| usable_project(&project.name));
        return ThreadContext {
            project,
            thread: usable_thread(&thread.title),
        };
    }
    if let Some(workspace_id) = workspace_id {
        let Ok(Some(workspace)) = storage.get_workspace(workspace_id).await else {
            return ThreadContext::default();
        };
        let project = storage
            .get_project(&workspace.project_id)
            .await
            .ok()
            .flatten()
            .and_then(|project| usable_project(&project.name));
        return ThreadContext {
            project,
            thread: None,
        };
    }
    ThreadContext::default()
}

/// Hide the hidden scratch space from banner copy.
fn usable_project(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name == "No Project" {
        None
    } else {
        Some(name.to_owned())
    }
}

/// Hide an empty automatic title.
fn usable_thread(title: &str) -> Option<String> {
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// Compose the banner body without the host name.
fn format_body(project: Option<&str>, thread: Option<&str>, detail: &str) -> String {
    let context: Vec<&str> = [project, thread]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let detail = clip(&collapse(detail), MAX_DETAIL_CHARS);
    let body = if context.is_empty() {
        detail
    } else {
        format!("{} — {detail}", context.join(" · "))
    };
    clip(&body, MAX_BODY_CHARS)
}

/// First non-empty line of an assistant message.
fn first_line(text: Option<&str>) -> Option<String> {
    text?
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// Collapse newlines and repeated spaces into one line.
fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Cut a string to at most `limit` Unicode scalar values.
fn clip(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{}…", kept.trim_end())
    } else {
        kept
    }
}

/// Show one banner; a missing permission or platform support is logged, never fatal.
fn show<R: Runtime>(app: &AppHandle<R>, title: &str, body: &str, sound: Option<&str>) {
    let mut builder = app.notification().builder().title(title).body(body);
    if let Some(sound) = sound {
        builder = builder.sound(sound);
    }
    if let Err(error) = builder.show() {
        tracing::warn!(%error, "native notification could not be shown");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use braid_protocol::domain::{ActionApproval, Approval, ApprovalRequest, TurnStatus};
    use serde_json::json;

    fn approval(kind: ApprovalKind, request: ApprovalRequest) -> Approval {
        Approval {
            approval_id: "approval-1".to_owned(),
            thread_id: "thread-1".to_owned(),
            turn_id: "turn-1".to_owned(),
            kind,
            request,
            ..Approval::default()
        }
    }

    fn turn(status: TurnStatus) -> Turn {
        Turn {
            turn_id: "turn-1".to_owned(),
            thread_id: "thread-1".to_owned(),
            status,
            ..Turn::default()
        }
    }

    #[test]
    fn tool_approval_names_the_tool_and_command() {
        let event = ServerEvent::ApprovalRequested {
            approval: approval(
                ApprovalKind::ToolApproval,
                ApprovalRequest {
                    tool_name: Some("Bash".to_owned()),
                    command: Some("pnpm test\n--filter braid".to_owned()),
                    ..ApprovalRequest::default()
                },
            ),
        };
        let draft = plan_event(&event).expect("tool approval notifies");
        assert_eq!(draft.title, "Approval needed");
        assert_eq!(draft.detail, "Bash: pnpm test --filter braid");
        assert_eq!(draft.sound, Some(ALERT_SOUND));
        assert_eq!(draft.thread_id.as_deref(), Some("thread-1"));
    }

    #[test]
    fn subagent_approval_is_named() {
        let mut approval = approval(
            ApprovalKind::ToolApproval,
            ApprovalRequest {
                tool_name: Some("Read".to_owned()),
                ..ApprovalRequest::default()
            },
        );
        approval.subagent_id = Some("subagent-1".to_owned());
        let event = ServerEvent::ApprovalRequested { approval };
        let draft = plan_event(&event).expect("subagent approval notifies");
        assert_eq!(draft.detail, "Subagent · Read");
    }

    #[test]
    fn question_uses_the_first_question_and_count() {
        let event = ServerEvent::ApprovalRequested {
            approval: approval(
                ApprovalKind::UserInputQuestion,
                ApprovalRequest {
                    tool_name: Some("AskUserQuestion".to_owned()),
                    payload: json!({
                        "questions": [
                            { "question": "Ship it to main?", "header": "Branch" },
                            { "question": "Add tests?", "header": "Tests" }
                        ]
                    }),
                    ..ApprovalRequest::default()
                },
            ),
        };
        let draft = plan_event(&event).expect("question notifies");
        assert_eq!(draft.title, "Answer needed");
        assert_eq!(draft.detail, "Ship it to main? (2 questions)");
    }

    #[test]
    fn question_falls_back_to_a_single_root_prompt() {
        let event = ServerEvent::ApprovalRequested {
            approval: approval(
                ApprovalKind::UserInputQuestion,
                ApprovalRequest {
                    payload: json!({ "prompt": "Which branch?" }),
                    ..ApprovalRequest::default()
                },
            ),
        };
        let draft = plan_event(&event).expect("question notifies");
        assert_eq!(draft.detail, "Which branch?");
    }

    #[test]
    fn action_approval_names_the_action_and_first_command() {
        let approval = ActionApproval {
            action_id: "run-tests".to_owned(),
            canonical_commands: vec!["pnpm test".to_owned(), "pnpm lint".to_owned()],
            ..ActionApproval::default()
        };
        let event = ServerEvent::ActionApprovalRequested {
            approval,
            workspace_id: "workspace-1".to_owned(),
            pty_session_id: None,
        };
        let draft = plan_event(&event).expect("action approval notifies");
        assert_eq!(draft.title, "Quick Action approval");
        assert_eq!(draft.detail, "run-tests: pnpm test");
        assert_eq!(draft.workspace_id.as_deref(), Some("workspace-1"));
    }

    #[test]
    fn auth_required_names_provider_and_message() {
        let event = ServerEvent::AuthRequired {
            thread_id: "thread-1".to_owned(),
            provider: "claude".to_owned(),
            message: "OAuth token expired".to_owned(),
        };
        let draft = plan_event(&event).expect("auth failure notifies");
        assert_eq!(draft.title, "Authentication required");
        assert_eq!(draft.detail, "claude: OAuth token expired");
    }

    #[test]
    fn completed_turn_is_silent_and_shows_the_first_line() {
        let mut turn = turn(TurnStatus::Completed);
        turn.assistant_message = Some("\nStarter split into modules.\nMore detail.".to_owned());
        let event = ServerEvent::TurnCompleted { turn };
        let draft = plan_event(&event).expect("completed turn notifies");
        assert_eq!(draft.title, "Turn completed");
        assert_eq!(draft.detail, "Starter split into modules.");
        assert_eq!(draft.sound, None);
    }

    #[test]
    fn failed_turn_uses_the_error_code_and_alerts() {
        let mut turn = turn(TurnStatus::Failed);
        turn.error_code = Some("provider_timeout".to_owned());
        let event = ServerEvent::TurnUpdated { turn };
        let draft = plan_event(&event).expect("failed turn notifies");
        assert_eq!(draft.title, "Turn failed");
        assert_eq!(draft.detail, "provider_timeout");
        assert_eq!(draft.sound, Some(ALERT_SOUND));
    }

    #[test]
    fn non_terminal_turn_update_stays_quiet() {
        let event = ServerEvent::TurnUpdated {
            turn: turn(TurnStatus::Running),
        };
        assert!(plan_event(&event).is_none());
    }

    #[test]
    fn interrupted_turn_notifies_without_a_turn_object() {
        let event = ServerEvent::TurnInterrupted {
            thread_id: "thread-1".to_owned(),
            turn_id: "turn-1".to_owned(),
        };
        let draft = plan_event(&event).expect("interrupted turn notifies");
        assert_eq!(draft.title, "Turn interrupted");
        assert_eq!(draft.detail, "Open Braid to review the turn");
    }

    #[test]
    fn body_omits_host_and_hidden_project() {
        assert_eq!(
            format_body(Some("braid"), Some("Hooks audit"), "Bash: pnpm test"),
            "braid · Hooks audit — Bash: pnpm test"
        );
        assert_eq!(
            format_body(None, Some("Hooks audit"), "Bash: pnpm test"),
            "Hooks audit — Bash: pnpm test"
        );
        assert_eq!(
            format_body(None, None, "Bash: pnpm test"),
            "Bash: pnpm test"
        );
        assert_eq!(usable_project("No Project"), None);
    }

    #[test]
    fn body_is_bounded_and_single_line() {
        let body = format_body(
            Some("braid"),
            Some("thread"),
            &"x".repeat(MAX_DETAIL_CHARS * 2),
        );
        assert!(body.chars().count() <= MAX_BODY_CHARS);
        assert!(!body.contains('\n'));
    }

    #[test]
    fn terminal_statuses_are_recognized() {
        assert!(is_terminal(TurnStatus::Completed));
        assert!(is_terminal(TurnStatus::Failed));
        assert!(is_terminal(TurnStatus::Interrupted));
        assert!(is_terminal(TurnStatus::Cancelled));
        assert!(!is_terminal(TurnStatus::Running));
    }
}
