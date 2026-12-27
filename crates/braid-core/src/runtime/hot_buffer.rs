//! Memory-bounded accumulation of one running turn.
//!
//! A turn streams an unbounded amount of text and tool output, but the host must never let one
//! turn exhaust its memory. This buffer keeps the newest state in memory, spills oversized tool
//! output and overflowing text to the content-addressed blob store, and exposes a snapshot that a
//! reconnecting client merges with committed events to recover without a gap.

use std::collections::HashMap;

use braid_protocol::domain::{
    Approval, ServerEvent, ToolCallMetadata, ToolCallProgress, ToolCallStatus, Turn, TurnItem,
    TurnItemKind,
};
use braid_protocol::rpc::TurnHotSnapshot;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::blob_store::{BlobAppender, BlobStore};
use crate::error::CoreError;
use crate::runtime::tool_activity::classify;
use crate::text::floor_char_boundary;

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

/// Which output a terminal turn seal represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalSealMode {
    /// The turn completed: append the retained tail so the blob addresses the full answer.
    Completed,
    /// The turn failed, was cancelled or lost credentials: seal only the spilled prefix.
    Prefix,
}

/// One sequential staging writer owned by its own task.
///
/// Callers only enqueue bytes while holding the hot-buffer lock, so appends never block a snapshot
/// or a cancel; the task creates the staging file on first use, folds bytes into the digest and
/// answers a seal request after flushing, syncing and renaming the blob.
struct AppendSink {
    tx: mpsc::UnboundedSender<AppendCommand>,
}

enum AppendCommand {
    Append(Vec<u8>),
    Seal(oneshot::Sender<Result<String, CoreError>>),
}

impl AppendSink {
    fn start(blob_store: BlobStore) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<AppendCommand>();
        tokio::spawn(async move {
            let mut appender: Option<BlobAppender> = None;
            let mut failure: Option<String> = None;
            while let Some(command) = rx.recv().await {
                match command {
                    AppendCommand::Append(bytes) => {
                        if failure.is_some() {
                            continue;
                        }
                        if appender.is_none() {
                            match blob_store.begin_append().await {
                                Ok(created) => appender = Some(created),
                                Err(error) => {
                                    failure = Some(error.to_string());
                                    continue;
                                }
                            }
                        }
                        if let Some(created) = appender.as_mut()
                            && let Err(error) = created.append(&bytes).await
                        {
                            failure = Some(error.to_string());
                            appender = None;
                        }
                    }
                    AppendCommand::Seal(reply) => {
                        let result = if let Some(message) = failure.take() {
                            Err(CoreError::Internal(format!(
                                "blob staging failed: {message}"
                            )))
                        } else if let Some(created) = appender.take() {
                            created.seal().await
                        } else {
                            Err(CoreError::Internal(
                                "blob staging had no data to seal".to_owned(),
                            ))
                        };
                        let _ = reply.send(result);
                        break;
                    }
                }
            }
        });
        Self { tx }
    }

    fn append(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let _ = self.tx.send(AppendCommand::Append(bytes.to_vec()));
    }

    fn into_seal(self) -> PendingBlobSeal {
        PendingBlobSeal { sink: self }
    }
}

/// A staging stream waiting for its seal result outside the hot-buffer lock.
pub struct PendingBlobSeal {
    sink: AppendSink,
}

impl PendingBlobSeal {
    /// Flush, sync and atomically publish the staged blob, returning its digest.
    pub async fn seal(self) -> Result<String, CoreError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.sink
            .tx
            .send(AppendCommand::Seal(reply_tx))
            .map_err(|_| CoreError::Internal("blob staging writer stopped".to_owned()))?;
        reply_rx
            .await
            .map_err(|_| CoreError::Internal("blob staging writer stopped".to_owned()))?
    }
}

/// Every stream a terminal turn needs to seal, detached from the buffer so sealing runs unlocked.
#[derive(Default)]
pub struct TerminalSealHandles {
    text: Option<PendingBlobSeal>,
    reasoning: Option<PendingBlobSeal>,
    tools: Vec<(String, PendingBlobSeal)>,
}

/// Digests and failures produced when sealing terminal streams.
#[derive(Default)]
pub struct TerminalSealOutcome {
    /// Digest addressing a completed turn's full answer or a failed turn's spilled prefix.
    pub text_digest: Option<String>,
    /// Failure of the assistant-text seal, when it could not publish a blob.
    pub text_failure: Option<String>,
    /// Digest addressing the spilled reasoning stream.
    pub reasoning_digest: Option<String>,
    /// Failure of the reasoning seal, when it could not publish a blob.
    pub reasoning_failure: Option<String>,
    /// Digests of tool output streams sealed with the turn.
    pub tool_digests: Vec<(String, String)>,
    /// Tool streams whose seal failed, with the reason.
    pub tool_failures: Vec<(String, String)>,
}

impl TerminalSealOutcome {
    /// Human-readable failure messages suitable for a system activity payload.
    pub fn failures(&self) -> Vec<String> {
        let mut failures = Vec::new();
        if let Some(message) = &self.text_failure {
            failures.push(format!("assistant output: {message}"));
        }
        if let Some(message) = &self.reasoning_failure {
            failures.push(format!("reasoning output: {message}"));
        }
        for (tool_call_id, message) in &self.tool_failures {
            failures.push(format!("tool {tool_call_id}: {message}"));
        }
        failures
    }
}

impl TerminalSealHandles {
    /// Seal every detached stream sequentially and collect each result.
    pub async fn seal(self) -> TerminalSealOutcome {
        let mut outcome = TerminalSealOutcome::default();
        if let Some(pending) = self.text {
            match pending.seal().await {
                Ok(digest) => outcome.text_digest = Some(digest),
                Err(error) => outcome.text_failure = Some(error.to_string()),
            }
        }
        if let Some(pending) = self.reasoning {
            match pending.seal().await {
                Ok(digest) => outcome.reasoning_digest = Some(digest),
                Err(error) => outcome.reasoning_failure = Some(error.to_string()),
            }
        }
        for (tool_call_id, pending) in self.tools {
            match pending.seal().await {
                Ok(digest) => outcome.tool_digests.push((tool_call_id, digest)),
                Err(error) => outcome
                    .tool_failures
                    .push((tool_call_id, error.to_string())),
            }
        }
        outcome
    }
}

/// Spilled output bookkeeping of one tool call.
///
/// `has_output` is explicit so shedding a preview from memory cannot make a completion-only frame
/// look like the first output of the call and duplicate it.
#[derive(Default)]
struct ToolOutputState {
    has_output: bool,
    spilled: bool,
    sink: Option<AppendSink>,
    sealed_digest: Option<String>,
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
    /// Receipt time of the first streamed text or reasoning delta (TTFT numerator).
    first_token_at: Option<i64>,
    checkpoint_pending: bool,
    text_overflow: Option<AppendSink>,
    reasoning_overflow: Option<AppendSink>,
    tool_outputs: HashMap<String, ToolOutputState>,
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
            first_token_at: None,
            checkpoint_pending: false,
            text_overflow: None,
            reasoning_overflow: None,
            tool_outputs: HashMap::new(),
            last_checkpoint_ms: crate::now_ms(),
            blob_store,
            limits,
        }
    }

    /// Seed a resumed turn's buffer with the output persisted before the host restarted.
    ///
    /// New deltas then append after the retained history, and the terminal seal writes the whole
    /// item list back instead of replacing the pre-restart output.
    pub fn seed_from_turn(&mut self, turn: &Turn) {
        let now = crate::now_ms();
        self.text = turn.assistant_message.clone().unwrap_or_default();
        self.reasoning = turn.reasoning_summary.clone().unwrap_or_default();
        self.first_token_at = turn.first_token_at;
        let mut tools = turn.tool_calls.clone();
        for progress in &mut tools {
            if progress.status == ToolCallStatus::Running {
                progress.status = ToolCallStatus::Cancelled;
                progress.finished_at = progress.finished_at.or(Some(now));
            }
        }
        let mut items = turn.items.clone().unwrap_or_default();
        if items.is_empty() {
            let mut ordinal = 0i64;
            if !self.reasoning.is_empty() {
                items.push(TurnItem {
                    item_id: format!("{}:item:{ordinal}", self.turn_id),
                    ordinal,
                    kind: TurnItemKind::Reasoning,
                    segment_id: None,
                    text: Some(self.reasoning.clone()),
                    tool_call_id: None,
                    approval_id: None,
                    subagent_id: None,
                    payload: None,
                    created_at: now,
                    finished_at: Some(now),
                });
                ordinal += 1;
            }
            for progress in &tools {
                items.push(TurnItem {
                    item_id: format!("{}:item:{ordinal}", self.turn_id),
                    ordinal,
                    kind: TurnItemKind::ToolCall,
                    segment_id: None,
                    text: None,
                    tool_call_id: Some(progress.tool_call_id.clone()),
                    approval_id: None,
                    subagent_id: None,
                    payload: None,
                    created_at: progress.started_at.unwrap_or(now),
                    finished_at: progress.finished_at.or(Some(now)),
                });
                ordinal += 1;
            }
            if !self.text.is_empty() {
                items.push(TurnItem {
                    item_id: format!("{}:item:{ordinal}", self.turn_id),
                    ordinal,
                    kind: TurnItemKind::AssistantText,
                    segment_id: None,
                    text: Some(self.text.clone()),
                    tool_call_id: None,
                    approval_id: None,
                    subagent_id: None,
                    payload: None,
                    created_at: now,
                    finished_at: Some(now),
                });
            }
        }
        for item in &mut items {
            if item.kind == TurnItemKind::ToolCall
                && item.finished_at.is_none()
                && item.tool_call_id.as_deref().is_some_and(|id| {
                    tools.iter().any(|tool| {
                        tool.tool_call_id == id && tool.status == ToolCallStatus::Cancelled
                    })
                })
            {
                item.finished_at = Some(now);
            }
        }
        self.next_item_ordinal = items
            .iter()
            .map(|item| item.ordinal.saturating_add(1))
            .max()
            .unwrap_or(0);
        self.items = items;
        self.active_tools = tools;
        self.recompute();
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

    /// Host receipt time of this turn's first streamed output token, when one arrived.
    pub fn first_token_at(&self) -> Option<i64> {
        self.first_token_at
    }

    /// Mark the turn's first observable provider output at `now`, if none arrived yet.
    ///
    /// The first provider output can be streamed text, reasoning, a tool call or an approval
    /// request; all of them end the time-to-first-token window.
    pub fn mark_first_token(&mut self, now: i64) {
        if self.first_token_at.is_none() {
            self.first_token_at = Some(now);
        }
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

    /// Whether this turn ever streamed assistant answer text.
    ///
    /// A turn that overflowed the cap can have moved every byte out of the retained window, so the
    /// staged writer and the sealed prefix digest count as content too. Only `false` proves the
    /// provider never produced an answer.
    pub fn streamed_answer_text(&self) -> bool {
        !self.text.trim().is_empty()
            || self.text_overflow.is_some()
            || self.overflow_blob_sha256.is_some()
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
        if !text.is_empty() {
            self.mark_first_token(now);
        }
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
        if !text.is_empty() {
            self.mark_first_token(now);
        }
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
        self.mark_first_token(now);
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
        self.mark_first_token(now);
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
        self.mark_first_token(started_at);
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
        self.tool_outputs
            .insert(tool_call_id.to_owned(), ToolOutputState::default());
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
    /// Output grows in memory only up to the blob threshold; past it the full output is streamed
    /// into a private staging blob and the event carries a head/tail preview, so a client can
    /// render the tail while fetching the whole blob on demand. The digest stays unknown until the
    /// tool completes and [`Self::take_tool_output_seal`] is sealed, keeping streaming O(S) with no
    /// read-back or rewrite. Returns `None` when the tool is unknown to the buffer.
    pub async fn push_tool_output(
        &mut self,
        tool_call_id: &str,
        chunk: &str,
    ) -> Result<Option<ServerEvent>, CoreError> {
        let (final_output, mut preview) = {
            let Some(existing) = self.tool_mut(tool_call_id) else {
                return Ok(None);
            };
            (
                !matches!(existing.status, ToolCallStatus::Running),
                existing.output_preview.take().unwrap_or_default(),
            )
        };
        preview.push_str(chunk);

        let threshold = self.limits.tool_blob_threshold;
        let (spilled, sealed_digest) = {
            let state = self
                .tool_outputs
                .entry(tool_call_id.to_owned())
                .or_default();
            if !preview.is_empty() {
                state.has_output = true;
            }
            if let Some(sink) = &state.sink {
                sink.append(chunk.as_bytes());
            } else if !state.spilled && state.sealed_digest.is_none() && preview.len() > threshold {
                let sink = AppendSink::start(self.blob_store.clone());
                sink.append(preview.as_bytes());
                state.spilled = true;
                state.sink = Some(sink);
            }
            (state.spilled, state.sealed_digest.clone())
        };
        let Some(progress) = self.tool_mut(tool_call_id) else {
            return Ok(None);
        };
        if spilled {
            progress.blob_sha256 = sealed_digest;
            progress.output_preview = Some(head_tail_preview(&preview, TOOL_PREVIEW_EDGE_BYTES));
        } else {
            progress.blob_sha256 = None;
            progress.output_preview = Some(preview);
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
        let has_output = self
            .tool_outputs
            .get(tool_call_id)
            .is_some_and(|state| state.has_output);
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
        // The ordered item is the durable position of this call, so a terminal status has to reach
        // it in the same mutation; a consumer of the items would otherwise see a call that never
        // finished, and a completion for an unregistered call would have no item at all.
        match self.items.iter_mut().find(|item| {
            item.kind == TurnItemKind::ToolCall
                && item.tool_call_id.as_deref() == Some(tool_call_id)
        }) {
            Some(item) => item.finished_at = Some(finished_at),
            None => {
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
                    created_at: finished_at,
                    finished_at: Some(finished_at),
                });
            }
        }
        self.checkpoint_pending = true;
        self.recompute();
    }

    /// Detach a tool's staging writer so the caller can seal it outside the buffer lock.
    pub fn take_tool_output_seal(&mut self, tool_call_id: &str) -> Option<PendingBlobSeal> {
        let state = self.tool_outputs.get_mut(tool_call_id)?;
        state.sink.take().map(AppendSink::into_seal)
    }

    /// Record the digest a detached tool seal produced.
    pub fn apply_tool_output_seal(&mut self, tool_call_id: &str, digest: &str) {
        if let Some(state) = self.tool_outputs.get_mut(tool_call_id) {
            state.sealed_digest = Some(digest.to_owned());
        }
        if let Some(progress) = self.tool_mut(tool_call_id) {
            progress.blob_sha256 = Some(digest.to_owned());
        }
        self.recompute();
    }

    /// Seal one tool's staged output in place and record its digest.
    pub async fn seal_tool_output(
        &mut self,
        tool_call_id: &str,
    ) -> Result<Option<String>, CoreError> {
        let Some(pending) = self.take_tool_output_seal(tool_call_id) else {
            return Ok(self
                .tool_outputs
                .get(tool_call_id)
                .and_then(|state| state.sealed_digest.clone()));
        };
        let digest = pending.seal().await?;
        self.apply_tool_output_seal(tool_call_id, &digest);
        Ok(Some(digest))
    }

    /// Detach every terminal stream for sealing outside the buffer lock.
    ///
    /// A completed turn queues its retained assistant tail on the staging stream first, so one seal
    /// publishes the whole answer; a failed, cancelled or auth-required turn seals only the prefix
    /// that already left memory and keeps the tail in `assistant_text`.
    pub fn prepare_terminal_seal(&mut self, mode: TerminalSealMode) -> TerminalSealHandles {
        if mode == TerminalSealMode::Completed
            && let Some(sink) = &self.text_overflow
        {
            sink.append(self.text.as_bytes());
        }
        let text = self.text_overflow.take().map(AppendSink::into_seal);
        let reasoning = self.reasoning_overflow.take().map(AppendSink::into_seal);
        let tools = self
            .tool_outputs
            .iter_mut()
            .filter_map(|(tool_call_id, state)| {
                state
                    .sink
                    .take()
                    .map(|sink| (tool_call_id.clone(), sink.into_seal()))
            })
            .collect();
        TerminalSealHandles {
            text,
            reasoning,
            tools,
        }
    }

    /// Apply the digests produced by a terminal seal to the live buffer state.
    pub fn apply_terminal_seal(&mut self, outcome: &TerminalSealOutcome) {
        if let Some(digest) = &outcome.text_digest {
            self.overflow_blob_sha256 = Some(digest.clone());
        }
        if let Some(digest) = &outcome.reasoning_digest {
            self.reasoning_blob_sha256 = Some(digest.clone());
        }
        for (tool_call_id, digest) in &outcome.tool_digests {
            if let Some(state) = self.tool_outputs.get_mut(tool_call_id) {
                state.sealed_digest = Some(digest.clone());
            }
            if let Some(progress) = self.tool_mut(tool_call_id) {
                progress.blob_sha256 = Some(digest.clone());
            }
        }
        self.recompute();
    }

    /// Seal terminal streams in place and apply their digests.
    pub async fn seal_terminal(&mut self, mode: TerminalSealMode) -> TerminalSealOutcome {
        let handles = self.prepare_terminal_seal(mode);
        let outcome = handles.seal().await;
        self.apply_terminal_seal(&outcome);
        outcome
    }

    /// Snapshot the buffer for a reconnecting client.
    pub fn snapshot(&self) -> TurnHotSnapshot {
        TurnHotSnapshot {
            turn_id: self.turn_id.clone(),
            delta_seq: self.delta_seq,
            base_seq: self.base_seq,
            first_token_at: self.first_token_at,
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
    /// older ones in the staging stream, sealed into a digest once the turn ends.
    async fn trim_overflowed_windows(&mut self) -> Result<(), CoreError> {
        let text_overflowed = self.text_overflow.is_some() || self.overflow_blob_sha256.is_some();
        if text_overflowed && self.text.len() > self.trailing_limit() {
            self.spill_text().await?;
        }
        let reasoning_overflowed =
            self.reasoning_overflow.is_some() || self.reasoning_blob_sha256.is_some();
        if reasoning_overflowed && self.reasoning.len() > self.trailing_limit() {
            self.spill_reasoning().await?;
        }
        Ok(())
    }

    /// Move the assistant text that does not fit in the trailing window into the staging stream.
    async fn spill_text(&mut self) -> Result<(), CoreError> {
        let keep = self.trailing_limit();
        let Some(prefix) = take_spillable_prefix(&mut self.text, keep) else {
            return Ok(());
        };
        self.stage_text(prefix.as_bytes());
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    /// Move the reasoning text that does not fit in the trailing window into its own stream.
    ///
    /// Reasoning keeps a separate stream from the answer text so the digest exposed in the snapshot
    /// always addresses the assistant's answer rather than a mixture of the two streams.
    async fn spill_reasoning(&mut self) -> Result<(), CoreError> {
        let keep = self.trailing_limit();
        let Some(prefix) = take_spillable_prefix(&mut self.reasoning, keep) else {
            return Ok(());
        };
        self.stage_reasoning(prefix.as_bytes());
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    /// Move every remaining assistant text byte into the staging stream.
    async fn spill_remaining_text(&mut self) -> Result<(), CoreError> {
        if self.text.is_empty() {
            return Ok(());
        }
        let remaining = std::mem::take(&mut self.text);
        self.stage_text(remaining.as_bytes());
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    /// Move every remaining reasoning byte into its own staging stream.
    async fn spill_remaining_reasoning(&mut self) -> Result<(), CoreError> {
        if self.reasoning.is_empty() {
            return Ok(());
        }
        let remaining = std::mem::take(&mut self.reasoning);
        self.stage_reasoning(remaining.as_bytes());
        self.overflow_truncated = true;
        self.recompute();
        Ok(())
    }

    fn stage_text(&mut self, bytes: &[u8]) {
        if self.text_overflow.is_none() {
            self.text_overflow = Some(AppendSink::start(self.blob_store.clone()));
        }
        if let Some(sink) = &self.text_overflow {
            sink.append(bytes);
        }
    }

    fn stage_reasoning(&mut self, bytes: &[u8]) {
        if self.reasoning_overflow.is_none() {
            self.reasoning_overflow = Some(AppendSink::start(self.blob_store.clone()));
        }
        if let Some(sink) = &self.reasoning_overflow {
            sink.append(bytes);
        }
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

fn ceil_char_boundary(value: &str, mut index: usize) -> usize {
    if index >= value.len() {
        return value.len();
    }
    while !value.is_char_boundary(index) {
        index += 1;
    }
    index
}
