use super::*;

impl Actor {
    /// Snapshot a thread the way a subscription must observe it.
    ///
    /// The receiver attaches before the watermark, hot state and pending approvals are read, and the
    /// pending Quick Action approvals are narrowed to the thread's own workspace so a subscriber can
    /// never act on another checkout's request.
    pub(super) async fn subscribe_thread_result(
        &self,
        thread_id: &str,
        last_seq: i64,
    ) -> Result<ThreadSubscribeResult, CoreError> {
        let thread = self
            .storage
            .get_thread(thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let subscription = self
            .bus
            .open_subscription(&self.storage, thread_id, last_seq)
            .await?;
        let turns = self.storage.list_turns(thread_id).await?;
        let queued_turns = self.storage.list_queued_turns(thread_id).await?;
        let mut action_approvals = Vec::new();
        for record in self
            .storage
            .list_pending_action_approvals(&thread.workspace_id)
            .await?
        {
            action_approvals.push(action_approval_to_wire(&record)?);
        }
        let attachments = self
            .storage
            .list_attachments(thread_id)
            .await?
            .iter()
            .map(|record| crate::storage::attachment_to_wire(record, thread_id))
            .collect();
        let subagents = self.storage.list_subagent_summaries(thread_id).await?;
        let activities = self.storage.list_thread_activities(thread_id).await?;
        let background_tasks = self
            .storage
            .list_background_tasks_by_thread(thread_id)
            .await?;
        let replay_truncated = subscription.replay_truncated;
        let mut approvals = subscription.approvals;
        for approval in self.storage.list_pending_approvals(thread_id).await? {
            if !approvals
                .iter()
                .any(|known| known.approval_id == approval.approval_id)
            {
                approvals.push(approval);
            }
        }
        Ok(ThreadSubscribeResult {
            thread,
            turns,
            queued_turns,
            approvals,
            committed_seq: subscription.committed_seq,
            hot: subscription.hot,
            action_approvals,
            attachments,
            subagents,
            activities,
            background_tasks,
            replay_truncated,
        })
    }
    /// Read one run and the items a client is missing, keyed by the run's monotonic cursor.
    pub(super) async fn subagent_history_result(
        &self,
        thread_id: &str,
        subagent_id: &str,
        after_sequence: Option<i64>,
    ) -> Result<SubagentHistoryResult, CoreError> {
        let run = self
            .storage
            .get_subagent(subagent_id)
            .await?
            .filter(|run| run.thread_id == thread_id)
            .ok_or(CoreError::NotFound)?;
        let items = self
            .storage
            .list_subagent_items(subagent_id, after_sequence)
            .await?;
        Ok(SubagentHistoryResult { run, items })
    }
    /// Load a run that a child control may act on: it must belong to the thread, still be running
    /// and have a live parent turn this host supervises.
    pub(super) async fn live_subagent_run(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<(SubagentRun, String), CoreError> {
        let run = self
            .storage
            .get_subagent(subagent_id)
            .await?
            .filter(|run| run.thread_id == thread_id)
            .ok_or(CoreError::NotFound)?;
        let turn_id = run
            .parent_turn_id
            .clone()
            .filter(|turn_id| self.supervisor.is_active(turn_id));
        match turn_id {
            Some(turn_id) if !subagents::run_is_terminal(run.status) => Ok((run, turn_id)),
            _ => Err(CoreError::InvalidState(format!(
                "subagent run `{subagent_id}` is no longer actionable"
            ))),
        }
    }
    /// Forward one steer prompt and answer with the run's current projection.
    pub(super) async fn subagent_steer_result(
        &self,
        thread_id: &str,
        subagent_id: &str,
        text: &str,
    ) -> Result<SubagentRun, CoreError> {
        let (run, turn_id) = self.live_subagent_run(thread_id, subagent_id).await?;
        if !run.capabilities.steer {
            return Err(CoreError::InvalidState(format!(
                "subagent steer is unsupported for run `{subagent_id}`"
            )));
        }
        self.supervisor
            .steer_subagent(&turn_id, subagent_id, text)
            .await?;
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let _ = self
                .agent_subagent_item(
                    thread_id,
                    subagent_id,
                    braid_protocol::SubagentItemKind::User,
                    trimmed.to_owned(),
                    None,
                    crate::now_ms(),
                )
                .await;
        }
        self.storage
            .get_subagent(subagent_id)
            .await?
            .ok_or(CoreError::NotFound)
    }
    /// Cancel one child run and answer with its current projection.
    pub(super) async fn subagent_cancel_result(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<SubagentRun, CoreError> {
        let (run, turn_id) = self.live_subagent_run(thread_id, subagent_id).await?;
        if !run.capabilities.cancel {
            return Err(CoreError::InvalidState(format!(
                "subagent cancel is unsupported for run `{subagent_id}`"
            )));
        }
        self.supervisor
            .cancel_subagent(&turn_id, subagent_id)
            .await?;
        self.storage
            .get_subagent(subagent_id)
            .await?
            .ok_or(CoreError::NotFound)
    }
}
