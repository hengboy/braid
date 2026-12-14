//! Memory-bounded accumulation of one running turn.
//!
//! A turn streams an unbounded amount of text and tool output, but the host must never let one
//! turn exhaust its memory. This buffer keeps the newest state in memory, spills oversized tool
//! output and overflowing text to the content-addressed blob store, and exposes a snapshot that a
//! reconnecting client merges with committed events to recover without a gap.

use braid_protocol::domain::{
    Approval, ServerEvent, ToolCallMetadata, ToolCallProgress, ToolCallStatus, TurnItem,
    TurnItemKind,
};
use braid_protocol::rpc::TurnHotSnapshot;
use serde_json::Value;

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::runtime::tool_activity::classify;

/// Bytes of head and tail kept from a spilled tool output.
const TOOL_PREVIEW_EDGE_BYTES: usize = 4096;

/// Memory and checkpoint budgets of an [`ActiveTurnBuffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotBufferLimits {
    /// Hard cap on the bytes one buffer may keep in memory.
    pub max_bytes: usize,
    /// Output size above which a single tool call spills to the blob store.
    pub tool_blob_threshold: usize,
    /// Newest text bytes retained in memory once the buffer overflows.
    pub trailing_window_bytes: usize,
    /// Minimum spacing between lightweight checkpoints.
    pub checkpoint_interval_ms: i64,
}

impl Default for HotBufferLimits {
    fn default() -> Self {
        Self {
            max_bytes: 4 * 1024 * 1024,
            tool_blob_threshold: 256 * 1024,
            trailing_window_bytes: 64 * 1024,
            checkpoint_interval_ms: 5_000,
        }
    }
}

/// The in-flight state of one turn.
///
/// Every field is private because the buffer maintains one invariant across them: the estimated
/// footprint never exceeds [`HotBufferLimits::max_bytes`], so a caller cannot append text that the
/// buffer has not accounted for. Tools keep the order they started in so a snapshot and the
/// persisted turn preserve chronological history.
pub struct ActiveTurnBuffer {
    thread_id: String,
    turn_id: String,
    base_seq: i64,
    delta_seq: u64,
    text: String,
    reasoning: String,
    active_tools: Vec<ToolCallProgress>,
    items: Vec<TurnItem>,
    next_item_ordinal: i64,
    approx_bytes: usize,
    overflow_blob_sha256: Option<String>,
    reasoning_blob_sha256: Option<String>,
    overflow_truncated: bool,
    checkpoint_pending: bool,
    /// Creation time the minimum checkpoint spacing is measured from.
    last_checkpoint_ms: i64,
    blob_store: BlobStore,
    limits: HotBufferLimits,
}

impl ActiveTurnBuffer {
    /// Create a buffer for one turn.
    ///
    /// `base_seq` is the committed sequence the turn starts from, so a snapshot taken later can be
    /// matched against the event log without replaying older frames. The checkpoint interval is
    /// measured from creation, so a turn that starts streaming is not checkpointed immediately.
    pub fn new(
        thread_id: impl Into<String>,
        turn_id: impl Into<String>,
        base_seq: i64,
        blob_store: BlobStore,
        limits: HotBufferLimits,
    ) -> Self {
        Self {
            thread_id: thread_id.into(),
            turn_id: turn_id.into(),
            base_seq,
            delta_seq: 0,
            text: String::new(),
            reasoning: String::new(),
            active_tools: Vec::new(),
            items: Vec::new(),
            next_item_ordinal: 0,
            approx_bytes: 0,
            overflow_blob_sha256: None,
            reasoning_blob_sha256: None,
            overflow_truncated: false,
            checkpoint_pending: false,
            last_checkpoint_ms: crate::now_ms(),
            blob_store,
            limits,
        }
    }

    /// Thread this buffer belongs to.
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// Turn this buffer belongs to.
    pub fn turn_id(&self) -> &str {
        &self.turn_id
    }

    /// Committed sequence the turn started from.
    pub fn base_seq(&self) -> i64 {
        self.base_seq
    }

    /// Monotonic transient sequence of this turn.
    pub fn delta_seq(&self) -> u64 {
        self.delta_seq
    }

    /// Approximate bytes currently buffered.
    pub fn approx_bytes(&self) -> usize {
        self.approx_bytes
    }

    /// Assistant text still held in memory.
    ///
    /// Once a turn overflows this is only the trailing window; the older prefix is addressable
    /// through [`Self::overflow_blob_sha256`].
    pub fn assistant_text(&self) -> &str {
        &self.text
    }

    /// Reasoning text still held in memory.
    pub fn reasoning_text(&self) -> &str {
        &self.reasoning
    }

    /// Digest addressing the spilled assistant prefix, present only after an overflow.
    pub fn overflow_blob_sha256(&self) -> Option<&str> {
        self.overflow_blob_sha256.as_deref()
    }

    /// Tool calls known to this turn, in the order they started.
    pub fn tool_calls(&self) -> Vec<ToolCallProgress> {
        self.active_tools.clone()
    }

    /// Ordered timeline items accumulated for this turn.
    pub fn items(&self) -> Vec<TurnItem> {
        self.items.clone()
    }

    /// Append an assistant text delta and return the event describing it.
    pub async fn push_text(&mut self, text: &str) -> Result<ServerEvent, CoreError> {
        self.push_text_segment(text, None, crate::now_ms()).await
    }

    /// Append an assistant text delta associated with an optional provider segment boundary.
    pub async fn push_text_segment(
        &mut self,
        text: &str,
        segment_id: Option<&str>,
        now: i64,
    ) -> Result<ServerEvent, CoreError> {
        self.delta_seq = self.delta_seq.saturating_add(1);
        let delta_seq = self.delta_seq;
        let started_new = self.append_text_item(TurnItemKind::AssistantText, text, segment_id, now);
        if started_new
            && !self.text.is_empty()
            && !self.text.ends_with('\n')
            && !text.starts_with('\n')
        {
            self.text.push_str("\n\n");
        }
        self.text.push_str(text);
        self.ensure_under_cap().await?;
        Ok(ServerEvent::TextDelta {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            delta_seq,
            text: text.to_owned(),
            segment_id: segment_id.map(str::to_owned),
        })
    }

    /// Append a reasoning delta and return the event describing it.
    pub async fn push_reasoning(&mut self, text: &str) -> Result<ServerEvent, CoreError> {
        self.push_reasoning_segment(text, None, crate::now_ms())
            .await
    }

    /// Append a reasoning delta associated with an optional provider segment boundary.
    pub async fn push_reasoning_segment(
        &mut self,
        text: &str,
        segment_id: Option<&str>,
        now: i64,
    ) -> Result<ServerEvent, CoreError> {
        self.delta_seq = self.delta_seq.saturating_add(1);
        let delta_seq = self.delta_seq;
        let started_new = self.append_text_item(TurnItemKind::Reasoning, text, segment_id, now);
        if started_new
            && !self.reasoning.is_empty()
            && !self.reasoning.ends_with('\n')
            && !text.starts_with('\n')
        {
            self.reasoning.push_str("\n\n");
        }
        self.reasoning.push_str(text);
        self.ensure_under_cap().await?;
        Ok(ServerEvent::ReasoningDelta {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            delta_seq,
            text: text.to_owned(),
            segment_id: segment_id.map(str::to_owned),
        })
    }

    /// Record a pending user-input question at its true timeline position.
    pub fn record_user_question_requested(&mut self, approval: &Approval, now: i64) {
        if self
            .items
            .iter()
            .any(|item| item.approval_id.as_deref() == Some(approval.approval_id.as_str()))
        {
            return;
        }
        let ordinal = self.next_item_ordinal;
        self.next_item_ordinal += 1;
        self.items.push(TurnItem {
            item_id: format!("{}:item:{ordinal}", self.turn_id),
            ordinal,
            kind: TurnItemKind::UserQuestion,
            segment_id: None,
            text: None,
            tool_call_id: None,
            approval_id: Some(approval.approval_id.clone()),
            subagent_id: None,
            payload: Some(serde_json::json!({
                "status": "pending",
                "request": approval.request.payload,
            })),
            created_at: now,
            finished_at: None,
        });
    }

    /// Update an existing user-input question item (or append one) once the reader submits answers.
    pub fn record_user_question_resolved(&mut self, approval_id: &str, payload: Value, now: i64) {
        if let Some(existing) = self
            .items
            .iter_mut()
            .find(|item| item.approval_id.as_deref() == Some(approval_id))
        {
            existing.payload = Some(payload);
            existing.finished_at = Some(now);
            return;
        }
        let ordinal = self.next_item_ordinal;
        self.next_item_ordinal += 1;
        self.items.push(TurnItem {
            item_id: format!("{}:item:{ordinal}", self.turn_id),
            ordinal,
            kind: TurnItemKind::UserQuestion,
            segment_id: None,
            text: None,
            tool_call_id: None,
            approval_id: Some(approval_id.to_owned()),
            subagent_id: None,
            payload: Some(payload),
            created_at: now,
            finished_at: Some(now),
        });
    }

    /// Record a delegated subagent launch at its true timeline position.
    pub fn record_subagent_started(&mut self, subagent_id: &str, now: i64) {
        if self
            .items
            .iter()
            .any(|item| item.subagent_id.as_deref() == Some(subagent_id))
        {
            return;
        }
        let ordinal = self.next_item_ordinal;
        self.next_item_ordinal += 1;
        self.items.push(TurnItem {
            item_id: format!("{}:item:{ordinal}", self.turn_id),
            ordinal,
            kind: TurnItemKind::Subagent,
            segment_id: None,
            text: None,
            tool_call_id: None,
            approval_id: None,
            subagent_id: Some(subagent_id.to_owned()),
            payload: None,
            created_at: now,
            finished_at: None,
        });
    }

    fn append_text_item(
        &mut self,
        kind: TurnItemKind,
        text: &str,
        segment_id: Option<&str>,
        now: i64,
    ) -> bool {
        if let Some(last) = self.items.last_mut()
            && last.kind == kind
            && (segment_id.is_none() || last.segment_id.as_deref() == segment_id)
        {
            last.text.get_or_insert_with(String::new).push_str(text);
            last.finished_at = Some(now);
            return false;
        }
        let ordinal = self.next_item_ordinal;
        self.next_item_ordinal += 1;
        self.items.push(TurnItem {
            item_id: format!("{}:item:{ordinal}", self.turn_id),
            ordinal,
            kind,
            segment_id: segment_id.map(str::to_owned),
            text: Some(text.to_owned()),
            tool_call_id: None,
            approval_id: None,
            subagent_id: None,
            payload: None,
            created_at: now,
            finished_at: Some(now),
        });
        true
    }

    /// Record that a tool call started.
    ///
    /// This name-only form classifies the call from its name alone; the orchestrator uses
    /// [`Self::tool_started_with_input`] to keep the provider's structured input.
    pub fn tool_started(&mut self, tool_call_id: &str, name: &str) {
        self.tool_started_with_input(tool_call_id, name, &Value::Null, crate::now_ms());
    }

    /// Record that a tool call started, with its provider input and start timestamp.
    ///
    /// The call is classified once here so the live snapshot and the persisted turn expose the
    /// same category, title and bounded input evidence.
    pub fn tool_started_with_input(
        &mut self,
        tool_call_id: &str,
        name: &str,
        input: &Value,
        started_at: i64,
    ) -> ToolCallProgress {
        let classified = classify(name, input);
        let progress = ToolCallProgress {
            tool_call_id: tool_call_id.to_owned(),
            name: name.to_owned(),
            status: ToolCallStatus::Running,
            output_preview: None,
            blob_sha256: None,
            category: Some(classified.category),
            title: classified.title,
            input: classified.display_input,
            input_truncated: classified.input_truncated,
            started_at: Some(started_at),
            finished_at: None,
            exit_code: None,
            metadata: classified.metadata,
        };
        match self
            .active_tools
            .iter_mut()
            .find(|existing| existing.tool_call_id == tool_call_id)
        {
            Some(existing) => *existing = progress.clone(),
            None => {
                self.active_tools.push(progress.clone());
                let ordinal = self.next_item_ordinal;
                self.next_item_ordinal += 1;
                self.items.push(TurnItem {
                    item_id: format!("{}:item:{ordinal}", self.turn_id),
                    ordinal,
                    kind: TurnItemKind::ToolCall,
                    segment_id: None,
                    text: None,
                    tool_call_id: Some(tool_call_id.to_owned()),
                    approval_id: None,
                    subagent_id: None,
                    payload: None,
                    created_at: started_at,
                    finished_at: None,
                });
            }
        }
        self.recompute();
        progress
    }

    /// Update the structured input of a tool call that had none when it started.
    ///
    /// The buffered row keeps its status, output, blob and timestamps; only the classified
    /// fields derived from the input are replaced. Returns `None` for an unknown call, an empty
    /// input or a call that already carries the same input.
    pub fn tool_input(&mut self, tool_call_id: &str, input: &Value) -> Option<ToolCallProgress> {
        if input.is_null() {
            return None;
        }
        let name = self.tool(tool_call_id)?.name.clone();
        let classified = classify(&name, input);
        let progress = self.tool_mut(tool_call_id)?;
        if progress.input.as_deref() == classified.display_input.as_deref()
            && progress.title == classified.title
        {
            return None;
        }
        progress.category = Some(classified.category);
        progress.title = classified.title;
        progress.input = classified.display_input;
        progress.input_truncated = classified.input_truncated;
        if classified.metadata.is_some() {
            progress.metadata = classified.metadata;
        }
        let progress = progress.clone();
        self.recompute();
        Some(progress)
    }

    /// Append tool output and return the resulting progress event.
    ///
    /// Output grows in memory only up to the blob threshold; past it the full output is stored by
    /// digest and the event carries a head/tail preview, so a client can render the tail while
    /// fetching the whole blob on demand. Once spilled, later chunks extend the stored blob itself
    /// so its digest always addresses the complete output. Returns `None` when the tool is unknown
    /// to the buffer.
    pub async fn push_tool_output(
        &mut self,
        tool_call_id: &str,
        chunk: &str,
    ) -> Result<Option<ServerEvent>, CoreError> {
        let (final_output, previous_blob, mut preview) = {
            let Some(existing) = self.tool_mut(tool_call_id) else {
                return Ok(None);
            };
            (
                !matches!(existing.status, ToolCallStatus::Running),
                existing.blob_sha256.clone(),
                existing.output_preview.take().unwrap_or_default(),
            )
        };
        preview.push_str(chunk);

        let threshold = self.limits.tool_blob_threshold;
        let spilled = match previous_blob {
            // The in-memory field is only a head/tail preview, so re-accumulating from it after a
            // spill would lose the middle and address an incomplete digest; append to the blob.
            Some(previous) => Some(
                self.append_to_chain(Some(previous), chunk.as_bytes())
                    .await?,
            ),
            None if preview.len() > threshold => {
                Some(self.blob_store.put(preview.as_bytes()).await?)
            }
            None => None,
        };
        let Some(progress) = self.tool_mut(tool_call_id) else {
            return Ok(None);
        };
        match spilled {
            Some(digest) => {
                progress.blob_sha256 = Some(digest);
                progress.output_preview =
                    Some(head_tail_preview(&preview, TOOL_PREVIEW_EDGE_BYTES));
            }
            None => progress.output_preview = Some(preview),
        }
        let progress = progress.clone();
        if final_output {
            self.checkpoint_pending = true;
        }
        self.ensure_under_cap().await?;
        Ok(Some(ServerEvent::ToolProgress {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            progress,
        }))
    }

    /// Feed a completion-only output for a tool the buffer has no output for.
    ///
    /// Some adapters report a tool's result only in its terminal frame. Routing that result through
    /// the normal accumulation path keeps the preview, and the spilled blob for a large result,
    /// reachable; output already delivered through deltas is never duplicated. Returns the progress
    /// event, or `None` when the tool already had output.
    pub async fn push_completion_output(
        &mut self,
        tool_call_id: &str,
        chunk: &str,
    ) -> Result<Option<ServerEvent>, CoreError> {
        let has_output = self.tool(tool_call_id).is_some_and(|progress| {
            progress.blob_sha256.is_some()
                || progress
                    .output_preview
                    .as_deref()
                    .is_some_and(|preview| !preview.is_empty())
        });
        if has_output {
            return Ok(None);
        }
        if self.tool(tool_call_id).is_none() {
            self.tool_started(tool_call_id, "");
        }
        self.push_tool_output(tool_call_id, chunk).await
    }

    /// Record that a tool call reached a terminal status.
    ///
    /// A terminal tool call advances durable progress, so it makes the next
    /// [`Self::checkpoint_if_due`] call report due even inside the minimum interval. This form
    /// leaves the finish time to the buffer; the orchestrator uses
    /// [`Self::tool_completed_with_evidence`] so the persisted turn and the live snapshot share
    /// the same timestamp.
    pub fn tool_completed(&mut self, tool_call_id: &str, status: ToolCallStatus) {
        self.tool_completed_with_evidence(tool_call_id, status, None, None, crate::now_ms());
    }

    /// Record a terminal tool status together with the evidence the provider supplied.
    pub fn tool_completed_with_evidence(
        &mut self,
        tool_call_id: &str,
        status: ToolCallStatus,
        exit_code: Option<i32>,
        metadata: Option<ToolCallMetadata>,
        finished_at: i64,
    ) {
        match self.tool_mut(tool_call_id) {
            Some(progress) => {
                progress.status = status;
                progress.finished_at = Some(finished_at);
                progress.exit_code = exit_code;
                if metadata.is_some() {
                    progress.metadata = metadata;
                }
            }
            None => {
                self.active_tools.push(ToolCallProgress {
                    tool_call_id: tool_call_id.to_owned(),
                    name: String::new(),
                    status,
                    output_preview: None,
                    blob_sha256: None,
                    category: None,
                    title: None,
                    input: None,
                    input_truncated: None,
                    started_at: None,
                    finished_at: Some(finished_at),
                    exit_code,
                    metadata,
                });
            }
        }
        self.checkpoint_pending = true;
        self.recompute();
    }

    /// Snapshot the buffer for a reconnecting client.
    pub fn snapshot(&self) -> TurnHotSnapshot {
        TurnHotSnapshot {
            turn_id: self.turn_id.clone(),
            delta_seq: self.delta_seq,
            base_seq: self.base_seq,
            text: self.text.clone(),
            reasoning: self.reasoning.clone(),
            active_tools: self.active_tools.clone(),
            items: (!self.items.is_empty()).then(|| self.items.clone()),
            approx_bytes: self.approx_bytes as u64,
            overflow_blob_sha256: self.overflow_blob_sha256.clone(),
            overflow_truncated: self.overflow_truncated,
        }
    }

    /// Emit a lightweight checkpoint when the configured interval has elapsed.
    ///
    /// A completed tool call (or the final output of one) advances durable progress, so it also
    /// makes the checkpoint due immediately; either trigger consumes the pending marker, after
    /// which the minimum spacing applies again.
    pub async fn checkpoint_if_due(
        &mut self,
        now_ms: i64,
    ) -> Result<Option<ServerEvent>, CoreError> {
        let interval_elapsed =
            now_ms.saturating_sub(self.last_checkpoint_ms) >= self.limits.checkpoint_interval_ms;
        if !self.checkpoint_pending && !interval_elapsed {
            return Ok(None);
        }
        self.checkpoint_pending = false;
        self.last_checkpoint_ms = now_ms;
        Ok(Some(ServerEvent::Checkpoint {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            checkpoint_id: format!("{}-{}", self.turn_id, self.delta_seq),
            progress_summary: Some(format!(
                "seq={} bytes={} tools={}",
                self.delta_seq,
                self.approx_bytes,
                self.active_tools.len()
            )),
        }))
    }

    /// Bring the buffer back under its memory cap.
    ///
    /// Text and reasoning are spilled oldest-first and only their newest trailing window stays in
    /// memory; tool previews are shed before any tool entry is dropped, and blob references are
    /// preserved throughout so the full content remains reachable. A spill appends only the part
    /// that is about to leave memory to the existing overflow blob, so the recorded digest always
    /// addresses the complete text written so far without duplicating the retained window. Once a
    /// stream has spilled, every later push trims it back to that window too.
    pub async fn ensure_under_cap(&mut self) -> Result<(), CoreError> {
        self.recompute();
        self.trim_overflowed_windows().await?;
        if self.approx_bytes <= self.limits.max_bytes {
            return Ok(());
        }

        self.spill_text().await?;
        if self.approx_bytes <= self.limits.max_bytes {
            return Ok(());
        }

        self.spill_reasoning().await?;
        if self.approx_bytes <= self.limits.max_bytes {
            return Ok(());
        }

        // A retained window larger than half the cap can leave both streams unspillable by the
        // prefix rule above while their sum still exceeds it; move the remnants out as well.
        self.spill_remaining_text().await?;
        if self.approx_bytes <= self.limits.max_bytes {
            return Ok(());
        }
        self.spill_remaining_reasoning().await?;
        if self.approx_bytes <= self.limits.max_bytes {
            return Ok(());
        }

        while self.approx_bytes > self.limits.max_bytes {
            let preview_owner = self.active_tools.iter().find_map(|progress| {
                progress
                    .output_preview
                    .as_deref()
                    .is_some_and(|preview| !preview.is_empty())
                    .then(|| progress.tool_call_id.clone())
            });
            if let Some(id) = preview_owner {
                if let Some(progress) = self.tool_mut(&id) {
                    progress.output_preview = None;
                }
                self.recompute();
                continue;
            }
            if self.active_tools.is_empty() {
                break;
            }
            self.active_tools.remove(0);
            self.recompute();
        }
        Ok(())
    }

    /// Keep a stream that already overflowed inside its trailing window on every later push.
    ///
    /// Letting a spilled stream grow back towards the cap would make the retained window depend on
    /// where a push happened to land; trimming eagerly keeps the newest bytes in memory and the
    /// older ones addressable through the blob digest.
    async fn trim_overflowed_windows(&mut self) -> Result<(), CoreError> {
        if self.overflow_blob_sha256.is_some() && self.text.len() > self.trailing_limit() {
            self.spill_text().await?;
        }
        if self.reasoning_blob_sha256.is_some() && self.reasoning.len() > self.trailing_limit() {
            self.spill_reasoning().await?;
        }
        Ok(())
    }

    /// Move the assistant text that does not fit in the trailing window into the overflow blob.
    async fn spill_text(&mut self) -> Result<(), CoreError> {
        let keep = self.trailing_limit();
        let Some(prefix) = take_spillable_prefix(&mut self.text, keep) else {
            return Ok(());
        };
        let digest = self
            .append_to_chain(self.overflow_blob_sha256.clone(), prefix.as_bytes())
            .await?;
        self.overflow_blob_sha256 = Some(digest);
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    /// Move the reasoning text that does not fit in the trailing window into its own blob chain.
    ///
    /// Reasoning keeps a separate chain from the answer text so the digest exposed in the snapshot
    /// always addresses the assistant's answer rather than a mixture of the two streams.
    async fn spill_reasoning(&mut self) -> Result<(), CoreError> {
        let keep = self.trailing_limit();
        let Some(prefix) = take_spillable_prefix(&mut self.reasoning, keep) else {
            return Ok(());
        };
        let digest = self
            .append_to_chain(self.reasoning_blob_sha256.clone(), prefix.as_bytes())
            .await?;
        self.reasoning_blob_sha256 = Some(digest);
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    /// Move every remaining assistant text byte into the overflow blob.
    async fn spill_remaining_text(&mut self) -> Result<(), CoreError> {
        if self.text.is_empty() {
            return Ok(());
        }
        let remaining = std::mem::take(&mut self.text);
        let digest = self
            .append_to_chain(self.overflow_blob_sha256.clone(), remaining.as_bytes())
            .await?;
        self.overflow_blob_sha256 = Some(digest);
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    /// Move every remaining reasoning byte into its own overflow blob chain.
    async fn spill_remaining_reasoning(&mut self) -> Result<(), CoreError> {
        if self.reasoning.is_empty() {
            return Ok(());
        }
        let remaining = std::mem::take(&mut self.reasoning);
        let digest = self
            .append_to_chain(self.reasoning_blob_sha256.clone(), remaining.as_bytes())
            .await?;
        self.reasoning_blob_sha256 = Some(digest);
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    /// Append `chunk` to the blob named by `previous` and return the new digest.
    async fn append_to_chain(
        &self,
        previous: Option<String>,
        chunk: &[u8],
    ) -> Result<String, CoreError> {
        let bytes = match previous {
            Some(digest) => {
                let mut combined = match self.blob_store.get(&digest).await {
                    Ok(bytes) => bytes,
                    // A missing predecessor only loses history that is no longer addressable;
                    // rewriting the reachable part is better than failing the turn.
                    Err(CoreError::NotFound) => Vec::new(),
                    Err(error) => return Err(error),
                };
                combined.extend_from_slice(chunk);
                combined
            }
            None => chunk.to_vec(),
        };
        self.blob_store.put(&bytes).await
    }

    fn trailing_limit(&self) -> usize {
        self.limits.trailing_window_bytes.min(self.limits.max_bytes)
    }

    fn recompute(&mut self) {
        let mut bytes = self.text.len() + self.reasoning.len();
        for progress in &self.active_tools {
            bytes += progress.tool_call_id.len() + progress.name.len();
            if let Some(preview) = &progress.output_preview {
                bytes += preview.len();
            }
            if let Some(digest) = &progress.blob_sha256 {
                bytes += digest.len();
            }
            if let Some(title) = &progress.title {
                bytes += title.len();
            }
            if let Some(input) = &progress.input {
                bytes += input.len();
            }
            if let Some(metadata) = &progress.metadata {
                bytes += metadata_bytes(metadata);
            }
        }
        self.approx_bytes = bytes;
    }

    fn tool(&self, tool_call_id: &str) -> Option<&ToolCallProgress> {
        self.active_tools
            .iter()
            .find(|progress| progress.tool_call_id == tool_call_id)
    }

    fn tool_mut(&mut self, tool_call_id: &str) -> Option<&mut ToolCallProgress> {
        self.active_tools
            .iter_mut()
            .find(|progress| progress.tool_call_id == tool_call_id)
    }
}

/// Estimated memory footprint of one tool's typed metadata.
fn metadata_bytes(metadata: &ToolCallMetadata) -> usize {
    let mut bytes = 0;
    for file in &metadata.files {
        bytes += file.path.len();
        if let Some(diff) = &file.diff {
            bytes += diff.len();
        }
    }
    if let Some(search) = &metadata.search {
        bytes += search.pattern.len();
        bytes += search.matches.iter().map(String::len).sum::<usize>();
    }
    if let Some(web) = &metadata.web {
        bytes += web.query.as_ref().map_or(0, String::len);
        bytes += web.url.as_ref().map_or(0, String::len);
        bytes += web.content.as_ref().map_or(0, String::len);
        for result in &web.results {
            bytes += result.title.len() + result.url.len();
            bytes += result.snippet.as_ref().map_or(0, String::len);
        }
    }
    for todo in &metadata.todos {
        bytes += todo.text.len();
    }
    if let Some(compaction) = &metadata.compaction {
        bytes += compaction.reason.as_ref().map_or(0, String::len);
    }
    if let Some(skill) = &metadata.skill {
        bytes += skill.name.len();
        bytes += skill.arguments.as_ref().map_or(0, String::len);
    }
    bytes
}

/// Split off the prefix of `value` that no longer fits in the retained `keep` bytes.
///
/// The returned prefix starts at a character boundary and the remainder stays in `value` with at
/// most `keep` bytes; a character straddling that boundary moves into the prefix instead of
/// leaving the window slightly oversized.
fn take_spillable_prefix(value: &mut String, keep: usize) -> Option<String> {
    if value.len() <= keep {
        return None;
    }
    let split = ceil_char_boundary(value, value.len() - keep);
    if split == 0 {
        return None;
    }
    let prefix = value[..split].to_owned();
    value.replace_range(..split, "");
    Some(prefix)
}

/// First and last `edge` bytes of `value`, joined by a truncation marker.
fn head_tail_preview(value: &str, edge: usize) -> String {
    if value.len() <= edge.saturating_mul(2) {
        return value.to_owned();
    }
    let head_end = floor_char_boundary(value, edge);
    let tail_start = ceil_char_boundary(value, value.len() - edge);
    format!("{}\n…\n{}", &value[..head_end], &value[tail_start..])
}

fn floor_char_boundary(value: &str, mut index: usize) -> usize {
    if index >= value.len() {
        return value.len();
    }
    while !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(value: &str, mut index: usize) -> usize {
    if index >= value.len() {
        return value.len();
    }
    while !value.is_char_boundary(index) {
        index += 1;
    }
    index
}
