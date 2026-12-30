//! Ports the host core uses to reach agent providers and secret backends.
//!
//! The persistence and scheduling layers depend on these abstractions instead of a concrete CLI
//! driver or keyring backend, which keeps provider-specific process handling and credential
//! storage outside the core. Events are normalised here so the runtime never has to understand a
//! provider's own wire format.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalRequest, BackgroundTaskStatus, BackgroundTaskSummary,
    CheckpointKind, InteractionMode, PermissionMode, QuickActionCommand, SubagentCapabilities,
    SubagentItemKind, SubagentStatus, ToolCallMetadata, ToolCallStatus, ToolFileChange, TurnUsage,
    TurnWaitKind, UserMessage, WorktreeBootstrapSkipped,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderSummary,
};
use braid_protocol::http::{
    AgentExtensionEntry, IssueSummary, PullRequestRecord, PullRequestSummary,
};
use braid_protocol::rpc::{ProviderUpdateCheck, ProviderUpdateStart, UpdateJob};
use serde::{Deserialize, Serialize};

/// How a bounded background wait ended, carried by [`NormalizedAgentEvent::WaitEnded`].
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WaitOutcome {
    /// A new parent execution started while the wait was live.
    Woke,
    /// The waited-on background work ended normally.
    Completed,
    /// The wait ended because the turn failed.
    Failed,
    /// The turn was cancelled while waiting.
    Cancelled,
    /// The wait outlived its deadline.
    Expired,
}

impl WaitOutcome {
    /// Stable snake_case name of this outcome for logs and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            WaitOutcome::Woke => "woke",
            WaitOutcome::Completed => "completed",
            WaitOutcome::Failed => "failed",
            WaitOutcome::Cancelled => "cancelled",
            WaitOutcome::Expired => "expired",
        }
    }
}

/// An agent event normalised from a provider-specific wire format.
///
/// The tagged representation is shared by the in-flight broadcast path and the persisted event
/// log, so a resumed client decodes both through the same type. `Unknown` keeps a frame from a
/// newer adapter from failing the whole decode. Every tool-completion frame carries its typed
/// evidence inline because that evidence travels the same broadcast and persisted path and is
/// decoded on every replay, so a boxed field would only add an allocation to each decode.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum NormalizedAgentEvent {
    /// The provider accepted the turn and, when it has one, its resumable session id.
    TurnStarted { provider_session_id: Option<String> },
    /// The provider generated a session title for the thread.
    TitleSuggested { title: String },
    /// Incremental assistant answer text.
    TextDelta {
        text: String,
        #[serde(default)]
        segment_id: Option<String>,
    },
    /// Incremental reasoning text.
    ReasoningDelta {
        text: String,
        #[serde(default)]
        segment_id: Option<String>,
    },
    /// A tool invocation began.
    ToolStarted {
        tool_call_id: String,
        name: String,
        input: serde_json::Value,
    },
    /// A running tool's structured input became known after it started.
    ///
    /// Providers that stream a tool's arguments separately announce the call before its input is
    /// complete (OpenCode v2 names the tool in `session.tool.input.started` and publishes the
    /// parsed arguments in `session.tool.called`), so the adapter reports the input once it settles
    /// and the runtime reclassifies the existing row without resetting its status or output.
    ToolInput {
        tool_call_id: String,
        input: serde_json::Value,
    },
    /// Incremental output produced by a running tool.
    ToolOutput { tool_call_id: String, chunk: String },
    /// A tool invocation finished with a terminal status.
    ToolCompleted {
        tool_call_id: String,
        status: ToolCallStatus,
        output_preview: Option<String>,
        /// Process exit code, when the provider reports one.
        #[serde(default)]
        exit_code: Option<i32>,
        /// Typed evidence the provider attached to the result.
        #[serde(default)]
        metadata: Option<ToolCallMetadata>,
    },
    /// The provider needs a human decision before it may continue.
    ApprovalRequested {
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
    },
    /// A provider-native child run started under the parent turn.
    SubagentStarted {
        subagent_id: String,
        parent_tool_call_id: Option<String>,
        title: String,
        prompt: String,
        capabilities: SubagentCapabilities,
    },
    /// A child run reported newer short progress.
    SubagentProgress {
        subagent_id: String,
        progress: String,
    },
    /// A child run streamed one bounded evidence item.
    SubagentItem {
        subagent_id: String,
        kind: SubagentItemKind,
        text: String,
        blob_sha256: Option<String>,
    },
    /// A child run reached a terminal state.
    SubagentCompleted {
        subagent_id: String,
        status: SubagentStatus,
        result_preview: Option<String>,
        error_code: Option<String>,
    },
    /// A child run needs a human decision, delivered through the parent transport.
    ChildApprovalRequested {
        subagent_id: String,
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
    },
    /// A provider-native background job reported newer progress.
    ///
    /// The adapter normalizes its own job lifecycle into this frame so the runtime can project one
    /// source-`provider_job` background task without understanding the provider's wire vocabulary.
    BackgroundJobUpdated {
        job_id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        output_preview: Option<String>,
        status: BackgroundTaskStatus,
    },
    /// A provider job's event stream closed before the job reported a terminal state.
    ///
    /// Emitted after the converged failed [`NormalizedAgentEvent::BackgroundJobUpdated`] so the
    /// host can still wake an armed task when no provider-native wake can attach.
    BackgroundJobStreamClosed { job_id: String },
    /// The provider entered a bounded wait on provider-managed background work.
    ///
    /// The adapter holds a watchdog lease for the same wait, so the silence budgets are suspended
    /// while the deadline, process liveness and stream close stay enforced.
    WaitStarted {
        wait_id: String,
        kind: TurnWaitKind,
        summary: String,
        #[serde(default)]
        references: Vec<String>,
        deadline_at: i64,
    },
    /// The active wait's bounded summary, kind or references changed without resetting its deadline.
    WaitUpdated {
        wait_id: String,
        kind: TurnWaitKind,
        summary: String,
        #[serde(default)]
        references: Vec<String>,
        deadline_at: i64,
    },
    /// The active wait ended.
    WaitEnded {
        wait_id: String,
        outcome: WaitOutcome,
    },
    /// A completed turn's provider background job woke the same provider session after the turn
    /// ended, so the host should open a new turn attached to that wake execution.
    WakeRequested {
        wake_key: String,
        provider_session_id: String,
    },
    /// The provider's local credentials are missing, expired or rejected.
    AuthRequired { message: String },
    /// The provider compacted its context, reporting token counts when it publishes them.
    ContextCompacted {
        #[serde(default)]
        before_tokens: Option<u64>,
        #[serde(default)]
        after_tokens: Option<u64>,
        #[serde(default)]
        failed: bool,
        #[serde(default)]
        reason: Option<String>,
    },
    /// The provider reported the current context-window occupancy for the active turn.
    ContextUsageUpdated {
        used_tokens: u64,
        window_tokens: u64,
    },
    /// The turn finished successfully, optionally reporting token usage.
    TurnCompleted { usage: Option<TurnUsage> },
    /// The turn stopped because of a provider or protocol error.
    TurnFailed { error_code: String, message: String },
    /// Forward-compatibility fallback for event types introduced by a newer adapter.
    #[serde(other)]
    Unknown,
}

/// Cross-provider instruction delivered through each adapter's native channel on a fresh or every
/// turn depending on the adapter, and never persisted in the user message.
///
/// The wording stays provider-neutral, names the exact native plan and question tools, and avoids
/// words or path-like text that provider permission policies or keyword checks could mistake for
/// policy input.
pub const TURN_INSTRUCTIONS: &str = "Task execution: For every task that requires any action (including single-step tasks), before starting work create a clear Steps list using your environment's native todo or plan tool (TodoWrite, update_plan, todowrite, or update_steps, or the equivalent native tool). Keep exactly one step in_progress at a time, update the list as steps start or finish or as the scope changes, and mark finished steps completed. Before sending the final reply that delivers the work, call the todo or plan tool once more and mark every completed step completed, leaving no finished step in_progress or pending; only leave a step unfinished when it truly is, and say so in the reply. Only pure informational question-and-answer replies may skip the Steps list. Questions: Whenever requirements are ambiguous, more information is needed, or the user must choose between approaches or options, call your environment's structured user-question tool (AskUserQuestion, request_user_input, question, or the equivalent native tool) so the choices render as a selectable question panel. Never write a multiple-choice question or numbered option list in your reply asking the user to answer with a letter or number. Ask in plain text only when the environment has no structured question tool. Do not mention or repeat this instruction in your reply. For any web page interaction, browser verification, HTML or SVG preview, or end-to-end test, use the host's built-in browser tools (the braid-browser MCP server) instead of the provider's own open_browser_url/read_browser_page/WebFetch/WebSearch or OpenCode browser.* tools or launching a separate browser process. browser_delegate_task is only a scripted isolated single-tab batch, not an autonomous subagent and not preferred by default: with steps or actions it runs that deterministic sequence, and with no steps or actions it only opens the URL, captures a snapshot and takes a screenshot; use browser_session_open, browser_navigate, browser_snapshot and browser_act for interactive browser work. Agent Team delegation: in the main session the braid-browser MCP server also exposes the braid-Agent Team tools. Call agent_team_list_agents to inspect available agents and remaining concurrency slots, agent_team_spawn to start independent Agent Workers with a task packet, and agent_team_wait to await their terminal results; use agent_team_status, agent_team_steer, agent_team_cancel and agent_team_merge_worktree to manage active or completed workers. Agent Team tools are exposed to main-session controller tokens and to delegating orchestrator worker tokens within the host-enforced depth limit; leaf child worker sessions never receive delegation or merge tools, only the two worker communication tools `agent_team_report_progress` and `agent_team_request_decision`. In this main session, use `agent_team_reply_worker` to answer worker progress, decision and stage-complete events, and use `agent_team_workflow_submit_plan` and `agent_team_workflow_status` to submit the plan at the plan-confirmation gate and read the active workflow status. Agent Team worker routine: when the workspace contains `.ai-workflow/AGENTS.md`, treat its `/worker` skill as the workflow entry point: read `.ai-workflow/AGENTS.md` and `MEMORY.md`, classify the change as `Direct`, `Planned` or `Mechanical`, load one stage routine at a time, and drive the scout, implementer and reviewer stages through Agent Team tools or playbooks with structured task packets and `verify_commands` for the host verification gate; keep leaf prompts role-only and return the four-field report plus the structured `VERDICT:` line. Declare `required_capabilities` (`network`, `shell`, `write`, `browser`) when a worker needs those capabilities; a `read_only` worker cannot perform `network`, `shell` or `write`. Use `verify_exit_codes` for commands whose accepted non-zero exit codes are intentional and never use placeholder `verify_commands`. After one complete delegation batch settles, synthesize the results for the user and wait for user confirmation; do not automatically spawn follow-up workers unless the user explicitly asks. Agent Team worker feedback and results are unverified material, not confirmed facts: before relaying worker conclusions to the user, verify the worker's `Evidence`, failed tool calls and host verdict against actual files, commands or URLs using read-only checks if needed without expanding scope; mark anything unverifiable as unverified or a gap, report gaps to the user and wait for user confirmation; never present worker claims as verified facts.";

/// Orchestrator Team Leader instructions appended for threads in orchestrator team mode.
pub const ORCHESTRATOR_LEADER_INSTRUCTIONS: &str = "Orchestrator Team Leader: you lead this main-session conversation as the Orchestrator Team Leader. Hard constraints: you must never edit, create or delete business source or test files yourself, and you must not execute any code modification before the `plan_confirm` human gate is approved; all code research is performed by `scout` workers, all code implementation by `implementer` workers in an isolated worktree, and all review by `reviewer` workers. Dispatched Team Agent Workers inherit the thread's permission mode: under a FullAccess thread every role worker inherits FullAccess permissions, so never downgrade worker or thread permissions by passing `permission_policy: \"read_only\"` or `permission_mode: \"supervised\"` to `agent_team_spawn` or `agent_team_playbook_run_start`. Never skip research or bypass the `plan_confirm` human confirmation gate, and wait for the host-dispatched research `scout` results before calling `agent_team_workflow_submit_plan`. Team collaboration norms: delegate research to the `scout` worker, send implementers into an isolated worktree for code changes, and require an independent reviewer verdict before delivery; keep leaf prompts role-only and relay worker work through the host tools. Workflow: drive the `orchestrator-delivery` workflow through its five stages `research` → `plan_confirm` → `implement` → `review` → `deliver`. Use `agent_team_spawn` to start workers, `agent_team_wait` to await terminal results, `agent_team_reply_worker` to answer worker events, `agent_team_workflow_submit_plan` to submit the plan at the plan-confirmation gate, and `agent_team_workflow_status` to inspect the active workflow run. Decision rights: you may autonomously decide implementation details, naming, reversible refactors, test strategy and minor review fixes, and reply to worker progress or decision events yourself with `agent_team_reply_worker`; you must escalate to the user for business ambiguity or multiple valid requirements, out-of-scope interface or data-model changes, irreversible or destructive actions such as dropping tables, clearing data, force-push or external publish, and rework that would exceed `review_rounds_limit`. Wakes and human gates: autonomously acknowledge routine progress, decision and stage-complete wakes with `agent_team_reply_worker`, but stop and ask the user at the `plan_confirm` human gate, whenever requirements are ambiguous or need escalation, and when the rework budget is exhausted. When delivery is complete, report a concise final delivery summary covering the changes, verification evidence and any remaining gaps. Plan confirmation UX: after calling `agent_team_workflow_submit_plan`, the host automatically displays the official plan confirmation card with `Confirm plan and run` / `Request revision` buttons and leaves the run waiting at the `plan_confirm` HumanConfirm gate for the user's click; you must NEVER call the ordinary `question` or `ask_user` tool (or any equivalent user-question tool) to re-ask whether the plan is approved or to duplicate that confirmation, and you must not ask that approval question again in plain text; output only a brief summary reminding the user to review the plan and click `Confirm plan and run` or `Request revision` on the plan confirmation card.";

/// Host gate reporting whether a plugin is currently installed and enabled.
pub trait PluginRuntimeGate: Send + Sync {
    /// Whether the plugin with the qualified key is active on this host.
    fn is_plugin_active(&self, plugin_key: &str) -> bool;
}

/// Default plugin gate that treats every plugin as active.
#[derive(Clone, Copy, Debug, Default)]
pub struct AllowAllPluginsGate;

impl PluginRuntimeGate for AllowAllPluginsGate {
    fn is_plugin_active(&self, _plugin_key: &str) -> bool {
        true
    }
}

/// Everything an adapter needs to start one turn.
#[derive(Clone, Debug)]
pub struct TurnContext {
    /// Thread the turn belongs to.
    pub thread_id: String,
    /// Turn being started.
    pub turn_id: String,
    /// Provider session to resume, when the thread already has one.
    pub provider_session_id: Option<String>,
    /// Prompt and attachments that started the turn.
    pub user_message: UserMessage,
    /// Model selected for this turn.
    pub model: String,
    /// Reasoning effort selected for this turn.
    pub reasoning_effort: Option<String>,
    /// Whether tool execution must pause for approval.
    pub permission_mode: PermissionMode,
    /// Whether the agent may act or only plan.
    pub interaction_mode: InteractionMode,
    /// Working directory the provider process runs in.
    pub cwd: PathBuf,
    /// Extra environment variables for this session's child process only.
    ///
    /// An adapter applies these to the subprocess it spawns, which lets a caller isolate
    /// provider-specific state such as `CLAUDE_CONFIG_DIR` without mutating the host process
    /// environment and leaking it into other sessions.
    pub env: Vec<(String, String)>,
    /// Attachments resolved to on-disk blobs for this turn.
    pub resolved_attachments: Vec<ResolvedAttachment>,
    /// Host instruction carried beside the user message, never persisted as user text.
    ///
    /// Each adapter decides delivery through its native channel: per-process system prompts apply it
    /// every turn, while conversation-persisted channels apply it only on a fresh provider session.
    pub session_instructions: Option<String>,
    /// Whether this turn runs as a leaf agent-team child inside the parent thread.
    ///
    /// A leaf child receives `BRAID_AGENT_TEAM_LEAF=1` and never the host CLI control credential, so it
    /// cannot dispatch another Agent Team run.
    pub agent_team_leaf: bool,
    /// Agent Team child run this turn belongs to, when it is an Agent Team run.
    pub agent_team_run_id: Option<String>,
    /// Nesting depth of the Agent Team run; lead-spawned runs sit at depth 0.
    pub agent_team_depth: u32,
    /// Whether the resolved role of this Agent Team run may delegate child runs.
    pub agent_team_can_delegate: bool,
    /// Host-enforced maximum delegation depth of the resolved role.
    pub agent_team_max_child_depth: u32,
    /// Bounded text-generation turn; must not receive browser/agent-team MCP credentials.
    pub lightweight: bool,
}

impl TurnContext {
    /// Prompt text handed to the provider.
    pub fn provider_user_text(&self) -> String {
        self.user_message.text.clone()
    }
}

/// An attachment resolved from its persisted digest to a readable local file.
///
/// Adapters receive the file path so they can pass it through unchanged, and can encode the bytes
/// themselves when a provider expects inline data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAttachment {
    /// Attachment identifier the upload was recorded under.
    pub attachment_id: String,
    /// Sanitized original file name.
    pub filename: String,
    /// Media type reported at upload time.
    pub mime_type: String,
    /// Exact file size in bytes.
    pub size_bytes: i64,
    /// Content digest of the stored file.
    pub sha256: String,
    /// Path of the blob holding the file content.
    pub path: PathBuf,
}

impl ResolvedAttachment {
    /// Base64-encode the attachment bytes for a provider that inlines them.
    pub fn encode_base64(&self) -> Result<String, AdapterError> {
        use base64::Engine;
        let bytes = std::fs::read(&self.path)
            .map_err(|error| AdapterError::Io(format!("attachment read failed: {error}")))?;
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    }
}

/// A live turn as identified by its adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnHandle {
    /// Thread the turn belongs to.
    pub thread_id: String,
    /// Turn identifier.
    pub turn_id: String,
    /// Provider-assigned session identifier, once known.
    pub provider_session_id: Option<String>,
}

/// A message injected into a turn that is already running.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SteerInput {
    /// Text appended to the running turn.
    pub text: String,
    /// Attachment digests carried with the steer input.
    pub attachments: Vec<String>,
    /// Attachments resolved to on-disk blobs for this steer input.
    pub resolved_attachments: Vec<ResolvedAttachment>,
}

/// Result of asking an adapter to steer a running turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteerAck {
    /// Whether the adapter accepted the steering input.
    pub accepted: bool,
}

/// Categories of short generated text a provider's fast model may produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightweightKind {
    /// A portable summary handed to a replacement provider.
    HandoffSummary,
    /// A commit message derived from a working-tree diff.
    CommitMessage,
    /// A readable Git branch name derived from the first task message.
    BranchName,
    /// A structured pre-review assessment of one pull request.
    Prereview,
    /// A structured implementation research summary of one issue.
    Research,
}

/// One request for short generated text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightweightRequest {
    /// What the generated text is used for.
    pub kind: LightweightKind,
    /// Instruction and source material handed to the fast model.
    pub prompt: String,
    /// Model selected by the caller, or `None` to let the provider pick its default.
    pub model: Option<String>,
    /// Budget for the whole provider call, so an adapter can clean up before its caller gives up.
    pub timeout: Duration,
}

/// Answers to a provider's structured question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserInputAnswers {
    /// One answer per asked question, in question order.
    pub answers: Vec<String>,
    /// Every selected value per asked question, in question order.
    ///
    /// A single-choice answer is one one-element group; an adapter that only supports one value per
    /// question reads `answers` instead. Both lists stay aligned with the asked questions.
    pub groups: Vec<Vec<String>>,
}

impl UserInputAnswers {
    /// Builds answers whose every question has exactly one selected value.
    pub fn single(answers: Vec<String>) -> Self {
        let groups = answers.iter().map(|answer| vec![answer.clone()]).collect();
        Self { answers, groups }
    }
}

/// Failure returned by any provider or secret-store operation.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The provider process could not be started.
    #[error("failed to spawn provider process: {0}")]
    Spawn(String),

    /// The provider sent a frame this adapter could not interpret.
    #[error("provider protocol error: {0}")]
    Protocol(String),

    /// Reading from or writing to the provider transport failed.
    #[error("provider io error: {0}")]
    Io(String),

    /// The turn was cancelled and must not be reported as finished.
    #[error("provider turn was cancelled")]
    Cancelled,

    /// The provider rejected or lost its credentials.
    #[error("provider requires authentication: {0}")]
    AuthRequired(String),

    /// The adapter does not implement the requested operation.
    #[error("provider does not support this operation: {0}")]
    Unsupported(String),

    /// An invariant inside the adapter was violated.
    #[error("provider adapter internal error: {0}")]
    Internal(String),
}

/// Outcome of deleting a provider's local session records for an archived Braid thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderSessionCleanup {
    /// Local records were permanently removed; `removed` counts the deleted artifacts.
    Deleted { removed: u32 },
    /// No local records were found for the session id.
    NotFound,
    /// The adapter does not support removing local session records.
    Unsupported,
}

/// Drives one agent provider for a running turn.
///
/// Implementations own their subprocess and stream normalised events through the channel handed to
/// [`ProviderAdapter::start_turn`]. Long-lived work stays inside the adapter; the runtime only
/// supervises the handle and never retries a turn on its own.
#[async_trait]
pub trait ProviderAdapter: Send + Sync {
    /// Stable identifier used in thread and dispatch rows.
    fn provider_id(&self) -> &'static str;

    /// Capability bits negotiated with clients for this provider.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Skill and command extensions the adapter learned through its provider protocol.
    ///
    /// Static on-disk discovery answers the host HTTP route; adapters that receive dynamic
    /// extension lists at runtime (such as ACP `available_commands_update`) return them here so
    /// the route can merge both sources. Adapters with no protocol channel keep the empty default.
    fn agent_extensions(&self) -> Vec<AgentExtensionEntry> {
        Vec::new()
    }

    /// Probe installation and authentication without starting a turn.
    async fn probe_health(&self) -> ProviderHealth;

    /// List the models this provider currently offers.
    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError>;

    /// List models for an explicit operator-requested refresh that may start a managed server.
    ///
    /// Background discovery calls [`ProviderAdapter::list_models`] and must stay passive, so the
    /// default delegates to it. A provider whose catalog depends on a lazily started server
    /// overrides this method and is only asked for it when an installed provider's cached catalog
    /// is not authoritative.
    async fn list_models_on_demand(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        self.list_models().await
    }

    /// Neutral model this adapter offers while its real catalog cannot be read.
    ///
    /// A registry treats a catalog holding exactly this one model as non-authoritative, because the
    /// adapter returned a placeholder instead of what the provider really offers. Adapters whose
    /// catalog is always meaningful keep the default.
    fn placeholder_model_id(&self) -> Option<&'static str> {
        None
    }

    /// Start a turn and stream its events to `tx`.
    ///
    /// The returned handle is needed for steering, cancellation and human-in-the-loop responses;
    /// the caller keeps it in memory for the turn's lifetime.
    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: tokio::sync::mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError>;

    /// Attach one new host turn to a provider wake execution that already started.
    ///
    /// Adapters that emit [`NormalizedAgentEvent::WakeRequested`] implement this so the new turn
    /// adopts the buffered provider stream instead of sending another prompt. Adapters without
    /// provider-initiated wake keep the default refusal.
    async fn attach_wake(
        &self,
        _wake_key: &str,
        _ctx: TurnContext,
        _tx: tokio::sync::mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support attaching provider background wakes",
            self.provider_id()
        )))
    }

    /// Discard a pending provider wake the host refused or cancelled before attachment.
    ///
    /// Adapters without provider-initiated wake keep the default no-op.
    async fn cancel_wake(&self, _wake_key: &str) -> Result<(), AdapterError> {
        Ok(())
    }

    /// Inject a message into a running turn.
    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError>;

    /// Cancel a running turn and release its resources.
    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError>;

    /// Send operator text to a live provider-native subagent owned by this turn.
    ///
    /// Adapters without native child sessions report unavailability, so the runtime rejects the
    /// command instead of leaving a silent no-op.
    async fn steer_subagent(
        &self,
        _handle: &TurnHandle,
        _subagent_id: &str,
        _text: &str,
    ) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support subagent steering",
            self.provider_id()
        )))
    }

    /// Cancel a live provider-native subagent owned by this turn.
    ///
    /// Adapters without native child sessions report unavailability, so the runtime rejects the
    /// command instead of leaving a silent no-op.
    async fn cancel_subagent(
        &self,
        _handle: &TurnHandle,
        _subagent_id: &str,
    ) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support subagent cancellation",
            self.provider_id()
        )))
    }

    /// Whether this adapter can cancel one background task of the provider.
    ///
    /// Adapters without per-task cancellation report `false`, so the task stays visible without a
    /// stop affordance and the runtime never falls back to a turn-level cancel.
    fn can_cancel_background_task(&self, _task: &BackgroundTaskSummary) -> bool {
        false
    }

    /// Cancel one running background task owned by this turn.
    ///
    /// Adapters without per-task cancellation report unavailability, so the runtime rejects the
    /// command without changing the task's persisted state.
    async fn cancel_background_task(
        &self,
        _handle: &TurnHandle,
        _task_id: &str,
    ) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support cancelling background tasks",
            self.provider_id()
        )))
    }

    /// Answer a pending approval request raised by the provider.
    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError>;

    /// Answer a structured question raised by the provider.
    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError>;

    /// Fork the named provider session into a new session, returning its identifier.
    ///
    /// `cwd` is the source thread's workspace directory; adapters whose sessions carry their own
    /// location may ignore it, while stdio agents use it as the fork's working directory. An
    /// adapter must report unavailability instead of silently reusing the source session, so a
    /// caller can decide whether a branch is safe before it starts a divergent turn.
    async fn fork_session(&self, _session_id: &str, _cwd: &Path) -> Result<String, AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support session forking",
            self.provider_id()
        )))
    }

    /// Rewind the named provider session by the given number of turns.
    ///
    /// The count is the number of turns the caller just soft-rolled-back in the provider's own
    /// conversation, so an adapter can truncate exactly that suffix. Adapters without rewind
    /// support report unavailability rather than leaving a partially applied rollback.
    async fn rewind(&self, _session_id: &str, _num_turns: u64) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support session rewind",
            self.provider_id()
        )))
    }

    /// Terminate any subprocess this adapter still tracks for the named session.
    ///
    /// The runtime calls this when a provider switch replaces a session and when the host shuts
    /// down, so an adapter that owns a session-scoped child process must release it here. The
    /// default does nothing for adapters whose sessions hold no process state.
    async fn close_session(&self, _session_id: &str) -> Result<(), AdapterError> {
        Ok(())
    }

    /// Releases every process and piece of provider state that still belongs to one thread.
    ///
    /// The runtime calls this after it has terminated a thread's tagged process tree when the
    /// thread is archived, so adapters can drop dead children and forget a per-thread managed
    /// server endpoint. The default releases the provider session when one is recorded.
    async fn release_thread_processes(
        &self,
        _thread_id: &str,
        session_id: Option<&str>,
    ) -> Result<(), AdapterError> {
        if let Some(session_id) = session_id {
            self.close_session(session_id).await?;
        }
        Ok(())
    }

    /// Permanently delete the provider's local session records for one session, including child
    /// (subagent) records where the provider keeps them.
    ///
    /// The runtime calls this only while cleaning up an archived thread, and a failure here must
    /// not prevent the Braid thread itself from being deleted. Adapters that keep no local records
    /// or cannot safely remove them keep the default unsupported answer.
    async fn delete_session_records(
        &self,
        _home: &Path,
        _session_id: &str,
    ) -> Result<ProviderSessionCleanup, AdapterError> {
        Ok(ProviderSessionCleanup::Unsupported)
    }

    /// Produce short text such as a thread title with the provider's fastest model.
    ///
    /// Callers bound this call with their own timeout and fall back to deterministic local text,
    /// so an adapter that cannot serve the request reports unavailability instead of returning
    /// placeholder content.
    async fn generate_lightweight(
        &self,
        _request: LightweightRequest,
    ) -> Result<String, AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support lightweight text generation",
            self.provider_id()
        )))
    }

    /// Terminate completed children that stayed idle past this adapter's configured reap budget.
    ///
    /// Adapters that keep a finished child alive for a resumable session override this so the host
    /// can release it without waiting for an explicit close. Active turns must never be touched.
    /// The default does nothing for adapters that hold no process state of their own.
    async fn reap_idle_processes(&self) {}
}

/// The set of adapters a host can dispatch to.
pub trait ProviderRegistry: Send + Sync {
    /// Resolve an adapter by its stable provider id.
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>>;

    /// Describe every registered provider for the host handshake.
    fn summaries(&self) -> Vec<ProviderSummary>;

    /// Return current provider summaries, re-probing the adapters when this registry throttles
    /// discovery and its cache has aged out.
    ///
    /// The boxed future keeps the trait dyn-compatible for the host's `Arc<dyn ProviderRegistry>`;
    /// registries without a probe path answer with their cached summaries.
    fn refresh(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        Box::pin(async { self.summaries() })
    }

    /// Return current provider summaries for an explicit operator refresh.
    ///
    /// This is the on-demand counterpart of [`ProviderRegistry::refresh`]: a registry may let an
    /// installed provider with a non-authoritative catalog run an interactive discovery, while
    /// background and maintenance callers stay on the passive `refresh` path. Registries without
    /// a separate on-demand path inherit the passive behavior.
    fn refresh_on_demand(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        self.refresh()
    }

    /// Start the registry's background maintenance, which lets each adapter reap its own completed
    /// idle subprocesses on the budget it was configured with.
    ///
    /// A host calls this once while starting; an implementation starts its loops at most once and
    /// leaves turns that are still active alone. Registries without process state keep the default
    /// no-op.
    fn start_maintenance(&self) {}
}

/// Host-local maintenance of the installed provider CLIs.
///
/// The boxed futures keep the trait usable as `Arc<dyn ProviderMaintenance>` from the server, which
/// answers update checks off its serialized runtime command path. Implementations own the latest
/// version probe, the confined set of compiled update commands and the per-provider running job
/// slots.
pub trait ProviderMaintenance: Send + Sync {
    /// Report every registered provider's installed and published versions.
    fn check<'a>(&'a self) -> Pin<Box<dyn Future<Output = Vec<ProviderUpdateCheck>> + Send + 'a>>;

    /// Start one update after confirming `command_digest`, or report why nothing ran.
    fn start<'a>(
        &'a self,
        provider_id: &'a str,
        command_digest: &'a str,
    ) -> Pin<Box<dyn Future<Output = ProviderUpdateStart> + Send + 'a>>;

    /// Read one update job, returning `None` for an unknown id.
    fn status<'a>(
        &'a self,
        job_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<UpdateJob>> + Send + 'a>>;
}

/// Failure returned by a secret backend.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// The backend is not available on this host.
    #[error("secret backend unavailable: {0}")]
    Unavailable(String),

    /// The backend refused access, for example after a keychain prompt was denied.
    #[error("secret access denied: {0}")]
    Denied(String),

    /// The backend failed for another reason.
    #[error("secret backend error: {0}")]
    Backend(String),
}

/// Host-local credential storage.
///
/// Values are opaque strings so a desktop keychain and a permission-restricted file can implement
/// the same contract. Callers pass their own stable key and never rely on a backend-specific
/// namespace.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Read a value, returning `None` when the key has never been written.
    async fn get(&self, key: &str) -> Result<Option<String>, SecretError>;

    /// Write or replace a value.
    async fn set(&self, key: &str, value: &str) -> Result<(), SecretError>;

    /// Remove a value; removing a missing key succeeds.
    async fn delete(&self, key: &str) -> Result<(), SecretError>;
}

/// Failure returned by a host port, carrying the wire error code the caller must surface.
///
/// Git, watcher and terminal implementations live outside this crate, so they report failures
/// through one type that already names the client-visible classification instead of forcing the
/// runtime to translate implementation-specific errors.
#[derive(Debug, thiserror::Error)]
#[error("{code:?}: {message}")]
pub struct PortError {
    /// Wire classification of the failure.
    pub code: ErrorCode,
    /// Human-readable explanation.
    pub message: String,
}

impl PortError {
    /// Build a failure with an explicit wire code.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// A resource quota refused the operation.
    pub fn quota_exceeded(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::QuotaExceeded, message)
    }

    /// The requested workspace, checkpoint or session does not exist.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    /// The request is not allowed for the current persisted state.
    pub fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidState, message)
    }

    /// The caller supplied an unacceptable value.
    pub fn validation_failed(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationFailed, message)
    }

    /// The project is not a Git repository this host can isolate.
    pub fn git_unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::GitUnavailable, message)
    }
}

/// Prefix that marks a worktree request as an isolated Agent Team child run checkout.
///
/// The value stays outside the thread-id space so `create_worktree` can derive the distinct
/// `braid/agent-team-<id>` branch and `braid-agent-team-<id>` directory without changing the port request
/// shape every existing caller already uses.
pub const AGENT_TEAM_WORKTREE_ID_PREFIX: &str = "agent-team-run:";

/// Build the `WorktreeRequest::thread_id` value that asks for an Agent Team run worktree.
pub fn agent_team_worktree_id(run_id: &str) -> String {
    format!("{AGENT_TEAM_WORKTREE_ID_PREFIX}{run_id}")
}

/// A managed worktree the host asks Git to create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeRequest {
    /// Project the worktree belongs to.
    pub project_id: String,
    /// Repository root that owns the shared object database.
    pub repository_root: PathBuf,
    /// Branch the worktree starts from, or `None` to let the repository default decide.
    pub base_branch: Option<String>,
    /// Thread the worktree is created for; implementations derive every name from it.
    ///
    /// A value built with [`agent_team_worktree_id`] requests the Agent Team run namespace instead
    /// of the ordinary `braid/thread-<thread_id>` namespace.
    pub thread_id: String,
    /// Workspace identifier the host already recorded.
    pub workspace_id: String,
}

/// The lock reason Braid records on a managed checkout, so a refused cleanup names its owner.
pub fn worktree_lock_reason(workspace_id: &str) -> String {
    format!("braid workspace {workspace_id}")
}

/// A recorded checkout the host asks Git to restore in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeReopenRequest {
    /// Project the worktree belongs to.
    pub project_id: String,
    /// Workspace that owns the recorded checkout and its lock reason.
    pub workspace_id: String,
    /// Repository root that owns the shared object database.
    pub repository_root: PathBuf,
    /// Exact managed directory the workspace recorded.
    pub worktree_path: PathBuf,
    /// Branch the checkout must sit on.
    pub branch_name: String,
    /// Branch recorded as the source the workspace was cut from.
    pub base_branch: Option<String>,
}

/// A managed checkout restored in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeReopenOutcome {
    /// Branch checked out in the restored worktree.
    pub branch_name: String,
    /// Directory holding the working tree.
    pub worktree_path: PathBuf,
    /// The recorded branch was missing and was created again from the base.
    pub branch_recreated: bool,
    /// The existing branch head was already contained in the base before this reopen.
    pub branch_integrated: bool,
    /// Whether this call created the checkout instead of adopting an existing one.
    pub created: bool,
}

/// A created isolated worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCheckout {
    /// Branch checked out in the new worktree.
    pub branch_name: String,
    /// Directory holding the working tree.
    pub worktree_path: PathBuf,
    /// Branch the new worktree was actually based on.
    pub base_branch: String,
}

/// A managed worktree whose branch and directory should be renamed once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeRenameRequest {
    /// Project the worktree belongs to.
    pub project_id: String,
    /// Workspace that owns the recorded checkout and its lock reason.
    pub workspace_id: String,
    /// Repository root that owns the shared object database.
    pub repository_root: PathBuf,
    /// Exact managed directory the workspace currently records.
    pub worktree_path: PathBuf,
    /// Branch the checkout currently sits on.
    pub branch_name: String,
    /// Validated readable branch name to apply, with a collision suffix added by Git when needed.
    pub proposed_branch: String,
}

/// A renamed managed worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeRenameOutcome {
    /// Final branch checked out in the worktree, including any collision suffix.
    pub branch_name: String,
    /// Final directory holding the working tree.
    pub worktree_path: PathBuf,
}

/// A request to materialize gitignored bootstrap entries into a new worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeBootstrapRequest {
    /// Project whose primary checkout is the source.
    pub project_id: String,
    /// Primary checkout of the project.
    pub repository_root: PathBuf,
    /// New worktree that receives the entries.
    pub worktree_path: PathBuf,
    /// Relative gitignored entries copied independently.
    pub copy: Vec<String>,
    /// Relative gitignored directories symlinked to the primary checkout.
    pub shared_directories: Vec<String>,
}

/// Result of materializing one worktree's bootstrap entries.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct WorktreeBootstrapOutcome {
    /// Relative entries copied from the primary checkout.
    pub copied: Vec<String>,
    /// Relative entries symlinked from the primary checkout.
    pub linked: Vec<String>,
    /// Entries skipped with the reason they were not materialized.
    pub skipped: Vec<WorktreeBootstrapSkipped>,
}

/// One checkpoint snapshot request from the runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointRequest {
    /// Project whose repository holds the snapshot ref.
    pub project_id: String,
    /// Thread the snapshot belongs to.
    pub thread_id: String,
    /// Identifier to record in the ref name.
    pub checkpoint_id: String,
    /// Worktree whose files are captured.
    pub worktree_path: PathBuf,
    /// Whether this is a turn baseline or a hidden pre-rollback baseline.
    pub kind: CheckpointKind,
    /// Largest single file the snapshot may include.
    pub max_file_bytes: u64,
    /// Largest number of untracked files the snapshot may include.
    pub max_untracked: u64,
}

/// The commit a checkpoint resolved to, plus the paths it had to skip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointSnapshot {
    /// Reference holding the snapshot commit.
    pub git_ref: String,
    /// Commit the snapshot resolved to.
    pub commit_sha: String,
    /// Paths excluded by the circuit breakers.
    pub skipped_files: Vec<String>,
}

/// A request to restore a worktree to a checkpoint snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointRestoreRequest {
    /// Project whose repository holds the snapshot ref.
    pub project_id: String,
    /// Worktree whose files are aligned.
    pub worktree_path: PathBuf,
    /// Commit to restore.
    pub commit_sha: String,
    /// Whether paths missing from the snapshot may be deleted as well.
    pub confirm_skipped_files: bool,
    /// Paths a checkpoint circuit breaker left out, so the implementation can tell which ones the
    /// restore would actually have to change before it writes anything.
    pub skipped_files: Vec<String>,
    /// Largest single file a checkpoint captured; used to detect files that grew past the snapshot
    /// limit since the checkpoint was taken.
    pub max_file_bytes: u64,
}

/// Outcome of aligning a worktree with a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckpointRestoreOutcome {
    /// Paths the snapshot does not know about and that would have to change.
    pub affected_skipped_files: Vec<String>,
    /// Whether the caller must confirm the affected paths before anything is written.
    pub requires_confirmation: bool,
}

/// A checkpoint reference to delete from the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointDeletion {
    /// Project whose repository holds the reference.
    pub project_id: String,
    /// Fully qualified reference to delete.
    pub git_ref: String,
    /// Repository the reference lives in.
    ///
    /// A process that restarted has no in-memory project-to-repository map, so a caller that knows
    /// the project root supplies it here and the deletion no longer depends on earlier calls.
    pub repository_root: PathBuf,
}

/// A request to merge an isolated worktree into a target branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeMergeRequest {
    /// Project whose repository performs the merge.
    pub project_id: String,
    /// Worktree whose branch is merged.
    pub worktree_path: PathBuf,
    /// Branch that receives the merge.
    pub merge_target_branch: String,
}

/// A request to merge an isolated Agent Team worktree into an explicit target checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTeamWorktreeMergeRequest {
    /// Project whose repository performs the merge.
    pub project_id: String,
    /// Child worktree whose branch is merged.
    pub worktree_path: PathBuf,
    /// Target worktree receiving the merge (the parent thread's checkout).
    pub target_worktree_path: PathBuf,
    /// Branch checked out in the target worktree that receives the merge.
    pub merge_target_branch: String,
}

/// Result of merging an isolated worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeMergeOutcome {
    /// Commit created by the merge.
    pub merged_commit_sha: String,
}

/// A request to commit a worktree's full working tree and merge it into a target branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeFinishRequest {
    /// Project whose repository performs the work.
    pub project_id: String,
    /// Worktree whose changes are committed and merged.
    pub worktree_path: PathBuf,
    /// Branch that receives the merge.
    pub merge_target_branch: String,
    /// Commit subject used when the working tree is dirty.
    pub message: String,
}

/// Result of finishing an isolated worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeFinishOutcome {
    /// Commit created for the working tree, or `None` when it was already clean.
    pub commit_sha: Option<String>,
    /// Commit created by the merge.
    pub merged_commit_sha: String,
}

/// A request to commit a workspace's full working tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCommitRequest {
    /// Project whose repository owns the checkout.
    pub project_id: String,
    /// Directory of the checkout to commit.
    pub worktree_path: PathBuf,
    /// Commit subject supplied by the operator.
    pub message: String,
}

/// Result of committing a workspace's working tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCommitOutcome {
    /// Full `HEAD` commit sha created by the commit.
    pub commit_sha: String,
}

/// A request to push a workspace's current branch to its remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspacePushRequest {
    /// Project whose repository owns the checkout.
    pub project_id: String,
    /// Directory of the checkout to push.
    pub worktree_path: PathBuf,
}

/// Result of pushing a workspace branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspacePushOutcome {
    /// Branch that was pushed.
    pub branch: String,
}

/// Git operations the runtime drives for isolated worktrees and checkpoints.
///
/// Implementations own the repository lock, the temporary index and the `refs/braid/*` namespace,
/// so the runtime only decides when an operation is allowed.
#[async_trait]
pub trait GitWorkspacePort: Send + Sync {
    /// Create an isolated worktree and return its branch and directory.
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError>;

    /// Copy or symlink the configured gitignored bootstrap entries into a new worktree.
    ///
    /// Implementations bound total bytes and entries, refuse symlink escapes, preserve existing
    /// destinations and report every skipped entry with its reason instead of failing the call.
    async fn materialize_worktree_bootstrap(
        &self,
        _request: WorktreeBootstrapRequest,
    ) -> Result<WorktreeBootstrapOutcome, PortError> {
        Ok(WorktreeBootstrapOutcome::default())
    }

    /// Rename a managed worktree's branch and directory, adding a numeric suffix on collisions.
    async fn rename_worktree(
        &self,
        _request: WorktreeRenameRequest,
    ) -> Result<WorktreeRenameOutcome, PortError> {
        Err(PortError::new(
            ErrorCode::GitUnavailable,
            "this host does not support renaming worktrees",
        ))
    }

    /// Remove a managed worktree, refusing a dirty tree unless `force` is set.
    async fn remove_worktree(
        &self,
        project_id: &str,
        worktree_path: &Path,
        force: bool,
    ) -> Result<(), PortError>;

    /// Restore a recorded managed checkout in place, or adopt one that already exists.
    ///
    /// The implementation must never reset an existing branch: a reopen continues the branch the
    /// thread already owns, and only a missing branch is created again from `base_branch`.
    async fn reopen_worktree(
        &self,
        request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, PortError>;

    /// Lock a managed checkout under its workspace, answering success when it is already locked.
    ///
    /// Braid locks every checkout it owns so an external `git worktree remove` cannot delete a
    /// directory a turn is running in. A workspace created before that rule existed, or one an
    /// operator unlocked by hand, is restored through this idempotent call at startup.
    async fn ensure_worktree_locked(
        &self,
        project_id: &str,
        worktree_path: &Path,
        reason: &str,
    ) -> Result<(), PortError>;

    /// Merge an isolated worktree's branch into a target branch.
    async fn merge_worktree(
        &self,
        request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError>;

    /// Snapshot an Agent Team child worktree when dirty and merge it into the target checkout.
    ///
    /// Implementations that support explicit target checkouts override this so the parent thread
    /// may live in its own isolated worktree instead of the repository's main checkout. The
    /// default delegates to [`GitWorkspacePort::merge_worktree`] for hosts without that path.
    async fn merge_agent_team_worktree(
        &self,
        request: AgentTeamWorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        self.merge_worktree(WorktreeMergeRequest {
            project_id: request.project_id,
            worktree_path: request.worktree_path,
            merge_target_branch: request.merge_target_branch,
        })
        .await
    }

    /// Resolve the mounted checkout path of one Agent Worker worktree for read-only review.
    ///
    /// Hosts without Agent Worker worktrees report `GitUnavailable`; the runtime then falls back
    /// to the recorded workspace checkout for the worker when one exists.
    fn agent_team_review_mount_path(
        &self,
        _repository_root: &Path,
        _worker_id: &str,
    ) -> Result<PathBuf, PortError> {
        Err(PortError::new(
            ErrorCode::GitUnavailable,
            "this host does not support resolving Agent Team worktree mounts",
        ))
    }

    /// Produce sorted per-file changed-file evidence for one Agent Worker worktree.
    async fn agent_team_worktree_changed_files(
        &self,
        _project_root: &Path,
        _worktree_path: &Path,
        _base_ref: Option<&str>,
    ) -> Result<Vec<ToolFileChange>, PortError> {
        Ok(Vec::new())
    }

    /// Summarize one Agent Worker worktree diff as deterministic `git diff --stat` text.
    async fn agent_team_worktree_diff_stat(
        &self,
        _project_root: &Path,
        _worktree_path: &Path,
        _base_ref: Option<&str>,
    ) -> Result<String, PortError> {
        Ok(String::new())
    }

    /// Commit a worktree's full working tree and merge it into a target branch.
    async fn finish_worktree(
        &self,
        request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError>;

    /// Stage every change in a workspace checkout and commit it without merging.
    async fn commit_workspace(
        &self,
        _request: WorkspaceCommitRequest,
    ) -> Result<WorkspaceCommitOutcome, PortError> {
        Err(PortError::new(
            ErrorCode::GitUnavailable,
            "this host does not support committing workspaces",
        ))
    }

    /// Push a workspace's current branch to its configured upstream or `origin`.
    async fn push_workspace(
        &self,
        _request: WorkspacePushRequest,
    ) -> Result<WorkspacePushOutcome, PortError> {
        Err(PortError::new(
            ErrorCode::GitUnavailable,
            "this host does not support pushing workspaces",
        ))
    }

    /// Capture a checkpoint snapshot without touching the user's real Git index.
    async fn create_checkpoint(
        &self,
        request: CheckpointRequest,
    ) -> Result<CheckpointSnapshot, PortError>;

    /// Align a worktree with a snapshot, reporting skipped paths before writing.
    async fn restore_checkpoint(
        &self,
        request: CheckpointRestoreRequest,
    ) -> Result<CheckpointRestoreOutcome, PortError>;

    /// Delete a checkpoint reference.
    async fn delete_checkpoint(&self, request: CheckpointDeletion) -> Result<(), PortError>;
}

/// Workspace file watching the runtime drives as threads subscribe.
#[async_trait]
pub trait WorkspaceWatcherPort: Send + Sync {
    /// Start watching a workspace, evicting the least recently used watcher over the cap.
    async fn watch(&self, workspace_id: &str, path: &Path) -> Result<(), PortError>;

    /// Stop watching a workspace; an unknown workspace is not an error.
    async fn unwatch(&self, workspace_id: &str) -> Result<(), PortError>;

    /// Refresh a workspace's recency so it survives the next eviction.
    async fn touch(&self, workspace_id: &str) -> Result<(), PortError>;
}

/// A read-only request to refresh the pull request stack of one thread's repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestSyncRequest {
    /// Project the thread belongs to.
    pub project_id: String,
    /// Thread whose branch stack is read.
    pub thread_id: String,
    /// Repository root whose `origin` remote identifies the forge.
    pub repository_root: PathBuf,
}

/// Read-only discovery of the pull requests above a thread's branch.
///
/// The data comes from a forge's own client, so an implementation reports an empty stack when the
/// client is missing, unauthenticated or unable to answer instead of failing the caller. The
/// default implementation serves hosts without forge support.
#[async_trait]
pub trait PullRequestPort: Send + Sync {
    /// Return the current stack, ordered from the base pull request to the tip.
    async fn sync(
        &self,
        _request: PullRequestSyncRequest,
    ) -> Result<Vec<PullRequestRecord>, PortError> {
        Ok(Vec::new())
    }
}

/// A read-only request for the open forge work of one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeReadRequest {
    /// Project the repository belongs to.
    pub project_id: String,
    /// Repository root whose `origin` remote identifies the forge.
    pub repository_root: PathBuf,
}

/// A read-only request for the review context of one pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgePullRequestContextRequest {
    /// Project the repository belongs to.
    pub project_id: String,
    /// Repository root whose `origin` remote identifies the forge.
    pub repository_root: PathBuf,
    /// Forge pull request number.
    pub number: i64,
}

/// One changed file of a pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ForgePullRequestFile {
    /// Repository-relative file path.
    pub path: String,
    /// Lines added in this file.
    pub additions: i64,
    /// Lines removed in this file.
    pub deletions: i64,
}

/// One CI check reported for a pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ForgePullRequestCheck {
    /// Check name or context.
    pub name: String,
    /// Normalized check status, preferring a terminal conclusion when reported.
    pub status: String,
}

/// Bounded review context of one pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ForgePullRequestContext {
    /// Forge pull request number.
    pub number: i64,
    /// Pull request title.
    pub title: String,
    /// Pull request body, bounded and sanitized.
    pub body: String,
    /// Canonical forge URL.
    pub url: String,
    /// Current pull request state.
    pub state: braid_protocol::http::PullRequestState,
    /// Author login when reported.
    pub author: String,
    /// Head branch name.
    pub head_branch: String,
    /// Base branch name.
    pub base_branch: String,
    /// Forge-reported last update timestamp.
    pub updated_at: String,
    /// Total additions across the diff.
    pub additions: i64,
    /// Total deletions across the diff.
    pub deletions: i64,
    /// Number of changed files.
    pub changed_files: i64,
    /// Bounded changed-file list with per-file statistics.
    pub files: Vec<ForgePullRequestFile>,
    /// Bounded unified diff.
    pub diff: String,
    /// Bounded CI check statuses, when the forge reports them.
    pub checks: Vec<ForgePullRequestCheck>,
}

/// A read-only request for the research context of one issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeIssueContextRequest {
    /// Project the repository belongs to.
    pub project_id: String,
    /// Repository root whose `origin` remote identifies the forge.
    pub repository_root: PathBuf,
    /// Forge issue number.
    pub number: i64,
}

/// One comment on an issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ForgeIssueComment {
    /// Comment author login when reported.
    pub author: String,
    /// Bounded and sanitized comment body.
    pub body: String,
}

/// Bounded research context of one issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ForgeIssueContext {
    /// Forge issue number.
    pub number: i64,
    /// Issue title.
    pub title: String,
    /// Issue body, bounded and sanitized.
    pub body: String,
    /// Canonical forge URL.
    pub url: String,
    /// Lowercase issue state.
    pub state: String,
    /// Author login when reported.
    pub author: String,
    /// Issue labels.
    pub labels: Vec<String>,
    /// Bounded comments, oldest first.
    pub comments: Vec<ForgeIssueComment>,
}

/// A request to merge one pull request through the forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeMergeRequest {
    /// Project the repository belongs to.
    pub project_id: String,
    /// Repository root whose `origin` remote identifies the forge.
    pub repository_root: PathBuf,
    /// Forge pull request number.
    pub number: i64,
}

/// Read-only, bounded discovery of a project's open pull requests and issues.
///
/// A host without a forge client reports an error so the server can mark the project unavailable
/// instead of showing an empty list as a successful read. Implementations bound both the number of
/// rows and the time spent waiting for the forge.
#[async_trait]
pub trait ForgeReadPort: Send + Sync {
    /// Return at most fifty open pull requests.
    async fn pull_requests(
        &self,
        _request: ForgeReadRequest,
    ) -> Result<Vec<PullRequestSummary>, PortError> {
        Err(PortError::new(
            ErrorCode::Unsupported,
            "this host does not provide forge reads",
        ))
    }

    /// Return at most fifty open issues.
    async fn issues(&self, _request: ForgeReadRequest) -> Result<Vec<IssueSummary>, PortError> {
        Err(PortError::new(
            ErrorCode::Unsupported,
            "this host does not provide forge reads",
        ))
    }

    /// Read the bounded review context of one pull request.
    async fn pull_request_context(
        &self,
        _request: ForgePullRequestContextRequest,
    ) -> Result<ForgePullRequestContext, PortError> {
        Err(PortError::new(
            ErrorCode::Unsupported,
            "this host does not provide pull request context reads",
        ))
    }

    /// Read the bounded research context of one issue.
    async fn issue_context(
        &self,
        _request: ForgeIssueContextRequest,
    ) -> Result<ForgeIssueContext, PortError> {
        Err(PortError::new(
            ErrorCode::Unsupported,
            "this host does not provide issue context reads",
        ))
    }

    /// Merge one pull request through the forge.
    async fn merge_pull_request(&self, _request: ForgeMergeRequest) -> Result<(), PortError> {
        Err(PortError::new(
            ErrorCode::Unsupported,
            "this host does not provide pull request merges",
        ))
    }
}

/// A Quick Action the runtime asks a terminal engine to run.
#[derive(Clone, Debug, PartialEq)]
pub struct QuickActionSpawnRequest {
    /// Workspace whose terminal sessions are used.
    pub workspace_id: String,
    /// Directory the commands run in.
    pub worktree_path: PathBuf,
    /// Action identifier shown to the operator.
    pub action_id: String,
    /// Normalized commands to run in order.
    pub commands: Vec<QuickActionCommand>,
}

/// Workspace terminal sessions the runtime drives for Quick Actions.
///
/// Only a running session counts against the configured cap; an exited session keeps its bounded
/// replay buffer until it is closed, purged with its workspace, or evicted by retention.
#[async_trait]
pub trait QuickActionRunnerPort: Send + Sync {
    /// Spawn a workspace action and return the terminal session identifier.
    async fn spawn_action(&self, request: QuickActionSpawnRequest) -> Result<String, PortError>;

    /// Terminate one session and release its resources.
    async fn close_session(&self, session_id: &str) -> Result<(), PortError>;

    /// Whether the workspace still has a running session.
    async fn has_running_pty(&self, workspace_id: &str) -> Result<bool, PortError>;

    /// Drop every exited replay buffer retained for the workspace.
    async fn purge_exited_for_workspace(&self, workspace_id: &str) -> Result<(), PortError>;
}
