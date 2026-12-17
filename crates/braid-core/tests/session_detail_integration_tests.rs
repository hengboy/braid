//! Cross-boundary integration coverage for the session-detail surface.
//!
//! One scripted provider turn drives enriched tool evidence, a provider-native subagent with
//! ordered items and a child approval, then a reconnect that rebuilds the snapshot and replays
//! committed events exactly once. A second suite covers the current-state fork copy and its
//! guarded refusals. Traceability: REQ-001/REQ-003, REQ-015, REQ-017 and REQ-022.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::now_ms;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, DeliveryIntent, DispatchMode,
    InteractionMode, PermissionMode, SubagentCapabilities, SubagentItemKind, SubagentStatus,
    ThreadStatus, ToolCallCategory, ToolCallMetadata, ToolCallStatus, UserMessage, WorkspaceKind,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, MessageSubmitParams,
    ThreadCreateParams,
};
use serde_json::json;

const COMMAND_ID: &str = "call-command";
const READ_ID: &str = "call-read";
const CHILD_ID: &str = "subagent-detail";
const CHILD_CAPABILITIES: SubagentCapabilities = SubagentCapabilities {
    native_child_events: true,
    steer: true,
    cancel: true,
    child_approval: true,
    session_fork: false,
};

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir))
        .await
        .expect("storage should open")
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..600 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn capabilities(fork: bool) -> ProviderCapabilities {
    ProviderCapabilities {
        supports_active_steering: true,
        supports_queued_messages: true,
        supports_subagent_events: true,
        supports_subagent_steer: true,
        supports_subagent_cancel: true,
        supports_child_approval: true,
        supports_session_fork: fork,
        ..Default::default()
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<MockProvider>,
    project_id: String,
}

impl Rig {
    async fn new(capabilities: ProviderCapabilities, scripts: Vec<MockTurnScript>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let provider = Arc::new(MockProvider::new("codex", capabilities));
        for script in scripts {
            provider.queue_turn(script);
        }
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let handle = Runtime::spawn(storage.clone(), registry, blobs, RuntimeConfig::default())
            .await
            .expect("runtime should spawn");
        let project_id = storage
            .create_project("Session Detail", "/tmp/braid-session-detail", "main")
            .await
            .expect("project should be created")
            .project_id;
        // A dispatched turn runs in the workspace directory, so the fixture root must exist.
        std::fs::create_dir_all("/tmp/braid-session-detail").expect("fixture project root");
        // A dispatched turn runs in the workspace directory, so the fixture root must exist.
        std::fs::create_dir_all("/tmp/braid-session-detail").expect("fixture project root");
        Self {
            _dir: dir,
            storage,
            handle,
            provider,
            project_id,
        }
    }

    async fn create_thread(&self) -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let label = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let response = self
            .handle
            .submit(envelope(
                &format!("thread-create-{label}"),
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: self.project_id.clone(),
                    title: "Session detail".to_owned(),
                    provider: "codex".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            ))
            .await
            .expect("thread create should answer");
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned()
    }

    async fn send(&self, thread_id: &str, text: &str) -> CommandResponse {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let label = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.handle
            .submit(envelope(
                &format!("message-submit-{label}"),
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: thread_id.to_owned(),
                    message: UserMessage {
                        text: text.to_owned(),
                        attachments: Vec::new(),
                    },
                    dispatch_mode: DispatchMode::StartImmediately,
                    delivery_intent: DeliveryIntent::Auto,
                    provider: None,
                    model: None,
                    reasoning_effort: None,
                    permission_mode: None,
                    interaction_mode: None,
                    confirmed_path_grants: Vec::new(),
                }),
            ))
            .await
            .expect("message submit should answer")
    }
}

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

/// One live turn that emits two classified tools, a child run with two ordered items and a child
/// approval, then a reconnect that rebuilds the snapshot and replays each committed event once.
#[tokio::test]
async fn scripted_turn_persists_evidence_and_recovers_a_live_child() {
    const KIB: usize = 1024;
    let large_command = format!("cargo test {}", "y".repeat(60 * KIB));
    let child_capabilities = SubagentCapabilities {
        native_child_events: true,
        steer: true,
        cancel: true,
        child_approval: true,
        session_fork: false,
    };
    let script = MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: COMMAND_ID.to_owned(),
                name: "shell".to_owned(),
                input: json!({ "command": large_command }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: COMMAND_ID.to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("all tests passed".to_owned()),
                exit_code: Some(0),
                metadata: Some(ToolCallMetadata::default()),
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: READ_ID.to_owned(),
                name: "read_file".to_owned(),
                input: json!({ "path": "src/app.ts" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: READ_ID.to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("export const answer = 42;".to_owned()),
                exit_code: None,
                metadata: None,
            },
            NormalizedAgentEvent::SubagentStarted {
                subagent_id: CHILD_ID.to_owned(),
                parent_tool_call_id: Some(COMMAND_ID.to_owned()),
                title: "Explore the parser".to_owned(),
                prompt: "Inspect the parser boundaries".to_owned(),
                capabilities: child_capabilities,
            },
            NormalizedAgentEvent::SubagentProgress {
                subagent_id: CHILD_ID.to_owned(),
                progress: "reading parser modules".to_owned(),
            },
            NormalizedAgentEvent::SubagentItem {
                subagent_id: CHILD_ID.to_owned(),
                kind: SubagentItemKind::Message,
                text: "first child note".to_owned(),
                blob_sha256: None,
            },
            NormalizedAgentEvent::SubagentItem {
                subagent_id: CHILD_ID.to_owned(),
                kind: SubagentItemKind::Tool,
                text: "child ran a search".to_owned(),
                blob_sha256: None,
            },
            NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id: CHILD_ID.to_owned(),
                request_id: "child-request".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("shell".to_owned()),
                    command: Some("rm -rf build".to_owned()),
                    payload: json!({}),
                },
            },
        ],
        hold_until_cancel: true,
        ..Default::default()
    };
    let rig = Rig::new(capabilities(true), vec![script]).await;
    let thread_id = rig.create_thread().await;
    let submitted = rig.send(&thread_id, "launch the work").await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();

    let child_ready = wait_until(|| async {
        rig.storage
            .get_subagent(CHILD_ID)
            .await
            .ok()
            .flatten()
            .is_some_and(|run| run.item_count >= 2 && run.status.as_str() == "running")
    })
    .await;
    assert!(child_ready, "the child run never streamed both items");
    let child_approval_ready = wait_until(|| async {
        rig.storage
            .list_pending_approvals(&thread_id)
            .await
            .map(|approvals| {
                approvals
                    .iter()
                    .any(|approval| approval.subagent_id.as_deref() == Some(CHILD_ID))
            })
            .unwrap_or(false)
    })
    .await;
    assert!(
        child_approval_ready,
        "the child approval was never persisted against the parent thread"
    );

    // Reconnect: the subscription replays committed events strictly after `last_seq`, and a
    // second attach at the captured watermark replays nothing.
    let first = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &thread_id, 0)
        .await
        .expect("subscription should open");
    assert!(
        !first.replay.is_empty(),
        "reconnecting mid-turn must replay committed events"
    );
    let seqs: Vec<i64> = first.replay.iter().map(|event| event.seq).collect();
    assert!(
        seqs.windows(2).all(|pair| pair[0] < pair[1]),
        "replay sequences must be strictly ordered: {seqs:?}"
    );
    assert!(
        seqs.iter().all(|seq| *seq <= first.committed_seq),
        "replay never exceeds the captured watermark: {seqs:?} > {}",
        first.committed_seq
    );
    assert!(
        !first.should_deliver(&first.replay[0]),
        "a replayed committed frame must not be delivered a second time"
    );

    let snapshot = rig
        .handle
        .subscribe_thread(&thread_id, first.committed_seq)
        .await
        .expect("snapshot should load");
    assert_eq!(
        snapshot.committed_seq, first.committed_seq,
        "the snapshot watermark must match the replay boundary"
    );
    let catch_up = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &thread_id, snapshot.committed_seq)
        .await
        .expect("catch-up subscription");
    assert!(
        catch_up.replay.is_empty(),
        "a client already at the watermark must not receive duplicate events"
    );

    let hot = snapshot
        .hot
        .as_ref()
        .expect("the live turn must expose a hot snapshot");
    let active_ids: Vec<&str> = hot
        .active_tools
        .iter()
        .map(|tool| tool.tool_call_id.as_str())
        .collect();
    assert_eq!(
        active_ids,
        vec![COMMAND_ID, READ_ID],
        "the hot snapshot must keep tool start order"
    );
    assert_eq!(
        hot.active_tools[0].category,
        Some(ToolCallCategory::Command),
        "the command must be classified"
    );
    assert_eq!(
        hot.active_tools[1].category,
        Some(ToolCallCategory::FileRead),
        "the file read must be classified"
    );

    let runs = &snapshot.subagents;
    assert_eq!(runs.len(), 1, "the parent snapshot must list the child run");
    assert_eq!(runs[0].subagent_id, CHILD_ID);
    assert_eq!(runs[0].parent_turn_id.as_deref(), Some(turn_id.as_str()));
    assert_eq!(runs[0].status.as_str(), "running");
    assert_eq!(runs[0].item_count, 2);
    assert_eq!(runs[0].progress.as_deref(), Some("reading parser modules"));
    assert!(
        runs[0].capabilities.child_approval,
        "the snapshot must carry the child capability flags"
    );

    let child_approval = snapshot
        .approvals
        .iter()
        .find(|approval| approval.subagent_id.as_deref() == Some(CHILD_ID))
        .expect("the pending child approval must appear in the parent snapshot");
    assert_eq!(child_approval.status.as_str(), "pending");
    let approval_id = child_approval.approval_id.clone();

    let history = rig
        .handle
        .submit(envelope(
            "child-history",
            Command::SubagentHistory {
                thread_id: thread_id.clone(),
                subagent_id: CHILD_ID.to_owned(),
                after_sequence: None,
            },
        ))
        .await
        .expect("history should answer");
    assert_eq!(history.status, CommandStatus::Accepted, "{history:?}");
    let items = history.data["items"]
        .as_array()
        .expect("history must carry items");
    assert_eq!(items.len(), 2);
    let ordinals: Vec<i64> = items
        .iter()
        .map(|item| item["ordinal"].as_i64().expect("ordinal"))
        .collect();
    assert_eq!(
        ordinals,
        vec![0, 1],
        "child items must stay ordinal-ordered"
    );
    assert_eq!(items[0]["text"], json!("first child note"));
    assert_eq!(items[1]["kind"], json!("tool"));

    // The child decision travels through the ordinary approval channel to the provider.
    let resolved = rig
        .handle
        .submit(envelope(
            "child-approval",
            Command::ApprovalRespond {
                thread_id: thread_id.clone(),
                approval_id: approval_id.clone(),
                decision: ApprovalDecision {
                    outcome: ApprovalOutcome::Approved,
                    modified_input: None,
                    answer: None,
                    answers: None,
                    answers_grouped: None,
                    path_grant_decision: None,
                },
                client_id: Some("test-client".to_owned()),
            },
        ))
        .await
        .expect("child approval should answer");
    assert_eq!(resolved.status, CommandStatus::Accepted, "{resolved:?}");
    assert!(
        wait_until(|| async { !rig.provider.approval_decisions().is_empty() }).await,
        "the child decision never reached the provider"
    );
    assert_eq!(
        rig.provider.approval_decisions()[0].outcome,
        ApprovalOutcome::Approved
    );
    let statuses = rig
        .storage
        .read_string_column(&format!(
            "SELECT status FROM proj_approvals WHERE approval_id = '{approval_id}'"
        ))
        .await
        .expect("approval status");
    assert_eq!(statuses.first().map(String::as_str), Some("approved"));
    let run = rig
        .storage
        .get_subagent(CHILD_ID)
        .await
        .expect("run lookup")
        .expect("run exists");
    assert_eq!(
        run.status.as_str(),
        "running",
        "resolving a child approval must not end the run"
    );

    // Cancelling ends the live turn and persists its terminal tool evidence.
    let cancelled = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel should answer");
    assert_eq!(cancelled.status, CommandStatus::Accepted, "{cancelled:?}");
    let terminal = wait_until(|| async {
        rig.storage
            .get_turn(&turn_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|turn| turn.status == braid_protocol::domain::TurnStatus::Cancelled)
    })
    .await;
    assert!(terminal, "the turn never reached a terminal state");

    let persisted = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    let ids: Vec<&str> = persisted
        .tool_calls
        .iter()
        .map(|tool| tool.tool_call_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![COMMAND_ID, READ_ID],
        "terminal persistence must keep tool start order"
    );
    let command = &persisted.tool_calls[0];
    assert_eq!(command.category, Some(ToolCallCategory::Command));
    assert!(
        command
            .title
            .as_deref()
            .is_some_and(|title| title.starts_with("cargo test")),
        "the command title derives from its text: {:?}",
        command.title
    );
    assert_eq!(command.exit_code, Some(0));
    assert_eq!(
        command.input_truncated,
        Some(true),
        "the oversized input must keep its truncation marker"
    );
    assert!(
        command
            .input
            .as_deref()
            .is_some_and(|input| input.len() < 9 * KIB),
        "the inline input must stay bounded"
    );
    assert!(command.started_at.is_some() && command.finished_at.is_some());
    let read = &persisted.tool_calls[1];
    assert_eq!(read.category, Some(ToolCallCategory::FileRead));
    assert_eq!(read.title.as_deref(), Some("Read src/app.ts"));

    rig.handle.shutdown().await;
}

/// A provider-native child session can be reused by a follow-up launch; the same run reopens for
/// the new round without losing its ordered items.
#[tokio::test]
async fn a_follow_up_round_reopens_the_same_child_run() {
    let script = MockTurnScript {
        events: vec![
            NormalizedAgentEvent::SubagentStarted {
                subagent_id: CHILD_ID.to_owned(),
                parent_tool_call_id: Some("call-child".to_owned()),
                title: "Explore the parser".to_owned(),
                prompt: "Inspect the parser boundaries".to_owned(),
                capabilities: CHILD_CAPABILITIES,
            },
            NormalizedAgentEvent::SubagentItem {
                subagent_id: CHILD_ID.to_owned(),
                kind: SubagentItemKind::Message,
                text: "round one".to_owned(),
                blob_sha256: None,
            },
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id: CHILD_ID.to_owned(),
                status: SubagentStatus::Completed,
                result_preview: Some("round one done".to_owned()),
                error_code: None,
            },
            NormalizedAgentEvent::SubagentStarted {
                subagent_id: CHILD_ID.to_owned(),
                parent_tool_call_id: Some("call-child-2".to_owned()),
                title: "Explore the parser".to_owned(),
                prompt: "Inspect the parser boundaries".to_owned(),
                capabilities: CHILD_CAPABILITIES,
            },
            NormalizedAgentEvent::SubagentItem {
                subagent_id: CHILD_ID.to_owned(),
                kind: SubagentItemKind::Message,
                text: "round two".to_owned(),
                blob_sha256: None,
            },
        ],
        hold_until_cancel: true,
        ..Default::default()
    };
    let rig = Rig::new(capabilities(true), vec![script]).await;
    let thread_id = rig.create_thread().await;
    let submitted = rig.send(&thread_id, "run two child rounds").await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();

    let reopened = wait_until(|| async {
        rig.storage
            .get_subagent(CHILD_ID)
            .await
            .ok()
            .flatten()
            .is_some_and(|run| run.status.as_str() == "running" && run.item_count >= 2)
    })
    .await;
    assert!(reopened, "the follow-up round did not reopen the child run");

    let run = rig
        .storage
        .get_subagent(CHILD_ID)
        .await
        .expect("run lookup")
        .expect("run exists");
    assert!(run.finished_at.is_none(), "a reopened run is live again");
    assert_eq!(
        run.parent_tool_call_id.as_deref(),
        Some("call-child-2"),
        "a follow-up round must persist its own launching tool call"
    );
    assert!(
        run.result_preview.is_none(),
        "the previous round's result must not survive the reopen"
    );
    let items = rig
        .storage
        .list_subagent_items(CHILD_ID, None)
        .await
        .expect("child items");
    let texts: Vec<&str> = items.iter().map(|item| item.text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["round one", "round two"],
        "both rounds keep their ordinal-ordered items"
    );

    rig.handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id: thread_id.clone(),
                turn_id,
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel should answer");
    rig.handle.shutdown().await;
}

/// A completed conversation forks into a new thread on the same main workspace, copies its turns
/// and attachment reference, and links the source; every unsupported state is refused without a
/// row.
#[tokio::test]
async fn fork_copies_the_conversation_and_refuses_unsupported_states() {
    let rig = Rig::new(capabilities(true), vec![MockTurnScript::default()]).await;
    let source = rig.create_thread().await;
    let submitted = rig.send(&source, "fork this conversation").await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let source_turn = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let completed = wait_until(|| async {
        rig.storage
            .get_turn(&source_turn)
            .await
            .ok()
            .flatten()
            .is_some_and(|turn| turn.status == braid_protocol::domain::TurnStatus::Completed)
    })
    .await;
    assert!(completed, "the source turn never completed");

    // The fork must carry the attachment reference to the target thread.
    sqlx::query(
        "INSERT INTO attachments \
         (attachment_id, thread_id, sha256, filename, mime_type, size_bytes, created_at) \
         VALUES ('att-fork', ?, ?, 'notes.txt', 'text/plain', 12, ?)",
    )
    .bind(&source)
    .bind("a".repeat(64))
    .bind(now_ms())
    .execute(rig.storage.write_pool())
    .await
    .expect("attachment fixture");
    sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = ?")
        .bind(json!({ "text": "fork this conversation", "attachments": ["att-fork"] }).to_string())
        .bind(&source_turn)
        .execute(rig.storage.write_pool())
        .await
        .expect("attach the fixture to the source turn");

    let forked: CommandResponse = rig
        .handle
        .submit(envelope(
            "thread-fork",
            Command::ThreadFork {
                thread_id: source.clone(),
            },
        ))
        .await
        .expect("fork should answer");
    assert_eq!(forked.status, CommandStatus::Accepted, "{forked:?}");
    let target = forked.data["thread_id"]
        .as_str()
        .expect("target thread id")
        .to_owned();
    assert_ne!(target, source, "a fork must create a distinct thread");
    assert_eq!(
        forked.data["forked_from_thread_id"],
        json!(source),
        "the target must record its source link"
    );
    assert_eq!(
        forked.data["provider_session_id"],
        json!(format!("mock-session-{source_turn}-fork")),
        "the target must carry the provider forked session"
    );

    let target_turns = rig.storage.list_turns(&target).await.expect("target turns");
    assert_eq!(target_turns.len(), 1, "completed turns must be copied");
    assert_eq!(target_turns[0].user_message.text, "fork this conversation");
    assert_eq!(
        target_turns[0].tool_calls.len(),
        rig.storage.list_turns(&source).await.expect("source turns")[0]
            .tool_calls
            .len(),
        "copied turns must keep their persisted output shape"
    );
    let source_attachments = rig
        .storage
        .list_attachments(&source)
        .await
        .expect("source attachments");
    let source_attachment = source_attachments
        .iter()
        .find(|record| record.attachment_id == "att-fork")
        .expect("the source attachment row must stay on the source thread");
    let copied_ids = &target_turns[0].user_message.attachments;
    assert_eq!(
        copied_ids.len(),
        1,
        "the copied turn must carry its attachment reference"
    );
    let copied_id = &copied_ids[0];
    assert_ne!(
        copied_id.as_str(),
        "att-fork",
        "the copied turn must reference a target-owned attachment, not the source row"
    );
    let target_attachments = rig
        .storage
        .list_attachments(&target)
        .await
        .expect("target attachments");
    let copied_attachment = target_attachments
        .iter()
        .find(|record| &record.attachment_id == copied_id)
        .expect("the copied attachment must resolve in the target thread");
    assert_eq!(copied_attachment.sha256, source_attachment.sha256);
    assert_eq!(copied_attachment.filename, source_attachment.filename);
    assert_eq!(copied_attachment.mime_type, source_attachment.mime_type);
    assert_eq!(copied_attachment.size_bytes, source_attachment.size_bytes);
    assert_eq!(
        rig.provider.fork_calls().len(),
        1,
        "the provider session must be forked once"
    );
    let source_activity = rig
        .storage
        .read_string_column(&format!(
            "SELECT payload_json FROM events \
             WHERE stream_id = 'thread:{source}' AND event_type = 'activity' \
             ORDER BY seq DESC LIMIT 1"
        ))
        .await
        .expect("source activity");
    assert!(
        source_activity
            .first()
            .is_some_and(|payload| payload.contains(&target)),
        "the source must publish a divider pointing at the new thread: {source_activity:?}"
    );

    // An active turn refuses the fork without writing a target thread or forking a session.
    let active = rig.create_thread().await;
    rig.provider.queue_turn(MockTurnScript {
        gate_start: true,
        ..Default::default()
    });
    let live = rig.send(&active, "still working").await;
    assert_eq!(live.status, CommandStatus::Accepted, "{live:?}");
    let fork_calls_before = rig.provider.fork_calls().len();
    let threads_before = rig
        .storage
        .list_threads(&rig.project_id)
        .await
        .expect("threads")
        .len();
    let refused = rig
        .handle
        .submit(envelope(
            "fork-active",
            Command::ThreadFork {
                thread_id: active.clone(),
            },
        ))
        .await
        .expect("active fork should answer");
    assert_eq!(refused.status, CommandStatus::Rejected, "{refused:?}");
    assert_eq!(
        refused.error.expect("active refusal body").code,
        ErrorCode::InvalidState
    );
    assert_eq!(
        rig.provider.fork_calls().len(),
        fork_calls_before,
        "a refused fork must not reach the provider"
    );
    assert_eq!(
        rig.storage
            .list_threads(&rig.project_id)
            .await
            .expect("threads")
            .len(),
        threads_before,
        "a refused fork must not create a thread"
    );
    rig.provider.release_start();
    let _ = rig
        .handle
        .submit(envelope(
            "cancel-active",
            Command::TurnCancel {
                thread_id: active,
                turn_id: live.data["turn_id"].as_str().expect("turn id").to_owned(),
                hold_queue: true,
            },
        ))
        .await;

    // A provider without fork capability reports unsupported and writes nothing.
    let unsupported = Rig::new(capabilities(false), vec![MockTurnScript::default()]).await;
    let plain = unsupported.create_thread().await;
    let plain_turn = unsupported.send(&plain, "no fork here").await;
    assert_eq!(plain_turn.status, CommandStatus::Accepted);
    wait_until(|| async {
        unsupported
            .storage
            .read_string_column(&format!(
                "SELECT status FROM proj_turns WHERE thread_id = '{plain}'"
            ))
            .await
            .ok()
            .is_some_and(|rows| rows.first().map(String::as_str) == Some("completed"))
    })
    .await;
    let unsupported_refusal = unsupported
        .handle
        .submit(envelope(
            "fork-unsupported",
            Command::ThreadFork { thread_id: plain },
        ))
        .await
        .expect("unsupported fork should answer");
    assert_eq!(
        unsupported_refusal.status,
        CommandStatus::Rejected,
        "{unsupported_refusal:?}"
    );
    assert_eq!(
        unsupported_refusal
            .error
            .expect("unsupported refusal body")
            .code,
        ErrorCode::Unsupported
    );

    // An isolated worktree refuses the fork even though the provider supports it.
    let worktree_project = rig
        .storage
        .create_project("Worktree", "/tmp/braid-fork-worktree", "main")
        .await
        .expect("worktree project");
    let (workspace_id, _workspace_dir) = {
        let workspaces = rig
            .storage
            .list_workspaces(&worktree_project.project_id)
            .await
            .expect("workspaces");
        let workspace = workspaces
            .into_iter()
            .find(|workspace| workspace.kind == WorkspaceKind::Main)
            .expect("main workspace");
        (workspace.workspace_id, workspace.worktree_path)
    };
    sqlx::query("UPDATE proj_workspaces SET kind = 'worktree' WHERE workspace_id = ?")
        .bind(&workspace_id)
        .execute(rig.storage.write_pool())
        .await
        .expect("mark the workspace isolated");
    let worktree_thread = format!("thread-worktree-{}", now_ms());
    sqlx::query(
        "INSERT INTO proj_threads \
         (thread_id, project_id, workspace_id, title, status, provider, model, \
          permission_mode, interaction_mode, updated_at) \
         VALUES (?, ?, ?, 'Worktree thread', 'idle', 'codex', 'model-a', \
          'supervised', 'normal', ?)",
    )
    .bind(&worktree_thread)
    .bind(&worktree_project.project_id)
    .bind(&workspace_id)
    .bind(now_ms())
    .execute(rig.storage.write_pool())
    .await
    .expect("worktree thread row");
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
         VALUES ('turn-worktree', ?, 1, 'completed', 'codex', 'model-a', ?, ?)",
    )
    .bind(&worktree_thread)
    .bind(json!({ "text": "isolated", "attachments": [] }).to_string())
    .bind(now_ms())
    .execute(rig.storage.write_pool())
    .await
    .expect("worktree completed turn");
    let worktree_refusal = rig
        .handle
        .submit(envelope(
            "fork-worktree",
            Command::ThreadFork {
                thread_id: worktree_thread.clone(),
            },
        ))
        .await
        .expect("worktree fork should answer");
    assert_eq!(
        worktree_refusal.status,
        CommandStatus::Rejected,
        "{worktree_refusal:?}"
    );
    let error = worktree_refusal.error.expect("worktree refusal body");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(
        error.message.contains("main workspace"),
        "the refusal must name the isolated worktree boundary: {}",
        error.message
    );
    let thread_status = rig
        .storage
        .get_thread(&worktree_thread)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread_status.status, ThreadStatus::Idle);

    rig.handle.shutdown().await;
    unsupported.handle.shutdown().await;
}
