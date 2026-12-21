//! Import of local coding-agent session histories as durable Braid threads and turns.
//!
//! One call inserts every non-duplicate session of a project inside a single write transaction,
//! reusing an already registered project whose canonical root matches. Imported threads keep the
//! originating provider session identifier so re-importing the same history is idempotent.

use std::path::PathBuf;

use braid_protocol::domain::{Project, UserMessage};
use sqlx::{AssertSqlSafe, Sqlite, Transaction};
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
                sqlx::query(
                    "INSERT INTO proj_turns \
                     (turn_id, thread_id, ordinal, status, queue_position, \
                      steer_when_ready_turn_id, provider, model, reasoning_effort, \
                      user_message_json, usage_json, error_code, error_message, created_at, \
                      started_at, finished_at, first_token_at, checkpoint_id, assistant_message, \
                      reasoning_summary, assistant_blob_sha256, tool_calls_json, items_json, \
                      rolled_back_at, rolled_back_by_checkpoint_id) \
                     VALUES (?, ?, ?, 'completed', NULL, NULL, ?, ?, NULL, ?, NULL, NULL, NULL, ?, \
                      ?, ?, ?, NULL, ?, NULL, NULL, '[]', '[]', NULL, NULL)",
                )
                .bind(Uuid::now_v7().to_string())
                .bind(&thread_id)
                .bind(ordinal)
                .bind(&session.source)
                .bind(&model)
                .bind(user_message_json)
                .bind(created_at)
                .bind(started_at)
                .bind(turn.finished_at)
                .bind(first_token_at)
                .bind(assistant_message)
                .execute(&mut *transaction)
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
                },
                AgentHistoryTurn {
                    user_text: "again".to_owned(),
                    assistant_text: None,
                    created_at: 2_000,
                    finished_at: None,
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
}
