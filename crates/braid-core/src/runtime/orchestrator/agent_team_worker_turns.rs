//! Route B structured Agent Worker turn projection: in-memory segment merging, throttled hot
//! snapshots and tool-call metadata merging.
//!
//! Streaming text, reasoning and tool output chunks are merged in memory and only persisted at
//! discrete turn/tool/approval transitions, so the streaming hot path never opens a write
//! transaction per token.

use std::collections::HashMap;

use braid_protocol::agent_team::{
    AgentTeamWorkerDeltaKind, AgentTeamWorkerHotSnapshot, AgentTeamWorkerTurn,
    AgentTeamWorkerTurnDelta,
};
use braid_protocol::domain::{
    ToolCallCategory, ToolCallMetadata, ToolCallProgress, ToolCallStatus, ToolFileChange, TurnItem,
    TurnItemKind, TurnStatus,
};
use serde_json::Value;

use crate::runtime::tool_activity::classify;

/// Largest hot text/reasoning window kept in memory before truncating to the tail window.
const MAX_HOT_BYTES: usize = 4 * 1024 * 1024;
/// Tail window retained once a hot snapshot overflows.
const HOT_TAIL_WINDOW_BYTES: usize = 64 * 1024;
/// Bounded inline tool output preview for one worker tool call.
const MAX_TOOL_OUTPUT_PREVIEW_BYTES: usize = 64 * 1024;
/// Minimum number of deltas between streamed hot snapshot broadcasts.
const HOT_SNAPSHOT_EVERY_DELTAS: u64 = 8;
/// Minimum wall-clock interval between streamed hot snapshot broadcasts.
const HOT_SNAPSHOT_INTERVAL_MS: i64 = 50;

/// One active worker turn paired with its in-memory streaming buffer.
#[derive(Clone, Debug)]
pub(crate) struct ActiveWorkerTurn {
    pub turn: AgentTeamWorkerTurn,
    pub buffer: WorkerTurnRuntime,
}

impl ActiveWorkerTurn {
    pub(crate) fn new(turn: AgentTeamWorkerTurn, base_seq: i64) -> Self {
        let buffer = WorkerTurnRuntime::from_turn(&turn.worker_id, &turn, base_seq);
        Self { turn, buffer }
    }

    pub(crate) fn from_persisted(turn: AgentTeamWorkerTurn, base_seq: i64) -> Self {
        Self::new(turn, base_seq)
    }
}

/// Live merged state of one streaming Agent Worker turn.
#[derive(Clone, Debug)]
pub(crate) struct WorkerTurnRuntime {
    pub worker_id: String,
    pub turn_id: String,
    pub base_seq: i64,
    pub delta_seq: u64,
    pub first_token_at: Option<i64>,
    pub text: String,
    pub reasoning: String,
    pub items: Vec<TurnItem>,
    pub tool_calls: Vec<ToolCallProgress>,
    pub next_item_ordinal: i64,
    pub approx_bytes: u64,
    pub overflow_truncated: bool,
    pub last_snapshot_delta_seq: u64,
    pub last_snapshot_at: i64,
}

impl WorkerTurnRuntime {
    /// Build a fresh runtime buffer for one started worker turn.
    pub(crate) fn new(worker_id: &str, turn_id: &str, base_seq: i64) -> Self {
        Self {
            worker_id: worker_id.to_owned(),
            turn_id: turn_id.to_owned(),
            base_seq,
            delta_seq: 0,
            first_token_at: None,
            text: String::new(),
            reasoning: String::new(),
            items: Vec::new(),
            tool_calls: Vec::new(),
            next_item_ordinal: 0,
            approx_bytes: 0,
            overflow_truncated: false,
            last_snapshot_delta_seq: 0,
            last_snapshot_at: 0,
        }
    }

    /// Rebuild live state from one already persisted turn so resumed events continue merging.
    pub(crate) fn from_turn(worker_id: &str, turn: &AgentTeamWorkerTurn, base_seq: i64) -> Self {
        let mut state = Self::new(worker_id, &turn.turn_id, base_seq);
        state.items = turn.items.clone();
        state.tool_calls = turn.tool_calls.clone();
        state.next_item_ordinal = state
            .items
            .iter()
            .map(|item| item.ordinal)
            .max()
            .map_or(0, |ordinal| ordinal + 1);
        state.text = turn.assistant_message.clone().unwrap_or_default();
        state.reasoning = turn.reasoning_summary.clone().unwrap_or_default();
        state.delta_seq = 0;
        state.recompute_approx_bytes();
        state
    }

    fn mark_first_token(&mut self, now: i64) {
        if self.first_token_at.is_none() {
            self.first_token_at = Some(now);
        }
        if self.last_snapshot_at == 0 {
            self.last_snapshot_at = now;
        }
    }

    fn recompute_approx_bytes(&mut self) {
        let item_bytes: usize = self
            .items
            .iter()
            .filter_map(|item| item.text.as_deref())
            .map(str::len)
            .sum();
        let tool_bytes: usize = self
            .tool_calls
            .iter()
            .map(|tool| {
                tool.output_preview.as_deref().map_or(0, str::len)
                    + tool.input.as_deref().map_or(0, str::len)
            })
            .sum();
        self.approx_bytes =
            (self.text.len() + self.reasoning.len() + item_bytes + tool_bytes) as u64;
        if self.approx_bytes as usize > MAX_HOT_BYTES {
            self.apply_overflow_window();
        }
    }

    fn apply_overflow_window(&mut self) {
        self.overflow_truncated = true;
        self.text = tail_window(&self.text, HOT_TAIL_WINDOW_BYTES);
        self.reasoning = tail_window(&self.reasoning, HOT_TAIL_WINDOW_BYTES);
        for item in &mut self.items {
            if let Some(text) = item.text.as_mut()
                && text.len() > HOT_TAIL_WINDOW_BYTES
            {
                *text = tail_window(text, HOT_TAIL_WINDOW_BYTES);
            }
        }
        let item_bytes: usize = self
            .items
            .iter()
            .filter_map(|item| item.text.as_deref())
            .map(str::len)
            .sum();
        self.approx_bytes = (self.text.len() + self.reasoning.len() + item_bytes) as u64;
    }

    /// Whether a hot snapshot broadcast is due (throttled by delta count and elapsed wall time).
    pub(crate) fn snapshot_due(&self, now: i64) -> bool {
        self.last_snapshot_delta_seq == 0 && self.delta_seq > 0
            || self.delta_seq.saturating_sub(self.last_snapshot_delta_seq)
                >= HOT_SNAPSHOT_EVERY_DELTAS
            || now.saturating_sub(self.last_snapshot_at) >= HOT_SNAPSHOT_INTERVAL_MS
    }

    pub(crate) fn mark_snapshot_broadcast(&mut self, now: i64) {
        self.last_snapshot_delta_seq = self.delta_seq;
        self.last_snapshot_at = now;
    }

    /// Merge one assistant text delta into its segment item.
    pub(crate) fn push_text_delta(
        &mut self,
        text: &str,
        segment_id: Option<&str>,
        now: i64,
    ) -> AgentTeamWorkerTurnDelta {
        self.mark_first_token(now);
        self.delta_seq = self.delta_seq.saturating_add(1);
        self.text.push_str(text);
        self.merge_segment_item(TurnItemKind::AssistantText, segment_id, text, now);
        self.recompute_approx_bytes();
        AgentTeamWorkerTurnDelta {
            worker_id: self.worker_id.clone(),
            turn_id: self.turn_id.clone(),
            delta_seq: self.delta_seq,
            kind: AgentTeamWorkerDeltaKind::Text,
            segment_id: segment_id.map(str::to_owned),
            text_delta: Some(text.to_owned()),
            reasoning_delta: None,
            item: None,
            tool: None,
            status: None,
            done: false,
        }
    }

    /// Merge one reasoning delta into its segment item.
    pub(crate) fn push_reasoning_delta(
        &mut self,
        text: &str,
        segment_id: Option<&str>,
        now: i64,
    ) -> AgentTeamWorkerTurnDelta {
        self.mark_first_token(now);
        self.delta_seq = self.delta_seq.saturating_add(1);
        self.reasoning.push_str(text);
        if self.reasoning.len() > HOT_TAIL_WINDOW_BYTES * 2 {
            self.reasoning = tail_window(&self.reasoning, HOT_TAIL_WINDOW_BYTES);
        }
        self.merge_segment_item(TurnItemKind::Reasoning, segment_id, text, now);
        self.recompute_approx_bytes();
        AgentTeamWorkerTurnDelta {
            worker_id: self.worker_id.clone(),
            turn_id: self.turn_id.clone(),
            delta_seq: self.delta_seq,
            kind: AgentTeamWorkerDeltaKind::Reasoning,
            segment_id: segment_id.map(str::to_owned),
            text_delta: None,
            reasoning_delta: Some(text.to_owned()),
            item: None,
            tool: None,
            status: None,
            done: false,
        }
    }

    fn merge_segment_item(
        &mut self,
        kind: TurnItemKind,
        segment_id: Option<&str>,
        text: &str,
        now: i64,
    ) {
        let existing = self
            .items
            .iter_mut()
            .rev()
            .find(|item| item.kind == kind && item.segment_id.as_deref() == segment_id);
        if let Some(item) = existing {
            item.text.get_or_insert_with(String::new).push_str(text);
            item.finished_at = Some(now);
            return;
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
    }

    /// Merge a tool start frame and return the delta carrying the running tool progress.
    pub(crate) fn push_tool_started(
        &mut self,
        tool_call_id: &str,
        name: &str,
        input: &Value,
        now: i64,
    ) -> AgentTeamWorkerTurnDelta {
        self.mark_first_token(now);
        self.delta_seq = self.delta_seq.saturating_add(1);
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
            started_at: Some(now),
            finished_at: None,
            exit_code: None,
            metadata: classified.metadata,
        };
        self.upsert_tool(progress.clone());
        let item_exists = self
            .items
            .iter()
            .any(|item| item.tool_call_id.as_deref() == Some(tool_call_id));
        if !item_exists {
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
                created_at: now,
                finished_at: None,
            });
        }
        self.recompute_approx_bytes();
        self.tool_delta(progress)
    }

    /// Merge a tool's structured input that arrived after its start frame.
    pub(crate) fn push_tool_input(
        &mut self,
        tool_call_id: &str,
        input: &Value,
        now: i64,
    ) -> AgentTeamWorkerTurnDelta {
        self.mark_first_token(now);
        self.delta_seq = self.delta_seq.saturating_add(1);
        if input.is_null() {
            let tool = self
                .tool(tool_call_id)
                .cloned()
                .unwrap_or_else(|| placeholder_tool(tool_call_id, now));
            return self.tool_delta(tool);
        }
        let name = self
            .tool(tool_call_id)
            .map(|tool| tool.name.clone())
            .unwrap_or_else(|| "tool".to_owned());
        let classified = classify(&name, input);
        let progress = match self.tool_mut(tool_call_id) {
            Some(tool) => {
                tool.category = Some(classified.category);
                tool.title = classified.title;
                tool.input = classified.display_input;
                tool.input_truncated = classified.input_truncated;
                if classified.metadata.is_some() {
                    tool.metadata = classified.metadata;
                }
                tool.clone()
            }
            None => {
                let progress = ToolCallProgress {
                    tool_call_id: tool_call_id.to_owned(),
                    name,
                    status: ToolCallStatus::Running,
                    output_preview: None,
                    blob_sha256: None,
                    category: Some(classified.category),
                    title: classified.title,
                    input: classified.display_input,
                    input_truncated: classified.input_truncated,
                    started_at: Some(now),
                    finished_at: None,
                    exit_code: None,
                    metadata: classified.metadata,
                };
                self.upsert_tool(progress.clone());
                progress
            }
        };
        self.recompute_approx_bytes();
        self.tool_delta(progress)
    }

    /// Merge one incremental tool output chunk into the bounded preview.
    pub(crate) fn push_tool_output(
        &mut self,
        tool_call_id: &str,
        chunk: &str,
        now: i64,
    ) -> AgentTeamWorkerTurnDelta {
        self.mark_first_token(now);
        self.delta_seq = self.delta_seq.saturating_add(1);
        let progress = match self.tool_mut(tool_call_id) {
            Some(tool) => {
                let mut preview = tool.output_preview.take().unwrap_or_default();
                preview.push_str(chunk);
                if preview.len() > MAX_TOOL_OUTPUT_PREVIEW_BYTES {
                    preview = tail_window(&preview, MAX_TOOL_OUTPUT_PREVIEW_BYTES);
                }
                tool.output_preview = Some(preview);
                tool.clone()
            }
            None => {
                let progress = ToolCallProgress {
                    tool_call_id: tool_call_id.to_owned(),
                    name: "tool".to_owned(),
                    status: ToolCallStatus::Running,
                    output_preview: Some(tail_window(chunk, MAX_TOOL_OUTPUT_PREVIEW_BYTES)),
                    blob_sha256: None,
                    category: None,
                    title: None,
                    input: None,
                    input_truncated: None,
                    started_at: Some(now),
                    finished_at: None,
                    exit_code: None,
                    metadata: None,
                };
                self.upsert_tool(progress.clone());
                progress
            }
        };
        self.recompute_approx_bytes();
        self.tool_delta(progress)
    }

    /// Merge a tool completion frame, preserving status, exit code, output preview and metadata.
    pub(crate) fn push_tool_completed(
        &mut self,
        tool_call_id: &str,
        status: ToolCallStatus,
        output_preview: Option<String>,
        exit_code: Option<i32>,
        metadata: Option<ToolCallMetadata>,
        now: i64,
    ) -> AgentTeamWorkerTurnDelta {
        self.mark_first_token(now);
        self.delta_seq = self.delta_seq.saturating_add(1);
        let progress = match self.tool_mut(tool_call_id) {
            Some(tool) => {
                tool.status = status;
                tool.finished_at = Some(now);
                tool.exit_code = exit_code;
                if let Some(preview) = output_preview {
                    let existing_empty = tool
                        .output_preview
                        .as_deref()
                        .is_none_or(|existing| existing.trim().is_empty());
                    let preview_longer =
                        preview.len() > tool.output_preview.as_deref().map_or(0, str::len);
                    if existing_empty || preview_longer {
                        tool.output_preview =
                            Some(tail_window(&preview, MAX_TOOL_OUTPUT_PREVIEW_BYTES));
                    }
                }
                if metadata.is_some() {
                    tool.metadata = metadata;
                }
                tool.clone()
            }
            None => {
                let progress = ToolCallProgress {
                    tool_call_id: tool_call_id.to_owned(),
                    name: "tool".to_owned(),
                    status,
                    output_preview: output_preview
                        .as_deref()
                        .map(|preview| tail_window(preview, MAX_TOOL_OUTPUT_PREVIEW_BYTES)),
                    blob_sha256: None,
                    category: None,
                    title: None,
                    input: None,
                    input_truncated: None,
                    started_at: Some(now),
                    finished_at: Some(now),
                    exit_code,
                    metadata,
                };
                self.upsert_tool(progress.clone());
                progress
            }
        };
        if let Some(item) = self
            .items
            .iter_mut()
            .find(|item| item.tool_call_id.as_deref() == Some(tool_call_id))
        {
            item.finished_at = Some(now);
        }
        self.recompute_approx_bytes();
        self.tool_delta(progress)
    }

    fn tool_delta(&self, tool: ToolCallProgress) -> AgentTeamWorkerTurnDelta {
        AgentTeamWorkerTurnDelta {
            worker_id: self.worker_id.clone(),
            turn_id: self.turn_id.clone(),
            delta_seq: self.delta_seq,
            kind: AgentTeamWorkerDeltaKind::Tool,
            segment_id: None,
            text_delta: None,
            reasoning_delta: None,
            item: None,
            tool: Some(tool),
            status: None,
            done: false,
        }
    }

    /// Delta announcing a terminal turn status so clients clear the hot snapshot.
    pub(crate) fn status_delta(&mut self, status: TurnStatus) -> AgentTeamWorkerTurnDelta {
        self.delta_seq = self.delta_seq.saturating_add(1);
        AgentTeamWorkerTurnDelta {
            worker_id: self.worker_id.clone(),
            turn_id: self.turn_id.clone(),
            delta_seq: self.delta_seq,
            kind: AgentTeamWorkerDeltaKind::Status,
            segment_id: None,
            text_delta: None,
            reasoning_delta: None,
            item: None,
            tool: None,
            status: Some(status),
            done: true,
        }
    }

    fn tool(&self, tool_call_id: &str) -> Option<&ToolCallProgress> {
        self.tool_calls
            .iter()
            .find(|tool| tool.tool_call_id == tool_call_id)
    }

    fn tool_mut(&mut self, tool_call_id: &str) -> Option<&mut ToolCallProgress> {
        self.tool_calls
            .iter_mut()
            .find(|tool| tool.tool_call_id == tool_call_id)
    }

    fn upsert_tool(&mut self, progress: ToolCallProgress) {
        match self
            .tool_calls
            .iter_mut()
            .find(|tool| tool.tool_call_id == progress.tool_call_id)
        {
            Some(existing) => *existing = progress,
            None => self.tool_calls.push(progress),
        }
    }

    /// Build the transient hot snapshot exposed by `agent_team_worker_turns`.
    pub(crate) fn hot_snapshot(&self) -> AgentTeamWorkerHotSnapshot {
        AgentTeamWorkerHotSnapshot {
            worker_id: self.worker_id.clone(),
            turn_id: self.turn_id.clone(),
            delta_seq: self.delta_seq,
            base_seq: self.base_seq,
            first_token_at: self.first_token_at,
            text: self.text.clone(),
            reasoning: self.reasoning.clone(),
            active_tools: self.tool_calls.clone(),
            items: (!self.items.is_empty()).then(|| self.items.clone()),
            approx_bytes: self.approx_bytes,
            overflow_blob_sha256: None,
            overflow_truncated: self.overflow_truncated,
        }
    }

    /// Copy merged live state back onto the persisted turn before it is written.
    pub(crate) fn apply_to_turn(
        &self,
        turn: &mut AgentTeamWorkerTurn,
        status: TurnStatus,
        now: i64,
    ) {
        turn.status = status;
        turn.items = self.items.clone();
        turn.tool_calls = self.tool_calls.clone();
        if self.first_token_at.is_some() {
            turn.first_token_at = turn.first_token_at.or(self.first_token_at);
        }
        let text = self.text.trim();
        if !text.is_empty() {
            turn.assistant_message = Some(text.to_owned());
        }
        let reasoning = self.reasoning.trim();
        if !reasoning.is_empty() {
            turn.reasoning_summary = Some(reasoning.to_owned());
        }
        if matches!(
            status,
            TurnStatus::Completed
                | TurnStatus::Failed
                | TurnStatus::Cancelled
                | TurnStatus::Interrupted
        ) {
            turn.finished_at = Some(now);
        }
    }
}

fn placeholder_tool(tool_call_id: &str, now: i64) -> ToolCallProgress {
    ToolCallProgress {
        tool_call_id: tool_call_id.to_owned(),
        name: "tool".to_owned(),
        status: ToolCallStatus::Running,
        started_at: Some(now),
        ..ToolCallProgress::default()
    }
}

/// Keep only the newest `max_bytes` of a string on a character boundary.
fn tail_window(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut start = value.len().saturating_sub(max_bytes);
    while start < value.len() && !value.is_char_boundary(start) {
        start += 1;
    }
    value[start..].to_owned()
}

/// Collect every changed file reported by completed file-change tool calls, deduplicated by path.
///
/// Only real write tools contribute: read-only and search tools may report the paths they touched
/// in their metadata, but those are never changed files. Blank paths are dropped as well.
pub(crate) fn collect_tool_changed_files(tool_calls: &[ToolCallProgress]) -> Vec<ToolFileChange> {
    let mut by_path: HashMap<String, ToolFileChange> = HashMap::new();
    for tool in tool_calls {
        if tool.category != Some(ToolCallCategory::FileChange) {
            continue;
        }
        let Some(metadata) = &tool.metadata else {
            continue;
        };
        for file in &metadata.files {
            if file.path.trim().is_empty() {
                continue;
            }
            let entry = by_path
                .entry(file.path.clone())
                .or_insert_with(|| file.clone());
            if entry.additions.is_none() {
                entry.additions = file.additions;
            }
            if entry.deletions.is_none() {
                entry.deletions = file.deletions;
            }
            if entry.diff.is_none() {
                entry.diff = file.diff.clone();
            }
            if entry.is_new.is_none() {
                entry.is_new = file.is_new;
            }
            if file.edit_count.is_some() {
                let count = entry.edit_count.unwrap_or(0) + file.edit_count.unwrap_or(0);
                entry.edit_count = Some(count);
            }
        }
    }
    let mut files: Vec<ToolFileChange> = by_path.into_values().collect();
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files
}

/// Merge worktree diff evidence with tool-reported files, keeping one row per path.
pub(crate) fn merge_changed_files(
    worktree_files: Vec<ToolFileChange>,
    tool_files: Vec<ToolFileChange>,
) -> Vec<ToolFileChange> {
    let mut merged: HashMap<String, ToolFileChange> = HashMap::new();
    for file in tool_files {
        if file.path.trim().is_empty() {
            continue;
        }
        merged.insert(file.path.clone(), file);
    }
    for file in worktree_files {
        if file.path.trim().is_empty() {
            continue;
        }
        match merged.get_mut(&file.path) {
            Some(existing) => {
                existing.additions = file.additions.or(existing.additions);
                existing.deletions = file.deletions.or(existing.deletions);
                if existing.diff.is_none() {
                    existing.diff = file.diff;
                }
                if existing.is_new.is_none() {
                    existing.is_new = file.is_new;
                }
            }
            None => {
                merged.insert(file.path.clone(), file);
            }
        }
    }
    let mut files: Vec<ToolFileChange> = merged.into_values().collect();
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(category: Option<ToolCallCategory>, files: Vec<ToolFileChange>) -> ToolCallProgress {
        ToolCallProgress {
            tool_call_id: "tc".to_owned(),
            name: "tool".to_owned(),
            status: ToolCallStatus::Completed,
            category,
            metadata: Some(ToolCallMetadata {
                files,
                ..ToolCallMetadata::default()
            }),
            ..ToolCallProgress::default()
        }
    }

    fn file(path: &str) -> ToolFileChange {
        ToolFileChange {
            path: path.to_owned(),
            additions: Some(1),
            deletions: None,
            diff: None,
            is_new: None,
            edit_count: None,
        }
    }

    #[test]
    fn collect_tool_changed_files_ignores_read_tools_and_blank_paths() {
        let tool_calls = vec![
            tool(Some(ToolCallCategory::FileRead), vec![file("src/math.js")]),
            tool(
                Some(ToolCallCategory::FileSearch),
                vec![file("docs/spec.md")],
            ),
            tool(
                Some(ToolCallCategory::FileChange),
                vec![
                    file(""),
                    file("   "),
                    file("src/math.js"),
                    file("docs/report.md"),
                ],
            ),
        ];
        let changed = collect_tool_changed_files(&tool_calls);
        let paths: Vec<&str> = changed.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["docs/report.md", "src/math.js"]);
    }

    #[test]
    fn merge_changed_files_drops_blank_paths() {
        let merged = merge_changed_files(
            vec![file("docs/report.md"), file("")],
            vec![file("src/lib.rs"), file("  ")],
        );
        let paths: Vec<&str> = merged.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["docs/report.md", "src/lib.rs"]);
    }

    #[test]
    fn classify_read_tool_keeps_its_category_for_collection_filtering() {
        let classified = classify("read", &json!({ "path": "src/math.js" }));
        assert_eq!(classified.category, ToolCallCategory::FileRead);
        let progress = tool(Some(classified.category), Vec::new());
        assert!(collect_tool_changed_files(&[progress]).is_empty());
    }
}
