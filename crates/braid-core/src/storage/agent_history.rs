//! Import of local coding-agent session histories as durable Braid threads and turns.
//!
//! One call inserts every non-duplicate session of a project inside a single write transaction,
//! reusing an already registered project whose canonical root matches. Imported threads keep the
//! originating provider session identifier so re-importing the same history is idempotent.

use std::path::{Path, PathBuf};

use braid_protocol::domain::{Project, ToolCallProgress, ToolCallStatus, UserMessage};
use sqlx::{AssertSqlSafe, Row, Sqlite, Transaction};
use uuid::Uuid;

use super::{PROJECT_COLUMNS, Storage, project_from_row};
use crate::error::CoreError;

/// Fallback model recorded when an imported session never reported one.
const FALLBACK_MODEL: &str = "imported";

/// One local agent session ready to be materialized as a Braid thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHistorySession {
    /// Originating agent provider identifier, such as `claude` or `codex`.
    pub source: String,
    /// Identifier the originating provider assigned to the session.
    pub session_id: String,
    /// Display title derived from the conversation's first user message.
    pub title: String,
    /// Last activity timestamp in epoch milliseconds.
    pub updated_at: i64,
    /// Model reported by the session, when it reported one.
    pub model: Option<String>,
    /// Ordered conversation turns of the session.
    pub turns: Vec<AgentHistoryTurn>,
}

/// One simplified tool invocation recorded inside an imported session turn.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentHistoryTool {
    /// Tool name as recorded by the originating agent.
    pub name: String,
    /// Bounded summary of the tool input, when present.
    pub input: Option<String>,
    /// Bounded summary of the tool output, when present.
    pub output: Option<String>,
}

/// One user message and its following assistant reply inside an imported session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHistoryTurn {
    /// Text the user sent.
    pub user_text: String,
    /// Joined assistant text, when the turn received one.
    pub assistant_text: Option<String>,
    /// Time the user message was recorded, in epoch milliseconds.
    pub created_at: i64,
    /// Time the assistant reply completed, when one was recorded.
    pub finished_at: Option<i64>,
    /// Simplified tool calls and outputs observed during the turn, in order.
    pub tools: Vec<AgentHistoryTool>,
}

/// Result of importing one project's sessions.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentHistoryImportOutcome {
    /// Existing or newly registered project row.
    pub project: Project,
    /// Number of sessions that became threads.
    pub imported_threads: u32,
    /// Number of sessions skipped as duplicates or empty.
    pub skipped_threads: u32,
}

/// Result of importing or backfilling one agent session as a Braid thread.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentHistorySessionOutcome {
    /// Existing or newly registered project row.
    pub project: Project,
    /// Thread carrying the imported session.
    pub thread_id: String,
    /// Whether this call created the thread.
    pub created_thread: bool,
    /// Turns appended by this call.
    pub added_turns: u32,
    /// Total turns on the thread after this call.
    pub total_turns: u32,
}

/// Parameters for inserting one completed imported turn inside an open transaction.
struct HistoryTurnInsert<'a> {
    thread_id: &'a str,
    ordinal: i64,
    provider: &'a str,
    model: &'a str,
    turn: &'a AgentHistoryTurn,
    turn_index: usize,
}

/// Fingerprint of one turn already stored in the thread, consumed once as incoming turns match.
struct ExistingTurnKey {
    ordinal: i64,
    created_at: i64,
    user: String,
    assistant: String,
    tool_calls_empty: bool,
    consumed: bool,
}

impl Storage {
    /// Import local agent sessions as threads and completed turns of one project.
    ///
    /// The project is matched by canonical `root_path` and reused when present; otherwise it is
    /// registered together with its `main` workspace in the same transaction. A session whose
    /// `provider` and `provider_session_id` already have a thread in the project is skipped, and a
    /// session carrying no turns is skipped as well.
    pub async fn import_agent_history_project(
        &self,
        name: &str,
        root_path: &str,
        default_branch: &str,
        sessions: &[AgentHistorySession],
    ) -> Result<AgentHistoryImportOutcome, CoreError> {
        let timestamp = crate::now_ms();
        let mut transaction = self.begin_write().await?;

        let (project, workspace_id) =
            ensure_project_in_tx(&mut transaction, name, root_path, default_branch, timestamp)
                .await?;

        let mut imported_threads = 0u32;
        let mut skipped_threads = 0u32;
        for session in sessions {
            if session.turns.is_empty() {
                skipped_threads = skipped_threads.saturating_add(1);
                continue;
            }
            let duplicate: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM proj_threads \
                 WHERE project_id = ? AND provider = ? AND provider_session_id = ? LIMIT 1",
            )
            .bind(&project.project_id)
            .bind(&session.source)
            .bind(&session.session_id)
            .fetch_optional(&mut *transaction)
            .await?;
            if duplicate.is_some() {
                skipped_threads = skipped_threads.saturating_add(1);
                continue;
            }

            let thread_id = Uuid::now_v7().to_string();
            let title = if session.title.trim().is_empty() {
                format!("{} thread", session.source)
            } else {
                session.title.clone()
            };
            let model = session
                .model
                .as_deref()
                .filter(|model| !model.trim().is_empty())
                .unwrap_or(FALLBACK_MODEL)
                .to_owned();

            sqlx::query(
                "INSERT INTO proj_threads \
                 (thread_id, project_id, workspace_id, title, status, provider, \
                  provider_session_id, model, reasoning_effort, permission_mode, interaction_mode, \
                  queue_held, last_event_seq, updated_at) \
                 VALUES (?, ?, ?, ?, 'idle', ?, ?, ?, NULL, 'supervised', 'normal', 0, 0, ?)",
            )
            .bind(&thread_id)
            .bind(&project.project_id)
            .bind(&workspace_id)
            .bind(&title)
            .bind(&session.source)
            .bind(&session.session_id)
            .bind(&model)
            .bind(session.updated_at)
            .execute(&mut *transaction)
            .await?;

            for (index, turn) in session.turns.iter().enumerate() {
                let ordinal = i64::try_from(index + 1).map_err(|_| {
                    CoreError::InvalidInput("a session has too many turns to import".to_owned())
                })?;
                insert_history_turn_in_tx(
                    &mut transaction,
                    HistoryTurnInsert {
                        thread_id: thread_id.as_str(),
                        ordinal,
                        provider: session.source.as_str(),
                        model: model.as_str(),
                        turn,
                        turn_index: index,
                    },
                )
                .await?;
            }
            imported_threads = imported_threads.saturating_add(1);
        }

        transaction.commit().await?;
        Ok(AgentHistoryImportOutcome {
            project,
            imported_threads,
            skipped_threads,
        })
    }

    /// Import or backfill one local agent session as a thread of its project.
    ///
    /// The project is matched or registered by `cwd` and its main workspace reused; `branch` names
    /// the default branch when a project is registered. A session with no turns is rejected. A
    /// thread already holding the same `provider` and `provider_session_id` is reused only when it
    /// belongs to that project; a different project conflicts. New turns are appended in session
    /// order and existing turns are skipped by exact timestamp/content or content-only match.
    pub async fn import_agent_history_session(
        &self,
        session: &AgentHistorySession,
        cwd: &str,
        branch: Option<&str>,
        default_model: Option<&str>,
    ) -> Result<AgentHistorySessionOutcome, CoreError> {
        if session.turns.is_empty() {
            return Err(CoreError::InvalidInput(
                "transcriptEmpty: session has no turns".to_owned(),
            ));
        }
        let timestamp = crate::now_ms();
        let default_branch = branch
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
            .unwrap_or("main");
        let project_name = Path::new(cwd)
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(session.source.as_str());
        let resolved_model = resolve_session_model(session, default_model);

        let mut transaction = self.begin_write().await?;
        let (project, workspace_id) = ensure_project_in_tx(
            &mut transaction,
            project_name,
            cwd,
            default_branch,
            timestamp,
        )
        .await?;

        let existing_threads = sqlx::query(
            "SELECT t.thread_id, t.model, t.updated_at, p.root_path \
             FROM proj_threads t JOIN proj_projects p ON p.project_id = t.project_id \
             WHERE t.provider = ? AND t.provider_session_id = ? \
             ORDER BY t.updated_at, t.thread_id",
        )
        .bind(&session.source)
        .bind(&session.session_id)
        .fetch_all(&mut *transaction)
        .await?;

        for row in &existing_threads {
            let stored_root: String = row.try_get("root_path")?;
            if !roots_match(&stored_root, cwd) {
                return Err(CoreError::InvalidInput(format!(
                    "agent_session_conflict: conversationHeldElsewhere for {} {}",
                    session.source, session.session_id
                )));
            }
        }

        if let Some(row) = existing_threads.first() {
            let thread_id: String = row.try_get("thread_id")?;
            let existing_model: String = row.try_get("model")?;
            let existing_updated_at: i64 = row.try_get("updated_at")?;

            let needs_model_update =
                existing_model.trim().is_empty() || existing_model.trim() == FALLBACK_MODEL;
            let fallback_thread_model = if existing_model.trim().is_empty() {
                FALLBACK_MODEL.to_owned()
            } else {
                existing_model.clone()
            };
            let thread_model = if needs_model_update {
                resolved_model.clone().unwrap_or(fallback_thread_model)
            } else {
                existing_model.clone()
            };

            let rows = sqlx::query(
                "SELECT ordinal, created_at, user_message_json, assistant_message, tool_calls_json \
                 FROM proj_turns WHERE thread_id = ? ORDER BY ordinal, created_at",
            )
            .bind(&thread_id)
            .fetch_all(&mut *transaction)
            .await?;

            let mut existing_turns = Vec::with_capacity(rows.len());
            let mut max_ordinal = 0i64;
            for row in &rows {
                let ordinal: i64 = row.try_get("ordinal")?;
                max_ordinal = max_ordinal.max(ordinal);
                let created_at: i64 = row.try_get("created_at")?;
                let user_message_json: String = row.try_get("user_message_json")?;
                let user_message: UserMessage = serde_json::from_str(&user_message_json)?;
                let assistant_message: Option<String> = row.try_get("assistant_message")?;
                let tool_calls_json: String = row.try_get("tool_calls_json")?;
                existing_turns.push(ExistingTurnKey {
                    ordinal,
                    created_at,
                    user: normalize_history_text(&user_message.text),
                    assistant: normalize_history_text(assistant_message.as_deref().unwrap_or("")),
                    tool_calls_empty: stored_tool_calls_empty(&tool_calls_json),
                    consumed: false,
                });
            }
            let existing_count = u32::try_from(existing_turns.len()).map_err(|_| {
                CoreError::InvalidInput("a session has too many turns to import".to_owned())
            })?;
            let mut added_turns = 0u32;
            let mut next_ordinal = max_ordinal;
            for (index, turn) in session.turns.iter().enumerate() {
                let user = normalize_history_text(&turn.user_text);
                let assistant =
                    normalize_history_text(turn.assistant_text.as_deref().unwrap_or(""));
                let incoming_has_assistant = !assistant.is_empty();
                let incoming_has_tools = !turn.tools.is_empty();
                let matched = existing_turns
                    .iter()
                    .position(|existing| {
                        !existing.consumed
                            && existing.created_at == turn.created_at
                            && existing.user == user
                            && existing.assistant == assistant
                    })
                    .or_else(|| {
                        existing_turns.iter().position(|existing| {
                            !existing.consumed
                                && existing.user == user
                                && existing.assistant == assistant
                        })
                    })
                    .or_else(|| {
                        existing_turns.iter().position(|existing| {
                            !existing.consumed
                                && existing.user == user
                                && (existing.assistant.is_empty() != assistant.is_empty())
                        })
                    });
                if let Some(position) = matched {
                    existing_turns[position].consumed = true;
                    let existing_ordinal = existing_turns[position].ordinal;
                    let existing_created_at = existing_turns[position].created_at;
                    let enrich_assistant =
                        existing_turns[position].assistant.is_empty() && incoming_has_assistant;
                    let enrich_tools =
                        existing_turns[position].tool_calls_empty && incoming_has_tools;
                    if enrich_assistant {
                        let assistant_message = turn
                            .assistant_text
                            .as_deref()
                            .filter(|text| !text.is_empty());
                        let first_token_at = turn.finished_at.unwrap_or(existing_created_at);
                        if enrich_tools {
                            let tool_calls_json = serde_json::to_string(&history_tool_calls(
                                &thread_id, index, turn,
                            ))?;
                            sqlx::query(
                                "UPDATE proj_turns SET assistant_message = ?, finished_at = ?, \
                                 first_token_at = ?, tool_calls_json = ? \
                                 WHERE thread_id = ? AND ordinal = ?",
                            )
                            .bind(assistant_message)
                            .bind(turn.finished_at)
                            .bind(first_token_at)
                            .bind(&tool_calls_json)
                            .bind(&thread_id)
                            .bind(existing_ordinal)
                            .execute(&mut *transaction)
                            .await?;
                            existing_turns[position].tool_calls_empty = false;
                        } else {
                            sqlx::query(
                                "UPDATE proj_turns SET assistant_message = ?, finished_at = ?, \
                                 first_token_at = ? WHERE thread_id = ? AND ordinal = ?",
                            )
                            .bind(assistant_message)
                            .bind(turn.finished_at)
                            .bind(first_token_at)
                            .bind(&thread_id)
                            .bind(existing_ordinal)
                            .execute(&mut *transaction)
                            .await?;
                        }
                        existing_turns[position].assistant = assistant.clone();
                    } else if enrich_tools {
                        let tool_calls_json =
                            serde_json::to_string(&history_tool_calls(&thread_id, index, turn))?;
                        sqlx::query(
                            "UPDATE proj_turns SET tool_calls_json = ? \
                             WHERE thread_id = ? AND ordinal = ?",
                        )
                        .bind(&tool_calls_json)
                        .bind(&thread_id)
                        .bind(existing_ordinal)
                        .execute(&mut *transaction)
                        .await?;
                        existing_turns[position].tool_calls_empty = false;
                    }
                    continue;
                }
                next_ordinal = next_ordinal.checked_add(1).ok_or_else(|| {
                    CoreError::InvalidInput("a session has too many turns to import".to_owned())
                })?;
                insert_history_turn_in_tx(
                    &mut transaction,
                    HistoryTurnInsert {
                        thread_id: thread_id.as_str(),
                        ordinal: next_ordinal,
                        provider: session.source.as_str(),
                        model: thread_model.as_str(),
                        turn,
                        turn_index: index,
                    },
                )
                .await?;
                added_turns = added_turns.saturating_add(1);
            }

            let updated_at = existing_updated_at.max(session.updated_at);
            if updated_at != existing_updated_at || thread_model != existing_model {
                if thread_model != existing_model {
                    sqlx::query(
                        "UPDATE proj_threads SET updated_at = ?, model = ? WHERE thread_id = ?",
                    )
                    .bind(updated_at)
                    .bind(&thread_model)
                    .bind(&thread_id)
                    .execute(&mut *transaction)
                    .await?;
                } else {
                    sqlx::query("UPDATE proj_threads SET updated_at = ? WHERE thread_id = ?")
                        .bind(updated_at)
                        .bind(&thread_id)
                        .execute(&mut *transaction)
                        .await?;
                }
            }

            transaction.commit().await?;
            return Ok(AgentHistorySessionOutcome {
                project,
                thread_id,
                created_thread: false,
                added_turns,
                total_turns: existing_count.saturating_add(added_turns),
            });
        }

        let thread_id = Uuid::now_v7().to_string();
        let title = if session.title.trim().is_empty() {
            format!("{} thread", session.source)
        } else {
            session.title.trim().to_owned()
        };
        let model = resolved_model
            .clone()
            .unwrap_or_else(|| FALLBACK_MODEL.to_owned());
        sqlx::query(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, \
              provider_session_id, model, reasoning_effort, permission_mode, interaction_mode, \
              queue_held, last_event_seq, updated_at) \
             VALUES (?, ?, ?, ?, 'idle', ?, ?, ?, NULL, 'supervised', 'normal', 0, 0, ?)",
        )
        .bind(&thread_id)
        .bind(&project.project_id)
        .bind(&workspace_id)
        .bind(&title)
        .bind(&session.source)
        .bind(&session.session_id)
        .bind(&model)
        .bind(session.updated_at)
        .execute(&mut *transaction)
        .await?;

        for (index, turn) in session.turns.iter().enumerate() {
            let ordinal = i64::try_from(index + 1).map_err(|_| {
                CoreError::InvalidInput("a session has too many turns to import".to_owned())
            })?;
            insert_history_turn_in_tx(
                &mut transaction,
                HistoryTurnInsert {
                    thread_id: thread_id.as_str(),
                    ordinal,
                    provider: session.source.as_str(),
                    model: model.as_str(),
                    turn,
                    turn_index: index,
                },
            )
            .await?;
        }
        let total_turns = u32::try_from(session.turns.len()).map_err(|_| {
            CoreError::InvalidInput("a session has too many turns to import".to_owned())
        })?;

        transaction.commit().await?;
        Ok(AgentHistorySessionOutcome {
            project,
            thread_id,
            created_thread: true,
            added_turns: total_turns,
            total_turns,
        })
    }
}

/// Pick the model reported by the session or fall back to the caller's default.
fn resolve_session_model(
    session: &AgentHistorySession,
    default_model: Option<&str>,
) -> Option<String> {
    session
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .or_else(|| {
            default_model
                .map(str::trim)
                .filter(|model| !model.is_empty())
        })
        .map(str::to_owned)
}

/// Whether a stored project root refers to the same directory as the requested one.
fn roots_match(stored_root: &str, requested_root: &str) -> bool {
    if stored_root == requested_root {
        return true;
    }
    match (
        std::fs::canonicalize(stored_root),
        std::fs::canonicalize(requested_root),
    ) {
        (Ok(stored), Ok(requested)) => stored == requested,
        _ => false,
    }
}

/// Normalize one side of a turn fingerprint for stable content matching.
fn normalize_history_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a stored tool call list carries no tool evidence.
fn stored_tool_calls_empty(json: &str) -> bool {
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return true;
    }
    serde_json::from_str::<Vec<serde_json::Value>>(trimmed)
        .is_ok_and(|tool_calls| tool_calls.is_empty())
}

/// Bound one imported tool output so a single tool call never stores unbounded text.
fn truncate_history_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

/// Encode the simplified tools of one imported turn as standard completed tool calls.
fn history_tool_calls(
    thread_id: &str,
    turn_index: usize,
    turn: &AgentHistoryTurn,
) -> Vec<ToolCallProgress> {
    turn.tools
        .iter()
        .enumerate()
        .map(|(tool_index, tool)| ToolCallProgress {
            tool_call_id: format!("{thread_id}:hist:{turn_index}:{tool_index}"),
            name: tool.name.clone(),
            status: ToolCallStatus::Completed,
            output_preview: tool
                .output
                .as_deref()
                .map(|output| truncate_history_text(output, 2_000)),
            blob_sha256: None,
            category: None,
            title: Some(tool.name.clone()),
            input: tool.input.clone(),
            input_truncated: None,
            started_at: Some(turn.created_at),
            finished_at: Some(turn.finished_at.unwrap_or(turn.created_at)),
            exit_code: None,
            metadata: None,
        })
        .collect()
}

/// Insert one completed imported turn with its tool evidence inside an open transaction.
async fn insert_history_turn_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    insert: HistoryTurnInsert<'_>,
) -> Result<(), CoreError> {
    let HistoryTurnInsert {
        thread_id,
        ordinal,
        provider,
        model,
        turn,
        turn_index,
    } = insert;
    let created_at = turn.created_at;
    let started_at = created_at;
    let first_token_at = turn.finished_at.unwrap_or(created_at);
    let assistant_message = turn
        .assistant_text
        .as_deref()
        .filter(|text| !text.is_empty());
    let user_message_json = serde_json::to_string(&UserMessage {
        text: turn.user_text.clone(),
        attachments: Vec::new(),
    })?;
    let tool_calls_json = serde_json::to_string(&history_tool_calls(thread_id, turn_index, turn))?;
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, \
          steer_when_ready_turn_id, provider, model, reasoning_effort, \
          user_message_json, usage_json, error_code, error_message, created_at, \
          started_at, finished_at, first_token_at, checkpoint_id, assistant_message, \
          reasoning_summary, assistant_blob_sha256, tool_calls_json, items_json, \
          rolled_back_at, rolled_back_by_checkpoint_id) \
         VALUES (?, ?, ?, 'completed', NULL, NULL, ?, ?, NULL, ?, NULL, NULL, NULL, ?, \
          ?, ?, ?, NULL, ?, NULL, NULL, ?, '[]', NULL, NULL)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(thread_id)
    .bind(ordinal)
    .bind(provider)
    .bind(model)
    .bind(user_message_json)
    .bind(created_at)
    .bind(started_at)
    .bind(turn.finished_at)
    .bind(first_token_at)
    .bind(assistant_message)
    .bind(tool_calls_json)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Find or register the project and return it with its main workspace identifier.
async fn ensure_project_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    name: &str,
    root_path: &str,
    default_branch: &str,
    timestamp: i64,
) -> Result<(Project, String), CoreError> {
    let candidate_root = PathBuf::from(root_path);
    let canonical_root =
        std::fs::canonicalize(&candidate_root).unwrap_or_else(|_| candidate_root.clone());

    let sql =
        format!("SELECT {PROJECT_COLUMNS} FROM proj_projects ORDER BY created_at, project_id");
    let rows = sqlx::query(AssertSqlSafe(sql))
        .fetch_all(&mut **transaction)
        .await?;
    let existing = rows
        .iter()
        .map(project_from_row)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|project| {
            project.root_path == root_path
                || std::fs::canonicalize(&project.root_path)
                    .is_ok_and(|stored| stored == canonical_root)
        });

    if let Some(project) = existing {
        let workspace_id = main_workspace_id_in_tx(transaction, &project.project_id).await?;
        let workspace_id = match workspace_id {
            Some(workspace_id) => workspace_id,
            None => {
                insert_main_workspace_in_tx(
                    transaction,
                    &project.project_id,
                    &project.root_path,
                    &project.default_branch,
                    timestamp,
                )
                .await?
            }
        };
        return Ok((project, workspace_id));
    }

    let project = Project {
        project_id: Uuid::now_v7().to_string(),
        name: name.to_string(),
        root_path: root_path.to_string(),
        default_branch: default_branch.to_string(),
        created_at: timestamp,
        updated_at: timestamp,
        auto_worktree: Some(false),
    };
    sqlx::query(
        "INSERT INTO proj_projects \
         (project_id, name, root_path, default_branch, created_at, updated_at, auto_worktree) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&project.project_id)
    .bind(&project.name)
    .bind(&project.root_path)
    .bind(&project.default_branch)
    .bind(project.created_at)
    .bind(project.updated_at)
    .bind(i64::from(project.auto_worktree.unwrap_or(false)))
    .execute(&mut **transaction)
    .await?;
    let workspace_id = insert_main_workspace_in_tx(
        transaction,
        &project.project_id,
        root_path,
        default_branch,
        timestamp,
    )
    .await?;
    Ok((project, workspace_id))
}

/// Main workspace identifier of a project, or `None` when the project has no main checkout.
async fn main_workspace_id_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<Option<String>, CoreError> {
    let workspace_id: Option<String> = sqlx::query_scalar(
        "SELECT workspace_id FROM proj_workspaces \
         WHERE project_id = ? AND kind = 'main' ORDER BY created_at, workspace_id LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(workspace_id)
}

/// Insert the project's main workspace exactly like a newly registered project.
async fn insert_main_workspace_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    root_path: &str,
    default_branch: &str,
    timestamp: i64,
) -> Result<String, CoreError> {
    let workspace_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO proj_workspaces \
         (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&workspace_id)
    .bind(project_id)
    .bind("main")
    .bind("active")
    .bind(default_branch)
    .bind(root_path)
    .bind(timestamp)
    .bind(timestamp)
    .execute(&mut **transaction)
    .await?;
    Ok(workspace_id)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use braid_protocol::domain::WorkspaceKind;

    use super::*;
    use crate::storage::StorageConfig;

    async fn open_storage(dir: &Path) -> Storage {
        Storage::open(StorageConfig {
            data_dir: dir.to_path_buf(),
            ..Default::default()
        })
        .await
        .expect("storage should open")
    }

    fn session(
        source: &str,
        session_id: &str,
        title: &str,
        model: Option<&str>,
    ) -> AgentHistorySession {
        AgentHistorySession {
            source: source.to_owned(),
            session_id: session_id.to_owned(),
            title: title.to_owned(),
            updated_at: 5_000,
            model: model.map(str::to_owned),
            turns: vec![
                AgentHistoryTurn {
                    user_text: "hello".to_owned(),
                    assistant_text: Some("world".to_owned()),
                    created_at: 1_000,
                    finished_at: Some(1_500),
                    tools: Vec::new(),
                },
                AgentHistoryTurn {
                    user_text: "again".to_owned(),
                    assistant_text: None,
                    created_at: 2_000,
                    finished_at: None,
                    tools: Vec::new(),
                },
            ],
        }
    }

    #[tokio::test]
    async fn import_creates_project_threads_and_turns() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();

        let outcome = storage
            .import_agent_history_project(
                "repo",
                &root,
                "main",
                &[
                    session("claude", "session-1", "First thread", Some("claude-sonnet")),
                    session("codex", "session-2", "Second thread", None),
                ],
            )
            .await
            .expect("import should succeed");

        assert_eq!(outcome.imported_threads, 2);
        assert_eq!(outcome.skipped_threads, 0);
        assert_eq!(outcome.project.name, "repo");
        assert_eq!(outcome.project.root_path, root);

        let projects = storage.list_projects().await.expect("projects");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].project_id, outcome.project.project_id);

        let workspaces = storage
            .list_workspaces(&outcome.project.project_id)
            .await
            .expect("workspaces");
        assert_eq!(workspaces.len(), 1);
        assert_eq!(workspaces[0].kind, WorkspaceKind::Main);

        let threads = storage
            .list_threads(&outcome.project.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 2);
        let claude = threads
            .iter()
            .find(|thread| thread.provider == "claude")
            .expect("claude thread");
        assert_eq!(claude.provider_session_id.as_deref(), Some("session-1"));
        assert_eq!(claude.model, "claude-sonnet");
        assert_eq!(claude.title, "First thread");
        assert_eq!(claude.status, braid_protocol::domain::ThreadStatus::Idle);
        assert_eq!(
            claude.permission_mode,
            braid_protocol::domain::PermissionMode::Supervised
        );
        assert_eq!(
            claude.interaction_mode,
            braid_protocol::domain::InteractionMode::Normal
        );
        assert_eq!(claude.updated_at, 5_000);
        assert_eq!(claude.workspace_id, workspaces[0].workspace_id);

        let codex = threads
            .iter()
            .find(|thread| thread.provider == "codex")
            .expect("codex thread");
        assert_eq!(codex.model, "imported");

        let turns = storage.list_turns(&claude.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].ordinal, 1);
        assert_eq!(
            turns[0].status,
            braid_protocol::domain::TurnStatus::Completed
        );
        assert_eq!(turns[0].user_message.text, "hello");
        assert_eq!(turns[0].assistant_message.as_deref(), Some("world"));
        assert_eq!(turns[0].provider, "claude");
        assert_eq!(turns[0].model, "claude-sonnet");
        assert_eq!(turns[0].created_at, 1_000);
        assert_eq!(turns[0].started_at, Some(1_000));
        assert_eq!(turns[0].finished_at, Some(1_500));
        assert_eq!(turns[0].first_token_at, Some(1_500));
        assert_eq!(turns[1].ordinal, 2);
        assert_eq!(turns[1].assistant_message, None);
        assert_eq!(turns[1].finished_at, None);
        assert_eq!(turns[1].first_token_at, Some(2_000));
    }

    #[tokio::test]
    async fn import_reuses_existing_project_by_canonical_root() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let existing = storage
            .create_project("Existing", &root, "main")
            .await
            .expect("create project");

        let outcome = storage
            .import_agent_history_project(
                "Different name",
                &root,
                "other",
                &[session("claude", "session-1", "First", None)],
            )
            .await
            .expect("import should succeed");

        assert_eq!(outcome.project.project_id, existing.project_id);
        assert_eq!(outcome.project.name, "Existing");
        let projects = storage.list_projects().await.expect("projects");
        assert_eq!(projects.len(), 1);
        let workspaces = storage
            .list_workspaces(&existing.project_id)
            .await
            .expect("workspaces");
        assert_eq!(workspaces.len(), 1);
        let threads = storage
            .list_threads(&existing.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].workspace_id, workspaces[0].workspace_id);
    }

    #[tokio::test]
    async fn duplicate_import_skips_existing_sessions() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let sessions = vec![session("claude", "session-1", "First", None)];

        let first = storage
            .import_agent_history_project("repo", &root, "main", &sessions)
            .await
            .expect("first import");
        assert_eq!(first.imported_threads, 1);
        assert_eq!(first.skipped_threads, 0);

        let second = storage
            .import_agent_history_project("repo", &root, "main", &sessions)
            .await
            .expect("second import");
        assert_eq!(second.imported_threads, 0);
        assert_eq!(second.skipped_threads, 1);
        assert_eq!(second.project.project_id, first.project.project_id);
        let threads = storage
            .list_threads(&first.project.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        let turns = storage
            .list_turns(&threads[0].thread_id)
            .await
            .expect("turns");
        assert_eq!(turns.len(), 2);
    }

    #[tokio::test]
    async fn empty_session_is_skipped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let mut empty = session("claude", "session-empty", "Empty", None);
        empty.turns.clear();

        let outcome = storage
            .import_agent_history_project(
                "repo",
                &root,
                "main",
                &[empty, session("codex", "session-1", "Valid", None)],
            )
            .await
            .expect("import should succeed");

        assert_eq!(outcome.imported_threads, 1);
        assert_eq!(outcome.skipped_threads, 1);
        let threads = storage
            .list_threads(&outcome.project.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].provider, "codex");
    }
    #[tokio::test]
    async fn existing_project_without_main_workspace_gets_one_for_imported_threads() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let existing = storage
            .create_project("Existing", &root, "main")
            .await
            .expect("create project");
        let old_workspace = storage
            .list_workspaces(&existing.project_id)
            .await
            .expect("workspaces")
            .into_iter()
            .next()
            .expect("original workspace");
        storage
            .execute_write(&format!(
                "UPDATE proj_workspaces SET kind = 'worktree' WHERE workspace_id = '{}'",
                old_workspace.workspace_id
            ))
            .await
            .expect("demote original workspace");

        let outcome = storage
            .import_agent_history_project(
                "Existing",
                &root,
                "main",
                &[session("claude", "session-1", "First", None)],
            )
            .await
            .expect("import should succeed");
        assert_eq!(outcome.project.project_id, existing.project_id);

        let workspaces = storage
            .list_workspaces(&existing.project_id)
            .await
            .expect("workspaces");
        assert_eq!(workspaces.len(), 2);
        let main = workspaces
            .iter()
            .find(|workspace| workspace.kind == WorkspaceKind::Main)
            .expect("new main workspace");
        assert_ne!(main.workspace_id, old_workspace.workspace_id);
        assert_eq!(main.worktree_path, root);
        assert!(workspaces.iter().any(|workspace| {
            workspace.workspace_id == old_workspace.workspace_id
                && workspace.kind == WorkspaceKind::Worktree
        }));
        let threads = storage
            .list_threads(&existing.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].workspace_id, main.workspace_id);
    }

    fn tool_session(source: &str, session_id: &str, model: Option<&str>) -> AgentHistorySession {
        let mut session = session(source, session_id, "Tool thread", model);
        session.turns[0].tools.push(AgentHistoryTool {
            name: "Bash".to_owned(),
            input: Some("ls -la".to_owned()),
            output: Some("total 0".to_owned()),
        });
        session
    }

    #[tokio::test]
    async fn session_import_creates_project_thread_and_tool_evidence() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let imported = tool_session("claude", "session-1", Some("claude-sonnet"));

        let outcome = storage
            .import_agent_history_session(&imported, &root, Some("dev"), None)
            .await
            .expect("import should succeed");

        assert!(outcome.created_thread);
        assert_eq!(outcome.added_turns, 2);
        assert_eq!(outcome.total_turns, 2);
        assert_eq!(outcome.project.name, "repo");
        assert_eq!(outcome.project.root_path, root);
        assert_eq!(outcome.project.default_branch, "dev");

        let workspaces = storage
            .list_workspaces(&outcome.project.project_id)
            .await
            .expect("workspaces");
        assert_eq!(workspaces.len(), 1);
        assert_eq!(workspaces[0].kind, WorkspaceKind::Main);
        assert_eq!(workspaces[0].branch_name, "dev");

        let threads = storage
            .list_threads(&outcome.project.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        let thread = &threads[0];
        assert_eq!(thread.thread_id, outcome.thread_id);
        assert_eq!(thread.provider, "claude");
        assert_eq!(thread.provider_session_id.as_deref(), Some("session-1"));
        assert_eq!(thread.model, "claude-sonnet");
        assert_eq!(thread.title, "Tool thread");
        assert_eq!(thread.status, braid_protocol::domain::ThreadStatus::Idle);
        assert_eq!(
            thread.permission_mode,
            braid_protocol::domain::PermissionMode::Supervised
        );
        assert_eq!(
            thread.interaction_mode,
            braid_protocol::domain::InteractionMode::Normal
        );
        assert_eq!(thread.updated_at, 5_000);
        assert_eq!(thread.workspace_id, workspaces[0].workspace_id);

        let turns = storage.list_turns(&outcome.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[0].status,
            braid_protocol::domain::TurnStatus::Completed
        );
        assert_eq!(turns[0].tool_calls.len(), 1);
        let call = &turns[0].tool_calls[0];
        assert_eq!(call.tool_call_id, format!("{}:hist:0:0", outcome.thread_id));
        assert_eq!(call.name, "Bash");
        assert_eq!(call.status, ToolCallStatus::Completed);
        assert_eq!(call.title.as_deref(), Some("Bash"));
        assert_eq!(call.input.as_deref(), Some("ls -la"));
        assert_eq!(call.output_preview.as_deref(), Some("total 0"));
        assert_eq!(call.started_at, Some(1_000));
        assert_eq!(call.finished_at, Some(1_500));
        assert!(turns[1].tool_calls.is_empty());
    }

    #[tokio::test]
    async fn session_reimport_is_idempotent() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let imported = tool_session("claude", "session-1", None);

        let first = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("first import");
        assert!(first.created_thread);
        assert_eq!(first.added_turns, 2);

        let second = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("second import");
        assert!(!second.created_thread);
        assert_eq!(second.added_turns, 0);
        assert_eq!(second.total_turns, 2);
        assert_eq!(second.thread_id, first.thread_id);
        assert_eq!(second.project.project_id, first.project.project_id);

        let threads = storage
            .list_threads(&first.project.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        let turns = storage.list_turns(&first.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);

        let mut empty = imported.clone();
        empty.turns.clear();
        let error = storage
            .import_agent_history_session(&empty, &root, None, None)
            .await
            .expect_err("empty session must be rejected");
        assert!(matches!(
            &error,
            CoreError::InvalidInput(message)
                if message == "transcriptEmpty: session has no turns"
        ));
    }

    #[tokio::test]
    async fn session_backfill_appends_only_new_turns() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let imported = tool_session("claude", "session-1", Some("claude-sonnet"));

        let first = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("first import");
        let original_turns = storage
            .list_turns(&first.thread_id)
            .await
            .expect("original turns");

        let mut updated = imported.clone();
        updated.updated_at = 9_000;
        updated.turns.push(AgentHistoryTurn {
            user_text: "third".to_owned(),
            assistant_text: Some("answer".to_owned()),
            created_at: 3_000,
            finished_at: Some(3_500),
            tools: Vec::new(),
        });

        let second = storage
            .import_agent_history_session(&updated, &root, None, None)
            .await
            .expect("backfill");
        assert!(!second.created_thread);
        assert_eq!(second.added_turns, 1);
        assert_eq!(second.total_turns, 3);

        let turns = storage.list_turns(&first.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].turn_id, original_turns[0].turn_id);
        assert_eq!(turns[1].turn_id, original_turns[1].turn_id);
        assert_eq!(turns[2].ordinal, 3);
        assert_eq!(turns[2].user_message.text, "third");
        assert_eq!(turns[2].assistant_message.as_deref(), Some("answer"));
        assert_eq!(turns[2].created_at, 3_000);

        let threads = storage
            .list_threads(&first.project.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].updated_at, 9_000);
    }

    #[tokio::test]
    async fn session_backfill_matches_existing_turn_by_content_when_timestamp_differs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let imported = session("claude", "session-1", "Native", Some("claude-sonnet"));

        let first = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("first import");

        let mut altered = imported.clone();
        altered.turns[0].created_at = 9_000;
        altered.turns[0].finished_at = Some(9_500);

        let second = storage
            .import_agent_history_session(&altered, &root, None, None)
            .await
            .expect("backfill");
        assert!(!second.created_thread);
        assert_eq!(second.added_turns, 0);
        assert_eq!(second.total_turns, 2);
        let turns = storage.list_turns(&first.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
    }

    #[tokio::test]
    async fn session_import_rejects_session_held_by_another_project() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let root_a_path = dir.path().join("repo-a");
        let root_b_path = dir.path().join("repo-b");
        std::fs::create_dir_all(&root_a_path).expect("project root a");
        std::fs::create_dir_all(&root_b_path).expect("project root b");
        let root_a = root_a_path.to_string_lossy().to_string();
        let root_b = root_b_path.to_string_lossy().to_string();
        let imported = session("claude", "session-1", "Held", None);

        let first = storage
            .import_agent_history_session(&imported, &root_a, None, None)
            .await
            .expect("import in project a");
        let project_b = storage
            .create_project("B", &root_b, "main")
            .await
            .expect("create project b");

        let error = storage
            .import_agent_history_session(&imported, &root_b, None, None)
            .await
            .expect_err("conflict must be rejected");
        assert!(matches!(
            &error,
            CoreError::InvalidInput(message) if message.contains("agent_session_conflict")
        ));

        let threads_a = storage
            .list_threads(&first.project.project_id)
            .await
            .expect("threads a");
        assert_eq!(threads_a.len(), 1);
        let threads_b = storage
            .list_threads(&project_b.project_id)
            .await
            .expect("threads b");
        assert!(threads_b.is_empty());
    }

    #[tokio::test]
    async fn session_import_uses_default_model_fallback() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();

        let default_session = session("claude", "session-default", "Default", None);
        let first = storage
            .import_agent_history_session(&default_session, &root, None, Some("claude-default"))
            .await
            .expect("default model import");
        let threads = storage
            .list_threads(&first.project.project_id)
            .await
            .expect("threads");
        let default_thread = threads
            .iter()
            .find(|thread| thread.thread_id == first.thread_id)
            .expect("default thread");
        assert_eq!(default_thread.model, "claude-default");

        let explicit_session = session("claude", "session-real", "Real", Some("claude-real"));
        let second = storage
            .import_agent_history_session(&explicit_session, &root, None, Some("claude-default"))
            .await
            .expect("explicit model import");
        let threads = storage
            .list_threads(&first.project.project_id)
            .await
            .expect("threads");
        let real_thread = threads
            .iter()
            .find(|thread| thread.thread_id == second.thread_id)
            .expect("real thread");
        assert_eq!(real_thread.model, "claude-real");
    }

    #[tokio::test]
    async fn session_backfill_enriches_pending_turn_with_assistant_answer() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let imported = session("claude", "session-1", "Pending", Some("claude-sonnet"));

        let first = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("first import");
        let original_turns = storage
            .list_turns(&first.thread_id)
            .await
            .expect("original turns");

        let mut answered = imported.clone();
        answered.turns[1].assistant_text = Some("answered".to_owned());
        answered.turns[1].finished_at = Some(2_500);

        let second = storage
            .import_agent_history_session(&answered, &root, None, None)
            .await
            .expect("backfill");
        assert!(!second.created_thread);
        assert_eq!(second.added_turns, 0);
        assert_eq!(second.total_turns, 2);

        let turns = storage.list_turns(&first.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].turn_id, original_turns[1].turn_id);
        assert_eq!(turns[1].ordinal, 2);
        assert_eq!(turns[1].assistant_message.as_deref(), Some("answered"));
        assert_eq!(turns[1].finished_at, Some(2_500));
    }

    #[tokio::test]
    async fn session_backfill_matches_assistant_text_across_whitespace_newlines() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let mut imported = session("claude", "session-ws", "Whitespace", Some("claude-sonnet"));
        imported.turns[0].assistant_text = Some("first line\n\nsecond line".to_owned());

        let first = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("first import");

        let mut native = imported.clone();
        native.turns[0].assistant_text = Some("first line\nsecond line".to_owned());

        let second = storage
            .import_agent_history_session(&native, &root, None, None)
            .await
            .expect("backfill");
        assert!(!second.created_thread);
        assert_eq!(second.added_turns, 0);
        assert_eq!(second.total_turns, 2);

        let turns = storage.list_turns(&first.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[0].assistant_message.as_deref(),
            Some("first line\n\nsecond line")
        );
    }

    #[tokio::test]
    async fn session_backfill_enriches_tool_evidence_on_existing_turn() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let imported = session("claude", "session-tools", "Tools", Some("claude-sonnet"));

        let first = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("first import");
        let original_turns = storage
            .list_turns(&first.thread_id)
            .await
            .expect("original turns");

        let mut enriched = imported.clone();
        enriched.turns[0].tools.push(AgentHistoryTool {
            name: "Bash".to_owned(),
            input: Some("ls".to_owned()),
            output: Some("ok".to_owned()),
        });

        let second = storage
            .import_agent_history_session(&enriched, &root, None, None)
            .await
            .expect("backfill");
        assert!(!second.created_thread);
        assert_eq!(second.added_turns, 0);
        assert_eq!(second.total_turns, 2);

        let turns = storage.list_turns(&first.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].turn_id, original_turns[0].turn_id);
        assert_eq!(turns[0].tool_calls.len(), 1);
        assert_eq!(turns[0].tool_calls[0].name, "Bash");
    }

    #[tokio::test]
    async fn session_backfill_updates_thread_metadata_without_new_turns() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let root = project_root.to_string_lossy().to_string();
        let imported = session("claude", "session-meta", "Meta", None);

        let first = storage
            .import_agent_history_session(&imported, &root, None, None)
            .await
            .expect("first import");

        let mut refreshed = imported.clone();
        refreshed.updated_at = 9_000;
        refreshed.model = Some("claude-sonnet".to_owned());

        let second = storage
            .import_agent_history_session(&refreshed, &root, None, None)
            .await
            .expect("backfill");
        assert!(!second.created_thread);
        assert_eq!(second.added_turns, 0);
        assert_eq!(second.total_turns, 2);

        let threads = storage
            .list_threads(&first.project.project_id)
            .await
            .expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].model, "claude-sonnet");
        assert_eq!(threads[0].updated_at, 9_000);

        let turns = storage.list_turns(&first.thread_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
    }
}
