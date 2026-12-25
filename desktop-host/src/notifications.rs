//! Native desktop notification planning for the local embedded host.
//!
//! The sidecar is the single writer of `desktop-preferences.json` and the single owner of
//! notification filtering: Electron main only displays what the sidecar emits. It observes the
//! runtime's hook event stream (`HookEvent`) rather than the host-level command hooks, so a
//! notification belongs to the desktop app (Braid icon, Braid permission entry) and works while
//! the window is hidden. Only the local embedded host is observed: a remote headless host must
//! not post banners on the machine it happens to run on.
//!
//! A notification names the action, the project and thread, and the concrete object that needs
//! attention. The host display name is deliberately absent.
//!
//! Waiting tool approvals and structured questions are not banners: the shell shows them in the
//! menu-bar approval popover, which lists every host at once, while browser approvals stay in the
//! thread-scoped browser card and in-app reminder surface. None of them posts a desktop banner.
//! Authentication failures and terminal turn outcomes still post banners because they cannot wait
//! for the operator to look.

use braid_core::runtime::RuntimeHandle;
use braid_core::runtime::hooks::{HookEvent, HookEventKind};
use braid_core::storage::Storage;
use braid_core::sync::RwLockRecovery;
use braid_protocol::domain::{Turn, TurnStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// Longest detail shown in one banner before macOS truncates it.
const MAX_DETAIL_CHARS: usize = 120;
/// Longest complete body, including project and thread context.
const MAX_BODY_CHARS: usize = 180;
/// Most terminal turn ids remembered for duplicate suppression.
const MAX_REMEMBERED_TURNS: usize = 512;
/// Sound used for work that blocks the agent.
const ALERT_SOUND: &str = "Glass";

/// User preferences for native desktop notifications.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationPreferences {
    pub banners: bool,
    pub sound: bool,
    pub quiet_focused: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            banners: true,
            sound: true,
            quiet_focused: false,
        }
    }
}

/// Shared notification preferences persisted as JSON under the data directory.
#[derive(Clone)]
pub struct NotificationPreferencesHandle {
    path: PathBuf,
    preferences: Arc<RwLock<NotificationPreferences>>,
}

impl NotificationPreferencesHandle {
    /// Load preferences from `path`, falling back to defaults when the file is missing,
    /// unreadable or malformed.
    pub fn load(path: PathBuf) -> Self {
        let preferences = match std::fs::read_to_string(&path) {
            Ok(contents) => match serde_json::from_str::<NotificationPreferences>(&contents) {
                Ok(preferences) => preferences,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        path = %path.display(),
                        "desktop notification preferences could not be parsed; using defaults"
                    );
                    NotificationPreferences::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                NotificationPreferences::default()
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    path = %path.display(),
                    "desktop notification preferences could not be read; using defaults"
                );
                NotificationPreferences::default()
            }
        };
        Self {
            path,
            preferences: Arc::new(RwLock::new(preferences)),
        }
    }

    /// Current preferences.
    pub fn get(&self) -> NotificationPreferences {
        self.preferences.read_or_recover().clone()
    }

    /// Persist `preferences` and only then update the in-memory copy.
    pub fn set(
        &self,
        preferences: NotificationPreferences,
    ) -> Result<NotificationPreferences, String> {
        persist_preferences(&self.path, &preferences)?;
        *self.preferences.write_or_recover() = preferences.clone();
        Ok(preferences)
    }
}

/// Write preferences atomically through a sibling temp file.
fn persist_preferences(path: &Path, preferences: &NotificationPreferences) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "create notification preferences directory {}: {error}",
                parent.display()
            )
        })?;
    }
    let json = serde_json::to_string_pretty(preferences)
        .map_err(|error| format!("serialize notification preferences: {error}"))?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, format!("{json}\n"))
        .map_err(|error| format!("write notification preferences {}: {error}", temp.display()))?;
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "replace notification preferences {}: {error}",
            path.display()
        ));
    }
    Ok(())
}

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

/// One notification after context resolution, as emitted on the control channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationDraftWire {
    pub title: String,
    pub body: String,
    pub sound: Option<String>,
}

/// Apply user preferences to one drafted notification.
///
/// Returns `None` when the banner is suppressed, otherwise the draft with sound removed when
/// sound is disabled.
fn filter_draft(
    draft: NotificationDraft,
    preferences: &NotificationPreferences,
    focused: bool,
) -> Option<NotificationDraft> {
    if !preferences.banners {
        return None;
    }
    if preferences.quiet_focused && focused {
        return None;
    }
    let mut draft = draft;
    if !preferences.sound {
        draft.sound = None;
    }
    Some(draft)
}

/// Project and thread labels resolved from the host projection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ThreadContext {
    project: Option<String>,
    thread: Option<String>,
}

/// Subscribe to the local host event stream and emit one planned notification per callback.
///
/// The consumer filters with the current preferences and the shared window-focused flag, loads
/// storage context for the project and thread labels and invokes `on_notification`. The returned
/// join handle stops the consumer when aborted.
pub fn spawn<F>(
    runtime: RuntimeHandle,
    storage: Storage,
    preferences: NotificationPreferencesHandle,
    window_focused: Arc<AtomicBool>,
    on_notification: F,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(NotificationDraftWire) + Send + 'static,
{
    tokio::spawn(async move {
        let mut events = runtime.subscribe_hook_events();
        let mut notified_turns = TurnDeduper::new();
        while let Some(draft) = next_draft(&mut events).await {
            let current = preferences.get();
            let focused = window_focused.load(Ordering::SeqCst);
            let Some(draft) = filter_draft(draft, &current, focused) else {
                continue;
            };
            if let Some(turn_id) = &draft.turn_id
                && !notified_turns.first(turn_id)
            {
                continue;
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
            on_notification(NotificationDraftWire {
                title: draft.title.to_owned(),
                body,
                sound: draft.sound.map(str::to_owned),
            });
        }
    })
}

/// Remembers terminal turn ids so one turn never posts two banners.
struct TurnDeduper {
    seen: HashSet<String>,
}

impl TurnDeduper {
    fn new() -> Self {
        Self {
            seen: HashSet::new(),
        }
    }

    /// Report whether `turn_id` is new, remembering it when it is.
    fn first(&mut self, turn_id: &str) -> bool {
        if !self.seen.insert(turn_id.to_owned()) {
            return false;
        }
        if self.seen.len() > MAX_REMEMBERED_TURNS {
            self.seen.clear();
            self.seen.insert(turn_id.to_owned());
        }
        true
    }
}

/// Wait for the next hook event that maps onto a desktop notification.
///
/// A lagged receiver skips the events it missed and keeps listening, and a closed channel ends the
/// consumer; neither blocks the host actor.
async fn next_draft(
    events: &mut tokio::sync::broadcast::Receiver<HookEvent>,
) -> Option<NotificationDraft> {
    loop {
        match events.recv().await {
            Ok(event) => {
                if let Some(draft) = plan_hook_event(&event) {
                    return Some(draft);
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::debug!(skipped, "native notification stream lagged");
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
        }
    }
}

/// Map one derived hook event onto a notification, or `None` for events that stay quiet.
///
/// Tool approvals and structured questions stay in the menu-bar popover, browser approvals stay in
/// their thread-scoped browser card, and keeping all of them silent here avoids a desktop banner
/// for work already visible in the app.
fn plan_hook_event(event: &HookEvent) -> Option<NotificationDraft> {
    match event.event {
        HookEventKind::AuthRequired => Some(auth_draft(event)),
        HookEventKind::TurnEnded => turn_end_draft(event),
        _ => None,
    }
}

/// Authentication failure banner built from the `auth.required` payload.
fn auth_draft(event: &HookEvent) -> NotificationDraft {
    let provider = text_field(&event.data, "provider");
    let message = text_field(&event.data, "message");
    NotificationDraft {
        title: "Authentication required",
        detail: join_nonempty(&provider, &message, ": "),
        sound: Some(ALERT_SOUND),
        thread_id: event.thread_id.clone(),
        workspace_id: None,
        turn_id: None,
    }
}

/// Read one string field from a hook event payload.
fn text_field(data: &Value, key: &str) -> String {
    data.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// Terminal turn banner built from the `turn.ended` payload (`outcome` plus an optional `turn`).
fn turn_end_draft(event: &HookEvent) -> Option<NotificationDraft> {
    let turn = event
        .data
        .get("turn")
        .and_then(|value| serde_json::from_value::<Turn>(value.clone()).ok());
    let status = match &turn {
        Some(turn) => turn.status,
        None => outcome_status(&event.data)?,
    };
    let (title, sound, detail) = match status {
        TurnStatus::Completed => (
            "Turn completed",
            None,
            turn.as_ref()
                .and_then(|turn| first_line(turn.assistant_message.as_deref()))
                .unwrap_or_else(|| "Open Braid to review the turn".to_owned()),
        ),
        TurnStatus::Failed => (
            "Turn failed",
            Some(ALERT_SOUND),
            turn.as_ref()
                .and_then(|turn| turn.error_code.clone())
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
    let thread_id = turn
        .as_ref()
        .map(|turn| turn.thread_id.clone())
        .or_else(|| event.thread_id.clone())
        .unwrap_or_default();
    let turn_id = turn
        .as_ref()
        .map(|turn| turn.turn_id.clone())
        .or_else(|| event.turn_id.clone())
        .unwrap_or_default();
    Some(NotificationDraft {
        title,
        detail,
        sound,
        thread_id: Some(thread_id),
        workspace_id: None,
        turn_id: Some(turn_id),
    })
}

/// Parse the `outcome` string of a `turn.ended` payload.
fn outcome_status(data: &Value) -> Option<TurnStatus> {
    let raw = data.get("outcome").and_then(Value::as_str)?;
    serde_json::from_value::<TurnStatus>(Value::String(raw.to_owned())).ok()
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

#[cfg(test)]
mod tests {
    use super::*;
    use braid_core::runtime::hooks::HOOK_VERSION;
    use serde_json::json;

    fn hook_event(
        event: HookEventKind,
        thread_id: Option<&str>,
        turn_id: Option<&str>,
        data: Value,
    ) -> HookEvent {
        HookEvent {
            hook_version: HOOK_VERSION.to_owned(),
            event,
            event_id: "thread-1:1".to_owned(),
            occurred_at: 0,
            host_id: None,
            thread_id: thread_id.map(str::to_owned),
            turn_id: turn_id.map(str::to_owned),
            data,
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

    fn turn_ended(turn: &Turn) -> HookEvent {
        hook_event(
            HookEventKind::TurnEnded,
            Some("thread-1"),
            Some("turn-1"),
            json!({ "outcome": turn.status.as_str(), "turn": turn }),
        )
    }

    #[test]
    fn attention_events_stay_in_app_without_a_banner() {
        for kind in [
            HookEventKind::ApprovalWaiting,
            HookEventKind::QuestionWaiting,
            HookEventKind::ActionApprovalWaiting,
            HookEventKind::BrowserApprovalWaiting,
        ] {
            let event = hook_event(
                kind,
                Some("thread-1"),
                Some("turn-1"),
                json!({ "approval": { "approval_id": "approval-1" } }),
            );
            assert!(
                plan_hook_event(&event).is_none(),
                "{kind:?} must stay in the app without a desktop banner"
            );
        }
    }

    #[test]
    fn auth_required_names_provider_and_message() {
        let event = hook_event(
            HookEventKind::AuthRequired,
            Some("thread-1"),
            None,
            json!({ "provider": "claude", "message": "OAuth token expired" }),
        );
        let draft = plan_hook_event(&event).expect("auth failure notifies");
        assert_eq!(draft.title, "Authentication required");
        assert_eq!(draft.detail, "claude: OAuth token expired");
        assert_eq!(draft.sound, Some(ALERT_SOUND));
        assert_eq!(draft.thread_id.as_deref(), Some("thread-1"));
    }

    #[test]
    fn completed_turn_is_silent_and_shows_the_first_line() {
        let mut turn = turn(TurnStatus::Completed);
        turn.assistant_message = Some("\nStarter split into modules.\nMore detail.".to_owned());
        let event = turn_ended(&turn);
        let draft = plan_hook_event(&event).expect("completed turn notifies");
        assert_eq!(draft.title, "Turn completed");
        assert_eq!(draft.detail, "Starter split into modules.");
        assert_eq!(draft.sound, None);
        assert_eq!(draft.turn_id.as_deref(), Some("turn-1"));
    }

    #[test]
    fn failed_turn_uses_the_error_code_and_alerts() {
        let mut turn = turn(TurnStatus::Failed);
        turn.error_code = Some("provider_timeout".to_owned());
        let event = turn_ended(&turn);
        let draft = plan_hook_event(&event).expect("failed turn notifies");
        assert_eq!(draft.title, "Turn failed");
        assert_eq!(draft.detail, "provider_timeout");
        assert_eq!(draft.sound, Some(ALERT_SOUND));
    }

    #[test]
    fn cancelled_turn_notifies_without_sound() {
        let event = turn_ended(&turn(TurnStatus::Cancelled));
        let draft = plan_hook_event(&event).expect("cancelled turn notifies");
        assert_eq!(draft.title, "Turn cancelled");
        assert_eq!(draft.detail, "Open Braid to review the turn");
        assert_eq!(draft.sound, None);
    }

    #[test]
    fn interrupted_turn_notifies_without_a_turn_object() {
        let event = hook_event(
            HookEventKind::TurnEnded,
            Some("thread-1"),
            Some("turn-1"),
            json!({ "outcome": "interrupted", "thread_id": "thread-1", "turn_id": "turn-1" }),
        );
        let draft = plan_hook_event(&event).expect("interrupted turn notifies");
        assert_eq!(draft.title, "Turn interrupted");
        assert_eq!(draft.detail, "Open Braid to review the turn");
        assert_eq!(draft.sound, None);
        assert_eq!(draft.thread_id.as_deref(), Some("thread-1"));
        assert_eq!(draft.turn_id.as_deref(), Some("turn-1"));
    }

    #[test]
    fn non_terminal_or_unrelated_hook_events_stay_quiet() {
        let running = hook_event(
            HookEventKind::TurnStarted,
            Some("thread-1"),
            Some("turn-1"),
            json!({ "turn": turn(TurnStatus::Running) }),
        );
        assert!(plan_hook_event(&running).is_none());
        let non_terminal_end = hook_event(
            HookEventKind::TurnEnded,
            Some("thread-1"),
            Some("turn-1"),
            json!({ "outcome": "running", "turn": turn(TurnStatus::Running) }),
        );
        assert!(plan_hook_event(&non_terminal_end).is_none());
    }

    #[test]
    fn one_turn_notifies_only_once() {
        let mut deduper = TurnDeduper::new();
        assert!(deduper.first("turn-1"));
        assert!(!deduper.first("turn-1"));
        assert!(deduper.first("turn-2"));
    }

    #[tokio::test]
    async fn hook_event_subscription_skips_quiet_events() {
        let (sender, mut receiver) = tokio::sync::broadcast::channel::<HookEvent>(4);
        sender
            .send(hook_event(
                HookEventKind::ApprovalWaiting,
                Some("thread-1"),
                Some("turn-1"),
                json!({}),
            ))
            .expect("send quiet event");
        let mut failed = turn(TurnStatus::Failed);
        failed.error_code = Some("provider_timeout".to_owned());
        sender.send(turn_ended(&failed)).expect("send failed turn");
        drop(sender);
        let draft = next_draft(&mut receiver)
            .await
            .expect("failed turn notifies");
        assert_eq!(draft.title, "Turn failed");
        assert_eq!(draft.detail, "provider_timeout");
        assert!(next_draft(&mut receiver).await.is_none());
    }

    #[tokio::test]
    async fn lagged_hook_subscription_keeps_listening() {
        let (sender, mut receiver) = tokio::sync::broadcast::channel::<HookEvent>(1);
        sender
            .send(hook_event(
                HookEventKind::ApprovalWaiting,
                Some("thread-1"),
                Some("turn-1"),
                json!({}),
            ))
            .expect("send first quiet event");
        sender
            .send(hook_event(
                HookEventKind::QuestionWaiting,
                Some("thread-1"),
                Some("turn-1"),
                json!({}),
            ))
            .expect("send lagging quiet event");
        let mut failed = turn(TurnStatus::Failed);
        failed.error_code = Some("provider_timeout".to_owned());
        sender.send(turn_ended(&failed)).expect("send failed turn");
        drop(sender);
        let draft = next_draft(&mut receiver)
            .await
            .expect("a lagged receiver still sees the newest turn event");
        assert_eq!(draft.title, "Turn failed");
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

    fn draft() -> NotificationDraft {
        NotificationDraft {
            title: "Turn failed",
            detail: "provider_timeout".to_owned(),
            sound: Some(ALERT_SOUND),
            thread_id: Some("thread-1".to_owned()),
            workspace_id: None,
            turn_id: Some("turn-1".to_owned()),
        }
    }

    fn temp_preferences_dir() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "braid-notification-preferences-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn preferences_default_to_banners_and_sound_enabled() {
        assert_eq!(
            NotificationPreferences::default(),
            NotificationPreferences {
                banners: true,
                sound: true,
                quiet_focused: false,
            }
        );
    }

    #[test]
    fn preferences_json_uses_camel_case_and_tolerates_missing_fields() {
        let preferences = NotificationPreferences {
            banners: false,
            sound: false,
            quiet_focused: true,
        };
        let value = serde_json::to_value(&preferences).expect("serialize preferences");
        assert_eq!(value["banners"], serde_json::json!(false));
        assert_eq!(value["sound"], serde_json::json!(false));
        assert_eq!(value["quietFocused"], serde_json::json!(true));
        assert!(value.get("quiet_focused").is_none());
        let parsed: NotificationPreferences =
            serde_json::from_value(value).expect("round-trip preferences");
        assert_eq!(parsed, preferences);

        let partial: NotificationPreferences =
            serde_json::from_str(r#"{"sound": false}"#).expect("missing fields default");
        assert_eq!(
            partial,
            NotificationPreferences {
                banners: true,
                sound: false,
                quiet_focused: false,
            }
        );
    }

    #[test]
    fn preferences_save_and_load_round_trip() {
        let dir = temp_preferences_dir();
        let path = dir.join("desktop-preferences.json");
        let handle = NotificationPreferencesHandle::load(path.clone());
        assert_eq!(handle.get(), NotificationPreferences::default());

        let updated = NotificationPreferences {
            banners: false,
            sound: true,
            quiet_focused: true,
        };
        let saved = handle.set(updated.clone()).expect("persist preferences");
        assert_eq!(saved, updated);
        assert_eq!(handle.get(), updated);

        let reloaded = NotificationPreferencesHandle::load(path);
        assert_eq!(reloaded.get(), updated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferences_malformed_file_falls_back_to_defaults() {
        let dir = temp_preferences_dir();
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("desktop-preferences.json");
        std::fs::write(&path, "{not valid json").expect("write malformed file");
        let handle = NotificationPreferencesHandle::load(path);
        assert_eq!(handle.get(), NotificationPreferences::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferences_failed_save_keeps_memory_unchanged() {
        let dir = temp_preferences_dir();
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, "file").expect("write blocker");
        let handle = NotificationPreferencesHandle::load(blocker.join("desktop-preferences.json"));
        let updated = NotificationPreferences {
            banners: false,
            sound: false,
            quiet_focused: true,
        };
        assert!(handle.set(updated).is_err());
        assert_eq!(handle.get(), NotificationPreferences::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn banners_disabled_suppresses_notifications() {
        let preferences = NotificationPreferences {
            banners: false,
            sound: true,
            quiet_focused: false,
        };
        assert_eq!(filter_draft(draft(), &preferences, false), None);
        assert_eq!(filter_draft(draft(), &preferences, true), None);
    }

    #[test]
    fn sound_disabled_strips_sound_but_keeps_title_and_detail() {
        let preferences = NotificationPreferences {
            banners: true,
            sound: false,
            quiet_focused: false,
        };
        let filtered = filter_draft(draft(), &preferences, false).expect("banner still shows");
        assert_eq!(filtered.sound, None);
        assert_eq!(filtered.title, "Turn failed");
        assert_eq!(filtered.detail, "provider_timeout");
    }

    #[test]
    fn quiet_focused_suppresses_only_while_focused() {
        let preferences = NotificationPreferences {
            banners: true,
            sound: true,
            quiet_focused: true,
        };
        assert_eq!(filter_draft(draft(), &preferences, true), None);
        let filtered = filter_draft(draft(), &preferences, false).expect("unfocused still shows");
        assert_eq!(filtered.sound, Some(ALERT_SOUND));
    }

    #[test]
    fn wire_draft_serializes_title_body_and_sound() {
        let wire = NotificationDraftWire {
            title: "Turn failed".to_owned(),
            body: "braid · Hooks audit — provider_timeout".to_owned(),
            sound: Some(ALERT_SOUND.to_owned()),
        };
        assert_eq!(
            serde_json::to_value(&wire).expect("serialize wire"),
            json!({
                "title": "Turn failed",
                "body": "braid · Hooks audit — provider_timeout",
                "sound": "Glass",
            })
        );
        let silent = NotificationDraftWire {
            sound: None,
            ..wire
        };
        let value = serde_json::to_value(&silent).expect("serialize silent wire");
        assert!(value.get("sound").is_some_and(serde_json::Value::is_null));
    }
}
