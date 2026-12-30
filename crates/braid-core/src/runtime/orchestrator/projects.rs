use super::*;

impl Actor {
    /// Snapshot the provider sessions of a project that is about to be deleted.
    ///
    /// The transaction decides whether the delete is accepted; an accepted delete dispatches the
    /// returned closes detached so a slow provider never blocks the actor.
    pub(super) async fn prepare_project_session_closes(
        &self,
        project_id: &str,
    ) -> Vec<(String, String)> {
        let rows = sqlx::query(
            "SELECT provider, provider_session_id FROM proj_threads WHERE project_id = ? \
             ORDER BY thread_id",
        )
        .bind(project_id)
        .fetch_all(self.storage.read_pool())
        .await;
        let Ok(rows) = rows else {
            return Vec::new();
        };
        let mut sessions = Vec::new();
        for row in rows {
            let Ok(provider) = row.try_get::<String, _>("provider") else {
                continue;
            };
            let Ok(Some(session_id)) = row.try_get::<Option<String>, _>("provider_session_id")
            else {
                continue;
            };
            sessions.push((provider, session_id));
        }
        sessions
    }
    /// Remove a project and every row that belongs to it, committing one deletion summary event.
    ///
    /// The hidden scratch project, a project with an active turn and a project whose workspace has a
    /// running terminal session are rejected with no mutation. On success the pending Quick Action
    /// approvals are cancelled in the same transaction, child rows are removed before their
    /// parents, and the project deletion is published with the cancellation summaries. Provider
    /// sessions and on-disk state were already handled outside the transaction. The committed
    /// `project_deleted` event is anchored on the project's most recently updated thread stream and
    /// falls back to the project id as the stream when the project has no threads, so a project
    /// without threads still publishes a summary event that global subscribers select by kind.
    pub(super) async fn plan_project_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let hidden =
            sqlx::query_scalar::<_, i64>("SELECT hidden FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?;
        let Some(hidden) = hidden else {
            return Ok(Outcome::rejected_with(
                project_id,
                ErrorCode::NotFound,
                format!("project `{project_id}` does not exist"),
            ));
        };
        if hidden != 0 {
            return Ok(Outcome::rejected_with(
                project_id,
                ErrorCode::InvalidState,
                "the hidden project cannot be deleted",
            ));
        }
        if project_has_active_turns(transaction, project_id).await? {
            return Ok(Outcome::rejected_with(
                project_id,
                ErrorCode::InvalidState,
                "a project with an active turn cannot be deleted",
            ));
        }
        let workspace_ids = sqlx::query_scalar::<_, String>(
            "SELECT workspace_id FROM proj_workspaces WHERE project_id = ? \
             ORDER BY created_at, workspace_id",
        )
        .bind(project_id)
        .fetch_all(&mut **transaction)
        .await?;
        for workspace_id in &workspace_ids {
            match self.ports.quick_action.has_running_pty(workspace_id).await {
                Ok(true) => {
                    return Ok(Outcome::rejected_with(
                        project_id,
                        ErrorCode::InvalidState,
                        "a project with a running terminal session cannot be deleted",
                    ));
                }
                Ok(false) => {}
                Err(error) => {
                    return Ok(Outcome::rejected_with(
                        project_id,
                        error.code,
                        error.message,
                    ));
                }
            }
        }

        let mut cancelled = Vec::new();
        for workspace_id in &workspace_ids {
            let sql = format!(
                "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
                 WHERE workspace_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .bind(workspace_id)
                .fetch_all(&mut **transaction)
                .await?;
            for row in &rows {
                let mut approval = action_approval_from_row(row)?;
                sqlx::query(
                    "UPDATE proj_action_approvals SET status = 'cancelled', resolved_at = ? \
                     WHERE approval_id = ? AND status = 'pending'",
                )
                .bind(now)
                .bind(&approval.approval_id)
                .execute(&mut **transaction)
                .await?;
                approval.status = braid_protocol::domain::ActionApprovalStatus::Cancelled;
                approval.resolved_at = Some(now);
                cancelled.push((
                    approval.workspace_id.clone(),
                    action_approval_to_wire(&approval)?,
                ));
            }
        }

        let stream_thread_id = sqlx::query_scalar::<_, String>(
            "SELECT thread_id FROM proj_threads WHERE project_id = ? \
             ORDER BY updated_at DESC, thread_id LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(&mut **transaction)
        .await?;
        let deleted_thread_ids = sqlx::query_scalar::<_, String>(
            "SELECT thread_id FROM proj_threads WHERE project_id = ? ORDER BY thread_id",
        )
        .bind(project_id)
        .fetch_all(&mut **transaction)
        .await?;

        for statement in [
            "DELETE FROM proj_approvals WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM checkpoints WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_pull_requests WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM attachments WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_turns WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_action_approvals WHERE project_id = ?",
            "DELETE FROM proj_threads WHERE project_id = ?",
            "DELETE FROM proj_workspaces WHERE project_id = ?",
            "DELETE FROM proj_projects WHERE project_id = ?",
        ] {
            sqlx::query(statement)
                .bind(project_id)
                .execute(&mut **transaction)
                .await?;
        }
        for thread_id in &deleted_thread_ids {
            remove_thread_session_documents(self.storage.data_dir(), thread_id).await;
        }

        let mut outcome =
            Outcome::accepted(stream_thread_id.unwrap_or_else(|| project_id.to_owned()));
        outcome.events.push((
            "project_deleted",
            ServerEvent::ProjectDeleted {
                project_id: project_id.to_owned(),
            },
        ));
        for (workspace_id, approval) in cancelled {
            outcome.events.push((
                "action_approval_resolved",
                ServerEvent::ActionApprovalResolved {
                    approval,
                    workspace_id,
                    pty_session_id: None,
                },
            ));
        }
        outcome.data = json!({ "project_id": project_id });
        Ok(outcome)
    }
}
