use serde_json::{Value, json};

use braid_protocol::domain::{
    Activity, Approval, ApprovalDecision, ApprovalStatus, ContextUsage, InteractionMode,
    PermissionMode, ServerEvent, SubagentRun, Thread, ThreadStatus, ToolCallCategory,
    ToolCallMetadata, ToolCallProgress, ToolCallStatus, ToolCompactionMetadata, ToolFileChange,
    ToolSearchMetadata, ToolSkillMetadata, ToolTodoItem, ToolTodoStatus, ToolWebMetadata,
    ToolWebResult, Turn, TurnStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::{
    HostCapabilities, HostDescriptor, HostKind, ProviderCapabilities, ProviderHealthStatus,
    ProviderSummary,
};
use braid_protocol::http::{
    ArchivedSessionCleanupItem, ArchivedSessionCleanupResponse, ArchivedSessionCleanupRules,
    ErrorBody, FileSearchEntry, FileSearchResponse, InitProjectRequest, IssueSummary,
    ProjectDefaultsResponse, ProjectIssues, ProjectPullRequests, PullRequestSummary,
    ThreadSearchResponse, ThreadSearchResult, UpdateArchivedSessionCleanupRulesRequest, UsageGroup,
    UsageSummary,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, EventEnvelope, MessageSubmitParams,
    RpcErrorResponse, RpcRequest, RpcSuccess, TurnHotSnapshot,
};
use braid_protocol::{
    ActionApproval, ActionApprovalOutcome, ActionApprovalRespondResult, ActionApprovalStatus,
    ActivityKind, AttachmentInfo, AttachmentsResponse, CheckpointKind, CheckpointRecord,
    CheckpointRestoreResult, CheckpointUndoResult, CheckpointsResponse, DiffFilePatch,
    DiffFileSummary, PaginatedDiffResponse, Project, PromoteDispatchOutcome, PromoteToSteerResult,
    PtyClientMessage, PtyCreateRequest, PtyServerMessage, PtySessionInfo, PtySessionStatus,
    PtySessionsResponse, QueueReorderResult, QuickActionCommand, QuickActionRunResult,
    QuickActionSummary, QuickActionTrustStatus, QuickActionsResponse, RestoreMode,
    ThreadCreateParams, ThreadSubscribeResult, TrustWarning, UpdateProjectRequest, Workspace,
    WorkspaceCleanResult, WorkspaceCommitResult, WorkspaceFinishResult, WorkspaceMergeResult,
    WorkspaceMode, WorkspacePushResult, WorkspaceReopenResult, WorkspacesResponse,
};
use braid_protocol::{
    CommitMessageRequest, CommitMessageResponse, CreateRemoteHostRequest, DiagnosticsBundle,
    DiagnosticsRuntimeSummary, FsListEntry, FsListEntryKind, FsListResponse, GlobalSubscribeResult,
    PongResult, PullRequestRecord, PullRequestState, PullRequestsResponse,
    RemoteHostCredentialsResponse, RemoteHostSummary, RemoteHostsResponse, TextGenerationSource,
    UpdateRemoteHostRequest,
};
use braid_protocol::{MIN_COMPATIBLE_PROTOCOL, PROTOCOL_VERSION, WS_SUBPROTOCOL};

#[test]
fn unknown_extra_host_field_is_ignored() {
    let host: HostDescriptor = serde_json::from_value(json!({
        "host_id": "h-1",
        "display_name": "Host One",
        "protocol_version": 1,
        "future_flag": true
    }))
    .unwrap();

    assert_eq!(host.host_id, "h-1");
    assert_eq!(host.protocol_version, 1);
    let back = serde_json::to_value(&host).unwrap();
    assert_eq!(back["host_id"], json!("h-1"));
    assert!(back.get("future_flag").is_none());
}

#[test]
fn missing_host_fields_populate_defaults() {
    let host: HostDescriptor = serde_json::from_value(json!({ "host_id": "h-1" })).unwrap();

    assert_eq!(host.host_id, "h-1");
    assert!(host.display_name.is_empty());
    assert_eq!(host.protocol_version, 0);
    assert!(host.available_providers.is_empty());

    let default_caps: HostCapabilities = serde_json::from_value(json!({})).unwrap();
    assert_eq!(
        serde_json::to_value(&host.capabilities).unwrap(),
        serde_json::to_value(&default_caps).unwrap()
    );
}

#[test]
fn unknown_thread_status_maps_to_unknown() {
    let status: ThreadStatus = serde_json::from_value(json!("hibernating")).unwrap();
    assert!(matches!(status, ThreadStatus::Unknown));
}

#[test]
fn known_thread_status_round_trips() {
    let status: ThreadStatus = serde_json::from_value(json!("waiting_approval")).unwrap();
    assert!(matches!(status, ThreadStatus::WaitingApproval));
    assert_eq!(
        serde_json::to_value(status).unwrap(),
        json!("waiting_approval")
    );
}

#[test]
fn agent_team_full_access_permission_policy_round_trips() {
    let policy: braid_protocol::AgentTeamPermissionPolicy =
        serde_json::from_value(json!("full_access")).unwrap();
    assert_eq!(
        policy,
        braid_protocol::AgentTeamPermissionPolicy::FullAccess
    );
    assert_eq!(serde_json::to_value(policy).unwrap(), json!("full_access"));
}

#[test]
fn unknown_turn_status_maps_to_unknown() {
    let status: TurnStatus = serde_json::from_value(json!("teleported")).unwrap();
    assert!(matches!(status, TurnStatus::Unknown));
}

#[test]
fn known_turn_status_round_trips() {
    let status: TurnStatus = serde_json::from_value(json!("queued")).unwrap();
    assert!(matches!(status, TurnStatus::Queued));
    assert_eq!(serde_json::to_value(status).unwrap(), json!("queued"));
}

#[test]
fn unknown_permission_mode_maps_to_unknown() {
    let mode: PermissionMode = serde_json::from_value(json!("god_mode")).unwrap();
    assert!(matches!(mode, PermissionMode::Unknown));
}

#[test]
fn known_permission_mode_round_trips() {
    let mode: PermissionMode = serde_json::from_value(json!("supervised")).unwrap();
    assert!(matches!(mode, PermissionMode::Supervised));
    assert_eq!(serde_json::to_value(mode).unwrap(), json!("supervised"));
}

#[test]
fn permission_mode_round_trips_new_modes() {
    for (wire, expected) in [
        ("auto_accept_edits", PermissionMode::AutoAcceptEdits),
        ("auto", PermissionMode::Auto),
    ] {
        let mode: PermissionMode = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(mode, expected, "wire value {wire} should deserialize");
        assert_eq!(
            serde_json::to_value(mode).unwrap(),
            json!(wire),
            "wire value {wire} should round-trip"
        );
    }
}

#[test]
fn provider_capabilities_permission_modes_default_and_round_trip() {
    let default_caps: ProviderCapabilities = serde_json::from_value(json!({})).unwrap();
    assert!(
        default_caps.permission_modes.is_empty(),
        "older JSON without permission_modes must default to empty"
    );

    let caps: ProviderCapabilities = serde_json::from_value(json!({
        "permission_modes": ["supervised", "auto_accept_edits", "auto", "full_access"]
    }))
    .unwrap();
    assert_eq!(
        caps.permission_modes,
        vec![
            PermissionMode::Supervised,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Auto,
            PermissionMode::FullAccess,
        ]
    );
    let back = serde_json::to_value(&caps).unwrap();
    assert_eq!(
        back["permission_modes"],
        json!(["supervised", "auto_accept_edits", "auto", "full_access"])
    );
}

#[test]
fn unknown_server_event_maps_to_unknown() {
    let event: ServerEvent =
        serde_json::from_value(json!({ "type": "future_event", "anything": 1 })).unwrap();
    assert!(matches!(event, ServerEvent::Unknown));
}

#[test]
fn known_thread_resync_event_round_trips() {
    let event = ServerEvent::ThreadResyncRequired {
        thread_id: "t-1".into(),
    };
    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["type"], json!("thread_resync_required"));
    let back: ServerEvent = serde_json::from_value(value).unwrap();
    assert!(matches!(back, ServerEvent::ThreadResyncRequired { .. }));
}

#[test]
fn browser_session_opened_by_agent_event_round_trips_and_tolerates_missing_project() {
    let event: ServerEvent = serde_json::from_value(json!({
        "type": "browser_session_opened_by_agent",
        "session": { "session_id": "s-1", "space_id": "space-1", "status": "active" },
        "project_id": "p-1"
    }))
    .unwrap();
    match &event {
        ServerEvent::BrowserSessionOpenedByAgent {
            session,
            project_id,
        } => {
            assert_eq!(session.session_id, "s-1");
            assert_eq!(project_id.as_deref(), Some("p-1"));
        }
        other => panic!("expected a browser_session_opened_by_agent event, got {other:?}"),
    }
    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["type"], json!("browser_session_opened_by_agent"));
    assert_eq!(value["session"]["session_id"], json!("s-1"));
    assert_eq!(value["project_id"], json!("p-1"));
    let back: ServerEvent = serde_json::from_value(value).unwrap();
    assert_eq!(back, event);

    let legacy: ServerEvent = serde_json::from_value(json!({
        "type": "browser_session_opened_by_agent",
        "session": { "session_id": "s-2", "status": "active" }
    }))
    .unwrap();
    match &legacy {
        ServerEvent::BrowserSessionOpenedByAgent {
            session,
            project_id,
        } => {
            assert_eq!(session.session_id, "s-2");
            assert!(project_id.is_none());
        }
        other => panic!("expected a browser_session_opened_by_agent event, got {other:?}"),
    }
    let legacy_value = serde_json::to_value(&legacy).unwrap();
    assert_eq!(legacy_value["project_id"], json!(null));
    assert!(event_type_is_known("browser_session_opened_by_agent"));
}

#[test]
fn thread_keeps_permission_and_interaction_modes_orthogonal() {
    let thread: Thread = serde_json::from_value(json!({
        "thread_id": "t-1",
        "permission_mode": "supervised",
        "interaction_mode": "plan"
    }))
    .unwrap();

    assert!(matches!(thread.permission_mode, PermissionMode::Supervised));
    assert!(matches!(thread.interaction_mode, InteractionMode::Plan));

    let back = serde_json::to_value(&thread).unwrap();
    assert_eq!(back["permission_mode"], json!("supervised"));
    assert_eq!(back["interaction_mode"], json!("plan"));
}

#[test]
fn legacy_thread_without_context_usage_defaults_to_none() {
    let thread: Thread = serde_json::from_value(json!({
        "thread_id": "t-1",
        "provider": "codex",
        "model": "gpt-5",
        "future_context": { "used_tokens": 99 }
    }))
    .unwrap();

    assert_eq!(thread.context_usage, None);
    assert_eq!(thread.provider, "codex");
}

#[test]
fn thread_context_usage_round_trips_through_wire_shape() {
    let thread: Thread = serde_json::from_value(json!({
        "thread_id": "t-1",
        "context_usage": { "used_tokens": 12000, "window_tokens": 200000 }
    }))
    .unwrap();

    assert_eq!(
        thread.context_usage,
        Some(ContextUsage {
            used_tokens: 12000,
            window_tokens: 200000,
        })
    );
    let back = serde_json::to_value(&thread).unwrap();
    assert_eq!(
        back["context_usage"],
        json!({ "used_tokens": 12000, "window_tokens": 200000 })
    );
}

#[test]
fn message_submit_command_carries_text_and_dispatch_mode() {
    let command: Command = serde_json::from_value(json!({
        "method": "message_submit",
        "thread_id": "t-1",
        "message": { "text": "hi" },
        "dispatch_mode": "steer_active",
        "delivery_intent": "auto"
    }))
    .unwrap();

    let back = serde_json::to_value(&command).unwrap();
    assert_eq!(back["method"], json!("message_submit"));
    assert_eq!(back["message"]["text"], json!("hi"));
    assert_eq!(back["dispatch_mode"], json!("steer_active"));
}

#[test]
fn unknown_command_method_maps_to_unknown() {
    let command: Command = serde_json::from_value(json!({ "method": "future_command" })).unwrap();
    assert!(matches!(command, Command::Unknown));
}

#[test]
fn command_envelope_round_trips_command_id() {
    let envelope: CommandEnvelope = serde_json::from_value(json!({
        "command_id": "cmd-1",
        "method": "future_command"
    }))
    .unwrap();

    assert_eq!(envelope.command_id, "cmd-1");
    let back = serde_json::to_value(&envelope).unwrap();
    assert_eq!(back["command_id"], json!("cmd-1"));
}

#[test]
fn accepted_command_status_round_trips() {
    let response: CommandResponse = serde_json::from_value(json!({
        "command_id": "cmd-1",
        "status": "accepted"
    }))
    .unwrap();

    assert_eq!(response.command_id, "cmd-1");
    assert!(matches!(response.status, CommandStatus::Accepted));
    let back = serde_json::to_value(&response).unwrap();
    assert_eq!(back["status"], json!("accepted"));
}

#[test]
fn unknown_command_status_maps_to_unknown() {
    let response: CommandResponse = serde_json::from_value(json!({
        "command_id": "cmd-1",
        "status": "mystery"
    }))
    .unwrap();

    assert_eq!(response.command_id, "cmd-1");
    assert!(matches!(response.status, CommandStatus::Unknown));
}

#[test]
fn rpc_request_numeric_id_round_trips() {
    let request: RpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "session.hello",
        "params": {}
    }))
    .unwrap();

    let back = serde_json::to_value(&request).unwrap();
    assert_eq!(back["id"], json!(7));
    assert_eq!(back["method"], json!("session.hello"));
}

#[test]
fn rpc_request_string_id_round_trips() {
    let request: RpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": "abc-1",
        "method": "session.hello",
        "params": {}
    }))
    .unwrap();

    let back = serde_json::to_value(&request).unwrap();
    assert_eq!(back["id"], json!("abc-1"));
}

#[test]
fn rpc_success_frame_round_trips() {
    let response: RpcSuccess = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "result": { "ok": true }
    }))
    .unwrap();

    let back = serde_json::to_value(&response).unwrap();
    assert_eq!(back["id"], json!(7));
    assert_eq!(back["result"], json!({ "ok": true }));
}

#[test]
fn rpc_error_response_round_trips() {
    let response: RpcErrorResponse = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "error": { "code": -32601, "message": "method not found" }
    }))
    .unwrap();

    let back = serde_json::to_value(&response).unwrap();
    assert_eq!(back["id"], json!(7));
    assert_eq!(back["error"]["code"], json!(-32601));
    assert_eq!(back["error"]["message"], json!("method not found"));
}

#[test]
fn queued_turn_keeps_queue_position_and_ignores_extra_field() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "u-1",
        "thread_id": "t-1",
        "status": "queued",
        "queue_position": 3,
        "future_field": "ignored"
    }))
    .unwrap();

    assert!(matches!(turn.status, TurnStatus::Queued));
    assert_eq!(turn.queue_position, Some(3));
    let back = serde_json::to_value(&turn).unwrap();
    assert!(back.get("future_field").is_none());
}

#[test]
fn approval_unknown_status_keeps_approval_id() {
    let approval: Approval = serde_json::from_value(json!({
        "approval_id": "a-1",
        "status": "deferred",
        "future_field": true
    }))
    .unwrap();

    assert_eq!(approval.approval_id, "a-1");
    assert!(matches!(approval.status, ApprovalStatus::Unknown));
}

#[test]
fn known_error_code_round_trips() {
    let code: ErrorCode = serde_json::from_value(json!("rate_limited")).unwrap();
    assert_eq!(serde_json::to_value(code).unwrap(), json!("rate_limited"));
}

#[test]
fn unknown_error_code_maps_to_unknown() {
    let code: ErrorCode = serde_json::from_value(json!("brand_new_error")).unwrap();
    assert!(matches!(code, ErrorCode::Unknown));
}

#[test]
fn error_body_round_trips_code_and_message() {
    let body: ErrorBody = serde_json::from_value(json!({
        "code": "rate_limited",
        "message": "slow down"
    }))
    .unwrap();

    let back = serde_json::to_value(&body).unwrap();
    assert_eq!(back["code"], json!("rate_limited"));
    assert_eq!(back["message"], json!("slow down"));
}

#[test]
fn protocol_constants_match_v5_contract() {
    assert_eq!(PROTOCOL_VERSION, 5);
    assert_eq!(MIN_COMPATIBLE_PROTOCOL, 5);
    assert_eq!(WS_SUBPROTOCOL, "braid.v1");
}

// REQ-001 / AC-001: additive braid.v1 fields must stay wire-compatible in both directions.
#[test]
fn message_submit_legacy_payload_leaves_mode_selectors_unset() {
    let params: MessageSubmitParams = serde_json::from_value(json!({
        "thread_id": "t-14",
        "message": { "text": "ship it" },
        "dispatch_mode": "start_immediately",
        "delivery_intent": "auto"
    }))
    .unwrap();

    assert_eq!(params.thread_id, "t-14");
    assert!(params.permission_mode.is_none());
    assert!(params.interaction_mode.is_none());
}

#[test]
fn legacy_turn_payload_defaults_persisted_outputs() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "u-14",
        "thread_id": "t-14",
        "status": "completed"
    }))
    .unwrap();

    assert!(turn.assistant_message.is_none());
    assert!(turn.reasoning_summary.is_none());
    assert!(turn.assistant_blob_sha256.is_none());
    assert!(turn.checkpoint_id.is_none());
    assert!(turn.tool_calls.is_empty());
}

#[test]
fn legacy_turn_payload_leaves_error_message_unset() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "u-14",
        "thread_id": "t-14",
        "status": "failed",
        "error_code": "provider_unavailable"
    }))
    .unwrap();

    assert!(turn.error_message.is_none());
    let back = serde_json::to_value(&turn).unwrap();
    assert_eq!(back["error_message"], json!(null));
}

#[test]
fn turn_round_trips_error_message() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "u-14",
        "thread_id": "t-14",
        "status": "failed",
        "error_code": "provider_failed",
        "error_message": "provider stream ended unexpectedly"
    }))
    .unwrap();

    assert_eq!(
        turn.error_message.as_deref(),
        Some("provider stream ended unexpectedly")
    );
    let back = serde_json::to_value(&turn).unwrap();
    assert_eq!(
        back["error_message"],
        json!("provider stream ended unexpectedly")
    );
    let decoded: Turn = serde_json::from_value(back).unwrap();
    assert_eq!(decoded.error_message, turn.error_message);
}

#[test]
fn hot_snapshot_without_base_seq_starts_at_zero() {
    let snapshot: TurnHotSnapshot = serde_json::from_value(json!({
        "turn_id": "u-15",
        "delta_seq": 12,
        "text": "partial"
    }))
    .unwrap();

    assert_eq!(snapshot.base_seq, 0);
}

#[test]
fn checkpoint_without_progress_summary_keeps_event_identity() {
    let event: ServerEvent = serde_json::from_value(json!({
        "type": "checkpoint",
        "thread_id": "t-16",
        "turn_id": "u-16",
        "checkpoint_id": "cp-16"
    }))
    .unwrap();

    match event {
        ServerEvent::Checkpoint {
            thread_id,
            turn_id,
            checkpoint_id,
            progress_summary,
        } => {
            assert_eq!(thread_id, "t-16");
            assert_eq!(turn_id, "u-16");
            assert_eq!(checkpoint_id, "cp-16");
            assert!(progress_summary.is_none());
        }
        other => panic!("expected a checkpoint event, got {:?}", other),
    }
}

#[test]
fn default_message_submit_params_write_null_mode_selectors() {
    let value = serde_json::to_value(MessageSubmitParams::default()).unwrap();

    assert!(value.get("permission_mode").is_some());
    assert_eq!(value["permission_mode"], json!(null));
    assert!(value.get("interaction_mode").is_some());
    assert_eq!(value["interaction_mode"], json!(null));
}

#[test]
fn default_turn_writes_null_persisted_outputs() {
    let value = serde_json::to_value(Turn::default()).unwrap();

    for field in [
        "assistant_message",
        "reasoning_summary",
        "assistant_blob_sha256",
        "checkpoint_id",
    ] {
        assert!(
            value.get(field).is_some(),
            "{field} must appear on the wire"
        );
        assert_eq!(value[field], json!(null), "{field} must serialize as null");
    }
}

#[test]
fn turn_round_trips_one_tool_call_progress_entry() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "u-17",
        "tool_calls": [{
            "tool_call_id": "tc-17",
            "name": "shell",
            "status": "completed",
            "output_preview": "ok"
        }]
    }))
    .unwrap();

    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(turn.tool_calls[0].tool_call_id, "tc-17");
    assert_eq!(turn.tool_calls[0].name, "shell");

    let back = serde_json::to_value(&turn).unwrap();
    assert_eq!(back["tool_calls"][0]["tool_call_id"], json!("tc-17"));
    assert_eq!(back["tool_calls"][0]["status"], json!("completed"));
}

#[test]
fn hot_snapshot_round_trips_nonzero_base_seq() {
    let snapshot: TurnHotSnapshot = serde_json::from_value(json!({
        "turn_id": "u-18",
        "base_seq": 731
    }))
    .unwrap();

    assert_eq!(snapshot.base_seq, 731);
    let back = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(back["base_seq"], json!(731));
}

#[test]
fn checkpoint_round_trips_nonempty_progress_summary() {
    let event: ServerEvent = serde_json::from_value(json!({
        "type": "checkpoint",
        "thread_id": "t-19",
        "turn_id": "u-19",
        "checkpoint_id": "cp-19",
        "progress_summary": "seq=44; bytes=8192"
    }))
    .unwrap();

    let back = serde_json::to_value(&event).unwrap();
    assert_eq!(back["progress_summary"], json!("seq=44; bytes=8192"));
}

#[test]
fn future_event_type_decodes_to_unknown_wire_value() {
    let event: ServerEvent =
        serde_json::from_value(json!({ "type": "future_event", "x": 1 })).unwrap();
    assert_eq!(
        serde_json::to_value(&event).unwrap(),
        json!({ "type": "unknown" })
    );
}

#[test]
fn future_command_method_decodes_to_unknown_wire_value() {
    let command: Command =
        serde_json::from_value(json!({ "method": "future_cmd", "y": 2 })).unwrap();
    assert_eq!(
        serde_json::to_value(&command).unwrap(),
        json!({ "method": "unknown" })
    );
}

#[test]
fn command_envelope_keeps_command_id_for_unknown_method() {
    let envelope: CommandEnvelope = serde_json::from_value(json!({
        "command_id": "cmd-20",
        "method": "future_cmd",
        "y": 2
    }))
    .unwrap();

    assert_eq!(envelope.command_id, "cmd-20");
    let back = serde_json::to_value(&envelope).unwrap();
    assert_eq!(back["command_id"], json!("cmd-20"));
    assert_eq!(back["method"], json!("unknown"));
    assert!(back.get("y").is_none());
}

#[test]
fn event_envelope_legacy_frame_defaults_hook_event_id_to_none() {
    let envelope: EventEnvelope = serde_json::from_value(json!({
        "seq": 4,
        "stream_id": "thread:t-1",
        "event": { "type": "thread_resync_required", "thread_id": "t-1" }
    }))
    .unwrap();

    assert_eq!(envelope.seq, 4);
    assert_eq!(envelope.stream_id, "thread:t-1");
    assert!(envelope.hook_event_id.is_none());
    let back = serde_json::to_value(&envelope).unwrap();
    assert_eq!(back["hook_event_id"], json!(null));
}

#[test]
fn event_envelope_round_trips_hook_event_id_and_ignores_unknown_fields() {
    let envelope: EventEnvelope = serde_json::from_value(json!({
        "seq": 5,
        "stream_id": "thread:t-1",
        "event": { "type": "thread_resync_required", "thread_id": "t-1" },
        "hook_event_id": "evt-5",
        "future_field": true
    }))
    .unwrap();

    assert_eq!(envelope.hook_event_id.as_deref(), Some("evt-5"));
    let back = serde_json::to_value(&envelope).unwrap();
    assert_eq!(back["hook_event_id"], json!("evt-5"));
    assert!(back.get("future_field").is_none());
}

#[test]
fn unknown_host_kind_decodes_to_unknown() {
    let kind: HostKind = serde_json::from_value(json!("orbital")).unwrap();
    assert_eq!(serde_json::to_value(kind).unwrap(), json!("unknown"));
}

#[test]
fn unknown_provider_health_status_decodes_to_unknown() {
    let status: ProviderHealthStatus = serde_json::from_value(json!("degraded")).unwrap();
    assert_eq!(serde_json::to_value(status).unwrap(), json!("unknown"));
}

#[test]
fn turn_with_new_fields_and_unknown_extras_still_decodes() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "u-21",
        "assistant_message": "done",
        "reasoning_summary": "considered alternatives",
        "assistant_blob_sha256": "sha-21",
        "checkpoint_id": "cp-21",
        "tool_calls": [],
        "future_field": true
    }))
    .unwrap();

    assert_eq!(turn.assistant_message.as_deref(), Some("done"));
    assert_eq!(
        turn.reasoning_summary.as_deref(),
        Some("considered alternatives")
    );
    assert_eq!(turn.assistant_blob_sha256.as_deref(), Some("sha-21"));
    assert_eq!(turn.checkpoint_id.as_deref(), Some("cp-21"));
    let back = serde_json::to_value(&turn).unwrap();
    assert!(back.get("future_field").is_none());
}

// ---- Additive workspace and project DTOs ---------------------------------

#[test]
fn project_auto_worktree_round_trips_and_legacy_payload_omits_it() {
    let project: Project = serde_json::from_value(json!({
        "project_id": "p-1",
        "name": "Demo",
        "auto_worktree": true,
        "future_flag": 1
    }))
    .unwrap();

    let value = serde_json::to_value(&project).unwrap();
    assert_eq!(value["auto_worktree"], json!(true));
    assert!(value.get("future_flag").is_none());

    let legacy: Project = serde_json::from_value(json!({ "project_id": "p-2" })).unwrap();
    let legacy_value = serde_json::to_value(legacy).unwrap();
    assert!(legacy_value["auto_worktree"].is_null());
}

#[test]
fn update_project_request_round_trips_optional_auto_worktree() {
    let request: UpdateProjectRequest =
        serde_json::from_value(json!({ "auto_worktree": false })).unwrap();
    assert_eq!(
        serde_json::to_value(&request).unwrap()["auto_worktree"],
        json!(false)
    );

    let empty: UpdateProjectRequest = serde_json::from_value(json!({})).unwrap();
    assert!(serde_json::to_value(empty).unwrap()["auto_worktree"].is_null());
}

#[test]
fn workspace_base_branch_round_trips_and_defaults_to_absent() {
    let workspace: Workspace = serde_json::from_value(json!({
        "workspace_id": "ws-1",
        "base_branch": "develop"
    }))
    .unwrap();
    assert_eq!(workspace.base_branch.as_deref(), Some("develop"));
    assert_eq!(
        serde_json::to_value(&workspace).unwrap()["base_branch"],
        json!("develop")
    );

    let legacy: Workspace = serde_json::from_value(json!({ "workspace_id": "ws-2" })).unwrap();
    assert!(legacy.base_branch.is_none());
}

#[test]
fn workspace_mode_round_trips_every_mode_and_unknown() {
    for wire in ["auto", "main", "worktree"] {
        let mode: WorkspaceMode = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(mode.as_str(), wire);
        assert_eq!(serde_json::to_value(mode).unwrap(), json!(wire));
    }
    let unknown: WorkspaceMode = serde_json::from_value(json!("orphan")).unwrap();
    assert!(matches!(unknown, WorkspaceMode::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn thread_create_defaults_workspace_mode_and_round_trips_explicit_mode() {
    let legacy: ThreadCreateParams =
        serde_json::from_value(json!({ "project_id": "p-1", "title": "t" })).unwrap();
    assert!(legacy.workspace_mode.is_none());

    let explicit: ThreadCreateParams =
        serde_json::from_value(json!({ "workspace_mode": "worktree" })).unwrap();
    assert!(matches!(
        explicit.workspace_mode,
        Some(WorkspaceMode::Worktree)
    ));
    assert_eq!(
        serde_json::to_value(explicit).unwrap()["workspace_mode"],
        json!("worktree")
    );
}

#[test]
fn workspaces_response_round_trips_collection_and_ignores_unknown_extras() {
    let response: WorkspacesResponse = serde_json::from_value(json!({
        "workspaces": [{ "workspace_id": "ws-1", "kind": "worktree", "status": "active" }],
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["workspaces"][0]["workspace_id"], json!("ws-1"));
    assert!(value.get("future").is_none());
}

#[test]
fn workspace_reopen_result_round_trips_branch_truth_and_ignores_extras() {
    let reopened: WorkspaceReopenResult = serde_json::from_value(json!({
        "workspace": { "workspace_id": "ws-1", "status": "active" },
        "branch_recreated": false,
        "branch_integrated": true,
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&reopened).unwrap();
    assert_eq!(value["workspace"]["workspace_id"], json!("ws-1"));
    assert_eq!(value["workspace"]["status"], json!("active"));
    assert_eq!(value["branch_recreated"], json!(false));
    assert_eq!(value["branch_integrated"], json!(true));
    assert!(value.get("future").is_none());
}

#[test]
fn workspace_finish_result_round_trips_commit_and_cleanup_fields() {
    let finished: WorkspaceFinishResult = serde_json::from_value(json!({
        "workspace": { "workspace_id": "ws-1", "status": "cleaned" },
        "target_branch": "main",
        "committed": true,
        "commit_sha": "commit-sha",
        "merged_commit_sha": "merge-sha",
        "cancelled_approval_ids": ["ap-1"]
    }))
    .unwrap();
    let value = serde_json::to_value(&finished).unwrap();
    assert_eq!(value["workspace"]["workspace_id"], json!("ws-1"));
    assert_eq!(value["target_branch"], json!("main"));
    assert_eq!(value["committed"], json!(true));
    assert_eq!(value["commit_sha"], json!("commit-sha"));
    assert_eq!(value["merged_commit_sha"], json!("merge-sha"));
    assert_eq!(value["cancelled_approval_ids"], json!(["ap-1"]));

    let clean: WorkspaceFinishResult = serde_json::from_value(json!({
        "workspace": { "workspace_id": "ws-2" },
        "target_branch": "main",
        "committed": false,
        "merged_commit_sha": "merge-sha"
    }))
    .unwrap();
    assert!(!clean.committed);
    assert_eq!(clean.commit_sha, None);
}

#[test]
fn workspace_merge_and_clean_results_round_trip_identity_fields() {
    let merged: WorkspaceMergeResult = serde_json::from_value(json!({
        "workspace": { "workspace_id": "ws-1" },
        "target_branch": "main",
        "merged_commit_sha": "abc123"
    }))
    .unwrap();
    let value = serde_json::to_value(&merged).unwrap();
    assert_eq!(value["workspace"]["workspace_id"], json!("ws-1"));
    assert_eq!(value["target_branch"], json!("main"));
    assert_eq!(value["merged_commit_sha"], json!("abc123"));

    let cleaned: WorkspaceCleanResult = serde_json::from_value(json!({
        "workspace": { "workspace_id": "ws-1" },
        "cancelled_approval_ids": ["ap-1", "ap-2"]
    }))
    .unwrap();
    let value = serde_json::to_value(&cleaned).unwrap();
    assert_eq!(value["workspace"]["workspace_id"], json!("ws-1"));
    assert_eq!(value["cancelled_approval_ids"], json!(["ap-1", "ap-2"]));
}

#[test]
fn workspace_commit_and_push_results_round_trip_identity_fields() {
    let committed: WorkspaceCommitResult = serde_json::from_value(json!({
        "workspace": { "workspace_id": "ws-1", "status": "active" },
        "commit_sha": "abc123",
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&committed).unwrap();
    assert_eq!(value["workspace"]["workspace_id"], json!("ws-1"));
    assert_eq!(value["commit_sha"], json!("abc123"));
    assert!(value.get("future").is_none());

    let pushed: WorkspacePushResult = serde_json::from_value(json!({
        "workspace": { "workspace_id": "ws-2" },
        "branch": "feature/x"
    }))
    .unwrap();
    let value = serde_json::to_value(&pushed).unwrap();
    assert_eq!(value["workspace"]["workspace_id"], json!("ws-2"));
    assert_eq!(value["branch"], json!("feature/x"));

    let defaulted: WorkspaceCommitResult = serde_json::from_value(json!({})).unwrap();
    assert_eq!(defaulted.commit_sha, "");
}

// ---- Checkpoints and rollback ---------------------------------------------

#[test]
fn checkpoint_skipped_files_warning_activity_kind_round_trips() {
    let kind: ActivityKind =
        serde_json::from_value(json!("checkpoint_skipped_files_warning")).unwrap();
    assert!(matches!(kind, ActivityKind::CheckpointSkippedFilesWarning));
    assert_eq!(
        serde_json::to_value(kind).unwrap(),
        json!("checkpoint_skipped_files_warning")
    );
}

#[test]
fn checkpoint_kind_round_trips_known_kinds_and_unknown() {
    let turn: CheckpointKind = serde_json::from_value(json!("turn")).unwrap();
    assert!(matches!(turn, CheckpointKind::Turn));
    assert_eq!(serde_json::to_value(turn).unwrap(), json!("turn"));

    let pre: CheckpointKind = serde_json::from_value(json!("pre_rollback")).unwrap();
    assert!(matches!(pre, CheckpointKind::PreRollback));
    assert_eq!(serde_json::to_value(pre).unwrap(), json!("pre_rollback"));

    let unknown: CheckpointKind = serde_json::from_value(json!("snapshot")).unwrap();
    assert!(matches!(unknown, CheckpointKind::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn restore_mode_round_trips_both_modes_and_unknown() {
    let files: RestoreMode = serde_json::from_value(json!("files_and_conversation")).unwrap();
    assert!(matches!(files, RestoreMode::FilesAndConversation));
    assert_eq!(
        serde_json::to_value(files).unwrap(),
        json!("files_and_conversation")
    );

    let conversation: RestoreMode = serde_json::from_value(json!("conversation_only")).unwrap();
    assert!(matches!(conversation, RestoreMode::ConversationOnly));
    assert_eq!(
        serde_json::to_value(conversation).unwrap(),
        json!("conversation_only")
    );

    let unknown: RestoreMode = serde_json::from_value(json!("everything")).unwrap();
    assert!(matches!(unknown, RestoreMode::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn checkpoint_dtos_tolerate_missing_fields_and_unknown_extras() {
    let record: CheckpointRecord = serde_json::from_value(json!({
        "checkpoint_id": "cp-1",
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(value["checkpoint_id"], json!("cp-1"));
    assert!(value.get("future").is_none());

    let response: CheckpointsResponse = serde_json::from_value(json!({
        "checkpoints": [{ "checkpoint_id": "cp-1" }]
    }))
    .unwrap();
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["checkpoints"][0]["checkpoint_id"], json!("cp-1"));

    let empty: CheckpointsResponse = serde_json::from_value(json!({})).unwrap();
    assert!(serde_json::to_value(empty).unwrap()["checkpoints"].is_array());
}

#[test]
fn checkpoint_restore_result_round_trips_confirmation_and_rollback_fields() {
    let result: CheckpointRestoreResult = serde_json::from_value(json!({
        "confirmation_required": true,
        "affected_skipped_files": ["a.txt"],
        "pre_rollback_checkpoint_id": "cp-pre",
        "rolled_back_turn_ids": ["u-2", "u-3"]
    }))
    .unwrap();

    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["confirmation_required"], json!(true));
    assert_eq!(value["affected_skipped_files"], json!(["a.txt"]));
    assert_eq!(value["pre_rollback_checkpoint_id"], json!("cp-pre"));
    assert_eq!(value["rolled_back_turn_ids"], json!(["u-2", "u-3"]));
}

#[test]
fn checkpoint_undo_result_round_trips_thread_and_restored_ids() {
    let result: CheckpointUndoResult = serde_json::from_value(json!({
        "thread_id": "t-1",
        "restored_pre_rollback_checkpoint_id": "cp-pre",
        "restored_turn_ids": ["u-2"]
    }))
    .unwrap();

    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(
        value["restored_pre_rollback_checkpoint_id"],
        json!("cp-pre")
    );
    assert_eq!(value["restored_turn_ids"], json!(["u-2"]));
}

#[test]
fn rollback_fields_default_to_absent_and_round_trip_when_present() {
    let legacy: Turn = serde_json::from_value(json!({ "turn_id": "u-1" })).unwrap();
    assert!(legacy.rolled_back_at.is_none());
    assert!(legacy.rolled_back_by_checkpoint_id.is_none());

    let rolled_back: Turn = serde_json::from_value(json!({
        "turn_id": "u-2",
        "rolled_back_at": 1700000000000i64,
        "rolled_back_by_checkpoint_id": "cp-1"
    }))
    .unwrap();
    assert_eq!(rolled_back.rolled_back_at, Some(1700000000000));
    assert_eq!(
        rolled_back.rolled_back_by_checkpoint_id.as_deref(),
        Some("cp-1")
    );

    let value = serde_json::to_value(&rolled_back).unwrap();
    assert_eq!(value["rolled_back_at"], json!(1700000000000i64));
    assert_eq!(value["rolled_back_by_checkpoint_id"], json!("cp-1"));
}

// ---- Queue manipulation ----------------------------------------------------

#[test]
fn queue_reorder_result_round_trips_thread_and_queued_turns() {
    let result: QueueReorderResult = serde_json::from_value(json!({
        "thread_id": "t-1",
        "queued_turns": [{ "turn_id": "u-2", "status": "queued", "queue_position": 1 }]
    }))
    .unwrap();

    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(value["queued_turns"][0]["turn_id"], json!("u-2"));
    assert_eq!(value["queued_turns"][0]["queue_position"], json!(1));
}

#[test]
fn promote_dispatch_outcome_round_trips_every_outcome_and_unknown() {
    for wire in [
        "steer_active",
        "stage_for_ready",
        "restart_active",
        "start_immediately",
        "queue_after_active",
    ] {
        let outcome: PromoteDispatchOutcome = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(outcome.as_str(), wire);
        assert_eq!(serde_json::to_value(outcome).unwrap(), json!(wire));
    }
    let unknown: PromoteDispatchOutcome = serde_json::from_value(json!("teleport")).unwrap();
    assert!(matches!(unknown, PromoteDispatchOutcome::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn promote_to_steer_result_round_trips_turn_dispatch_and_queue_held() {
    let result: PromoteToSteerResult = serde_json::from_value(json!({
        "turn": { "turn_id": "u-3", "status": "queued" },
        "dispatch": "steer_active",
        "queue_held": true
    }))
    .unwrap();

    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["turn"]["turn_id"], json!("u-3"));
    assert_eq!(value["dispatch"], json!("steer_active"));
    assert_eq!(value["queue_held"], json!(true));
}

// ---- Quick actions and trust ------------------------------------------------

#[test]
fn quick_action_trust_enums_round_trip_known_values_and_unknown() {
    let trusted: QuickActionTrustStatus = serde_json::from_value(json!("trusted")).unwrap();
    assert!(matches!(trusted, QuickActionTrustStatus::Trusted));
    assert_eq!(serde_json::to_value(trusted).unwrap(), json!("trusted"));

    let untrusted: QuickActionTrustStatus = serde_json::from_value(json!("untrusted")).unwrap();
    assert!(matches!(untrusted, QuickActionTrustStatus::Untrusted));
    assert_eq!(serde_json::to_value(untrusted).unwrap(), json!("untrusted"));

    let changed: QuickActionTrustStatus = serde_json::from_value(json!("hash_changed")).unwrap();
    assert!(matches!(changed, QuickActionTrustStatus::HashChanged));
    assert_eq!(
        serde_json::to_value(changed).unwrap(),
        json!("hash_changed")
    );

    let unknown: QuickActionTrustStatus = serde_json::from_value(json!("vetted")).unwrap();
    assert!(matches!(unknown, QuickActionTrustStatus::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn action_approval_status_round_trips_every_status_and_unknown() {
    for wire in [
        "pending",
        "allowed_once",
        "trusted_always",
        "denied",
        "cancelled",
    ] {
        let status: ActionApprovalStatus = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(status.as_str(), wire);
        assert_eq!(serde_json::to_value(status).unwrap(), json!(wire));
    }
    let unknown: ActionApprovalStatus = serde_json::from_value(json!("expired")).unwrap();
    assert!(matches!(unknown, ActionApprovalStatus::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn action_approval_outcome_round_trips_every_outcome_and_unknown() {
    for wire in ["allow_once", "trust_always", "denied"] {
        let outcome: ActionApprovalOutcome = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(outcome.as_str(), wire);
        assert_eq!(serde_json::to_value(outcome).unwrap(), json!(wire));
    }
    // Explicit variant names are part of the stable public wire surface.
    assert!(matches!(
        serde_json::from_value::<ActionApprovalOutcome>(json!("allow_once")).unwrap(),
        ActionApprovalOutcome::AllowOnce
    ));
    assert!(matches!(
        serde_json::from_value::<ActionApprovalOutcome>(json!("trust_always")).unwrap(),
        ActionApprovalOutcome::TrustAlways
    ));
    assert!(matches!(
        serde_json::from_value::<ActionApprovalOutcome>(json!("denied")).unwrap(),
        ActionApprovalOutcome::Denied
    ));
    let unknown: ActionApprovalOutcome = serde_json::from_value(json!("maybe")).unwrap();
    assert!(matches!(unknown, ActionApprovalOutcome::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn action_approval_round_trips_all_wire_fields_and_ignores_extras() {
    let approval: ActionApproval = serde_json::from_value(json!({
        "approval_id": "ap-1",
        "workspace_id": "ws-1",
        "thread_id": "t-1",
        "action_id": "a-1",
        "command_sha256": "sha-1",
        "canonical_commands": ["echo hi"],
        "status": "pending",
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&approval).unwrap();
    assert_eq!(value["approval_id"], json!("ap-1"));
    assert_eq!(value["workspace_id"], json!("ws-1"));
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(value["action_id"], json!("a-1"));
    assert_eq!(value["command_sha256"], json!("sha-1"));
    assert_eq!(value["canonical_commands"], json!(["echo hi"]));
    assert_eq!(value["status"], json!("pending"));
    assert!(value.get("future").is_none());
}

#[test]
fn quick_action_config_dtos_tolerate_missing_fields_and_unknown_extras() {
    let command: QuickActionCommand = serde_json::from_value(json!({
        "action_id": "a-1",
        "command": "echo hi",
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&command).unwrap();
    assert!(value.is_object());
    assert!(value.get("future").is_none());
    let back: QuickActionCommand = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(back).unwrap(), value);

    let summary: QuickActionSummary =
        serde_json::from_value(json!({ "action_id": "a-1", "future": true })).unwrap();
    let value = serde_json::to_value(&summary).unwrap();
    assert!(value.is_object());
    assert!(value.get("future").is_none());

    let warning: TrustWarning =
        serde_json::from_value(json!({ "action_id": "a-1", "message": "untrusted" })).unwrap();
    let value = serde_json::to_value(&warning).unwrap();
    assert!(value.is_object());
}

#[test]
fn quick_actions_response_round_trips_actions_warnings_and_pending_approvals() {
    let response: QuickActionsResponse = serde_json::from_value(json!({
        "workspace_id": "ws-1",
        "actions": [{ "action_id": "a-1" }],
        "warnings": [{ "action_id": "a-1" }],
        "pending_approvals": [{ "approval_id": "ap-1" }]
    }))
    .unwrap();

    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["workspace_id"], json!("ws-1"));
    assert_eq!(value["actions"][0]["action_id"], json!("a-1"));
    assert_eq!(value["warnings"][0]["action_id"], json!("a-1"));
    assert_eq!(value["pending_approvals"][0]["approval_id"], json!("ap-1"));
}

#[test]
fn quick_action_run_result_tags_started_approval_required_and_unknown() {
    let started: QuickActionRunResult = serde_json::from_value(json!({
        "outcome": "started",
        "workspace_id": "ws-1",
        "action_id": "a-1",
        "pty_session_id": "pty-1"
    }))
    .unwrap();
    assert!(matches!(started, QuickActionRunResult::Started { .. }));
    let value = serde_json::to_value(&started).unwrap();
    assert_eq!(value["outcome"], json!("started"));
    assert_eq!(value["pty_session_id"], json!("pty-1"));

    let approval: QuickActionRunResult = serde_json::from_value(json!({
        "outcome": "approval_required",
        "workspace_id": "ws-1",
        "approval": { "approval_id": "ap-1" }
    }))
    .unwrap();
    assert!(matches!(
        approval,
        QuickActionRunResult::ApprovalRequired { .. }
    ));
    let value = serde_json::to_value(&approval).unwrap();
    assert_eq!(value["outcome"], json!("approval_required"));
    assert_eq!(value["approval"]["approval_id"], json!("ap-1"));

    let unknown: QuickActionRunResult =
        serde_json::from_value(json!({ "outcome": "future_outcome" })).unwrap();
    assert!(matches!(unknown, QuickActionRunResult::Unknown));
    assert_eq!(
        serde_json::to_value(unknown).unwrap()["outcome"],
        json!("unknown")
    );
}

#[test]
fn action_approval_respond_result_round_trips_optional_pty_session() {
    let with_session: ActionApprovalRespondResult = serde_json::from_value(json!({
        "approval": { "approval_id": "ap-1" },
        "workspace_id": "ws-1",
        "pty_session_id": "pty-1"
    }))
    .unwrap();
    let value = serde_json::to_value(&with_session).unwrap();
    assert_eq!(value["approval"]["approval_id"], json!("ap-1"));
    assert_eq!(value["workspace_id"], json!("ws-1"));
    assert_eq!(value["pty_session_id"], json!("pty-1"));

    let denied: ActionApprovalRespondResult = serde_json::from_value(json!({
        "approval": { "approval_id": "ap-1" },
        "workspace_id": "ws-1"
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(denied).unwrap()["pty_session_id"],
        json!(null)
    );
}

// ---- PTY DTOs and text control frames --------------------------------------

#[test]
fn pty_session_status_round_trips_known_states_and_unknown() {
    let running: PtySessionStatus = serde_json::from_value(json!("running")).unwrap();
    assert!(matches!(running, PtySessionStatus::Running));
    assert_eq!(serde_json::to_value(running).unwrap(), json!("running"));

    let exited: PtySessionStatus = serde_json::from_value(json!("exited")).unwrap();
    assert!(matches!(exited, PtySessionStatus::Exited));
    assert_eq!(serde_json::to_value(exited).unwrap(), json!("exited"));

    let unknown: PtySessionStatus = serde_json::from_value(json!("zombie")).unwrap();
    assert!(matches!(unknown, PtySessionStatus::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn pty_session_info_round_trips_exit_code_and_defaults_it_to_absent() {
    let running: PtySessionInfo = serde_json::from_value(json!({ "status": "running" })).unwrap();
    let value = serde_json::to_value(&running).unwrap();
    assert_eq!(value["status"], json!("running"));
    assert_eq!(value["exit_code"], json!(null));

    let exited: PtySessionInfo =
        serde_json::from_value(json!({ "status": "exited", "exit_code": 2 })).unwrap();
    let value = serde_json::to_value(&exited).unwrap();
    assert_eq!(value["status"], json!("exited"));
    assert_eq!(value["exit_code"], json!(2));
}

#[test]
fn pty_create_request_and_sessions_response_tolerate_missing_fields_and_extras() {
    let request: PtyCreateRequest = serde_json::from_value(json!({
        "workspace_id": "ws-1",
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&request).unwrap();
    assert!(value.is_object());
    assert!(value.get("future").is_none());

    let response: PtySessionsResponse = serde_json::from_value(json!({
        "sessions": [{ "session_id": "pty-1", "status": "running" }],
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["sessions"][0]["status"], json!("running"));
    assert!(value.get("future").is_none());
}

#[test]
fn pty_client_resize_frame_round_trips_and_unknown_type_falls_back() {
    let resize: PtyClientMessage = serde_json::from_value(json!({
        "type": "resize",
        "cols": 120,
        "rows": 40,
        "future": true
    }))
    .unwrap();
    assert!(matches!(resize, PtyClientMessage::Resize { .. }));
    let value = serde_json::to_value(&resize).unwrap();
    assert_eq!(value["type"], json!("resize"));
    assert_eq!(value["cols"], json!(120));
    assert_eq!(value["rows"], json!(40));
    assert!(value.get("future").is_none());

    let unknown: PtyClientMessage =
        serde_json::from_value(json!({ "type": "future_frame" })).unwrap();
    assert!(matches!(unknown, PtyClientMessage::Unknown));
    assert_eq!(
        serde_json::to_value(unknown).unwrap()["type"],
        json!("unknown")
    );
}

#[test]
fn pty_server_exit_error_and_unknown_frames_round_trip() {
    let exit: PtyServerMessage =
        serde_json::from_value(json!({ "type": "exit", "exit_code": 0 })).unwrap();
    assert!(matches!(exit, PtyServerMessage::Exit { .. }));
    assert_eq!(serde_json::to_value(exit).unwrap()["exit_code"], json!(0));

    let error: PtyServerMessage = serde_json::from_value(json!({
        "type": "error",
        "code": "git_unavailable",
        "message": "git missing"
    }))
    .unwrap();
    assert!(matches!(error, PtyServerMessage::Error { .. }));
    let value = serde_json::to_value(&error).unwrap();
    assert_eq!(value["type"], json!("error"));
    assert_eq!(value["code"], json!("git_unavailable"));
    assert_eq!(value["message"], json!("git missing"));

    let unknown: PtyServerMessage =
        serde_json::from_value(json!({ "type": "future_frame" })).unwrap();
    assert!(matches!(unknown, PtyServerMessage::Unknown));
    assert_eq!(
        serde_json::to_value(unknown).unwrap()["type"],
        json!("unknown")
    );
}

// ---- Paginated diff and attachment DTOs ------------------------------------

#[test]
fn diff_dtos_tolerate_missing_fields_and_unknown_extras() {
    let summary: DiffFileSummary = serde_json::from_value(json!({
        "path": "src/main.rs",
        "additions": 2,
        "deletions": 1,
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&summary).unwrap();
    assert_eq!(value["path"], json!("src/main.rs"));
    assert!(value.get("future").is_none());

    let patch: DiffFilePatch = serde_json::from_value(json!({
        "path": "src/main.rs",
        "patch": "@@ -1 +1 @@",
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&patch).unwrap();
    assert_eq!(value["path"], json!("src/main.rs"));
    assert!(value.get("future").is_none());

    let page: PaginatedDiffResponse = serde_json::from_value(json!({ "future": true })).unwrap();
    let value = serde_json::to_value(&page).unwrap();
    assert!(value.is_object());
    assert!(value.get("future").is_none());
    let back: PaginatedDiffResponse = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(back).unwrap(), value);
}

#[test]
fn attachment_dtos_tolerate_missing_fields_and_unknown_extras() {
    let info: AttachmentInfo = serde_json::from_value(json!({
        "attachment_id": "att-1",
        "name": "a.txt",
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&info).unwrap();
    assert_eq!(value["attachment_id"], json!("att-1"));
    assert!(value.get("future").is_none());

    let response: AttachmentsResponse = serde_json::from_value(json!({
        "attachments": [{ "attachment_id": "att-1" }],
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["attachments"][0]["attachment_id"], json!("att-1"));
    assert!(value.get("future").is_none());
}

// ---- Additive commands, events and subscription defaults --------------------

/// A known method either decodes to a real variant or is rejected for an incomplete payload;
/// only an unrecognized method takes the `Unknown` fallback.
fn command_method_is_known(method: &str) -> bool {
    match serde_json::from_value::<Command>(json!({ "method": method })) {
        Ok(Command::Unknown) => false,
        Ok(_) | Err(_) => true,
    }
}

/// A known event type either decodes to a real variant or is rejected for an incomplete payload;
/// only an unrecognized type takes the `Unknown` fallback.
fn event_type_is_known(event_type: &str) -> bool {
    match serde_json::from_value::<ServerEvent>(json!({ "type": event_type })) {
        Ok(ServerEvent::Unknown) => false,
        Ok(_) | Err(_) => true,
    }
}

#[test]
fn additive_commands_are_recognized_instead_of_falling_back_to_unknown() {
    for method in [
        "queued_turn_edit",
        "queued_turn_reorder",
        "queued_turn_promote_to_steer",
        "workspace_merge",
        "workspace_clean",
        "workspace_finish",
        "workspace_commit",
        "workspace_push",
        "workspace_reopen",
        "checkpoint_restore",
        "checkpoint_undo_restore",
        "quick_action_run",
        "action_approval_respond",
        "thread_archive",
        "thread_unarchive",
        "thread_delete",
        "thread_cleanup",
        "subagent_history",
    ] {
        assert!(command_method_is_known(method), "{method} must be known");
    }
}

#[test]
fn additive_event_types_are_recognized_instead_of_falling_back_to_unknown() {
    for event_type in [
        "workspace_updated",
        "workspace_files_changed",
        "checkpoint_created",
        "checkpoint_restored",
        "action_approval_requested",
        "action_approval_resolved",
        "quick_actions_updated",
        "subagent_started",
        "subagent_delta",
        "subagent_completed",
    ] {
        assert!(
            event_type_is_known(event_type),
            "{event_type} must be known"
        );
    }
}

#[test]
fn action_approval_events_carry_approval_workspace_and_optional_pty_session() {
    for event_type in ["action_approval_requested", "action_approval_resolved"] {
        let event: ServerEvent = serde_json::from_value(json!({
            "type": event_type,
            "approval": { "approval_id": "ap-1", "status": "pending" },
            "workspace_id": "ws-1",
            "pty_session_id": "pty-1",
            "future": true
        }))
        .unwrap();

        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], json!(event_type));
        assert_eq!(value["approval"]["approval_id"], json!("ap-1"));
        assert_eq!(value["workspace_id"], json!("ws-1"));
        assert_eq!(value["pty_session_id"], json!("pty-1"));
        assert!(value.get("future").is_none());
    }

    let resolved: ServerEvent = serde_json::from_value(json!({
        "type": "action_approval_resolved",
        "approval": { "approval_id": "ap-1" },
        "workspace_id": "ws-1"
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(resolved).unwrap()["pty_session_id"],
        json!(null)
    );
}

#[test]
fn legacy_thread_subscribe_result_defaults_approval_and_attachment_lists() {
    let result: ThreadSubscribeResult = serde_json::from_value(json!({
        "thread": { "thread_id": "t-1" },
        "committed_seq": 7
    }))
    .unwrap();
    assert!(result.action_approvals.is_empty());
    assert!(result.attachments.is_empty());

    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["action_approvals"], json!([]));
    assert_eq!(value["attachments"], json!([]));

    let populated: ThreadSubscribeResult = serde_json::from_value(json!({
        "action_approvals": [{ "approval_id": "ap-1" }],
        "attachments": [{ "attachment_id": "att-1" }]
    }))
    .unwrap();
    let value = serde_json::to_value(&populated).unwrap();
    assert_eq!(value["action_approvals"][0]["approval_id"], json!("ap-1"));
    assert_eq!(value["attachments"][0]["attachment_id"], json!("att-1"));
}

#[test]
fn additive_error_codes_round_trip_and_legacy_codes_stay_usable() {
    for wire in [
        "git_unavailable",
        "worktree_conflict",
        "dirty_worktree",
        "restore_blocked",
        "quota_exceeded",
        "payload_too_large",
        "approval_already_resolved",
    ] {
        let code: ErrorCode = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(code.as_str(), wire);
        assert_eq!(serde_json::to_value(code).unwrap(), json!(wire));
    }

    assert!(matches!(
        serde_json::from_value::<ErrorCode>(json!("git_unavailable")).unwrap(),
        ErrorCode::GitUnavailable
    ));
    assert!(matches!(
        serde_json::from_value::<ErrorCode>(json!("worktree_conflict")).unwrap(),
        ErrorCode::WorktreeConflict
    ));
    assert!(matches!(
        serde_json::from_value::<ErrorCode>(json!("dirty_worktree")).unwrap(),
        ErrorCode::DirtyWorktree
    ));
    assert!(matches!(
        serde_json::from_value::<ErrorCode>(json!("restore_blocked")).unwrap(),
        ErrorCode::RestoreBlocked
    ));
    assert!(matches!(
        serde_json::from_value::<ErrorCode>(json!("quota_exceeded")).unwrap(),
        ErrorCode::QuotaExceeded
    ));
    assert!(matches!(
        serde_json::from_value::<ErrorCode>(json!("brand_new_error")).unwrap(),
        ErrorCode::Unknown
    ));
}

// ---- Federation, ecosystem and diagnostics wire types -----------------------

#[test]
fn remote_host_summary_tolerates_missing_fields_and_extras() {
    let host: RemoteHostSummary = serde_json::from_value(json!({
        "host_id": "rh-1",
        "display_name": "Remote One",
        "base_url": "http://127.0.0.1:7420",
        "ws_url": "ws://127.0.0.1:7420/ws/rpc",
        "token_id": "tok-1",
        "enabled": true,
        "created_at": 1700000000000i64,
        "updated_at": 1700000000001i64,
        "future_flag": true
    }))
    .unwrap();

    let value = serde_json::to_value(&host).unwrap();
    assert_eq!(value["host_id"], json!("rh-1"));
    assert_eq!(value["base_url"], json!("http://127.0.0.1:7420"));
    assert_eq!(value["token_id"], json!("tok-1"));
    assert_eq!(value["enabled"], json!(true));
    assert!(value.get("future_flag").is_none());

    let legacy: RemoteHostSummary = serde_json::from_value(json!({ "host_id": "rh-2" })).unwrap();
    assert!(serde_json::to_value(legacy).unwrap().is_object());
}

#[test]
fn remote_hosts_response_round_trips_hosts_and_ignores_extras() {
    let response: RemoteHostsResponse = serde_json::from_value(json!({
        "hosts": [{ "host_id": "rh-1" }, { "host_id": "rh-2" }],
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["hosts"][0]["host_id"], json!("rh-1"));
    assert_eq!(value["hosts"][1]["host_id"], json!("rh-2"));
    assert!(value.get("future").is_none());

    let empty: RemoteHostsResponse = serde_json::from_value(json!({})).unwrap();
    assert_eq!(serde_json::to_value(empty).unwrap()["hosts"], json!([]));
}

#[test]
fn create_remote_host_request_optional_fields_default_to_null() {
    let empty: CreateRemoteHostRequest = serde_json::from_value(json!({})).unwrap();
    let value = serde_json::to_value(empty).unwrap();
    assert!(value.get("pairing_code").is_some());
    assert_eq!(value["pairing_code"], json!(null));
    assert!(value.get("token").is_some());
    assert_eq!(value["token"], json!(null));

    let explicit: CreateRemoteHostRequest = serde_json::from_value(json!({
        "display_name": "Remote One",
        "base_url": "http://127.0.0.1:7420",
        "pairing_code": "pair-1",
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(explicit).unwrap();
    assert_eq!(value["pairing_code"], json!("pair-1"));
    assert_eq!(value["token"], json!(null));
    assert!(value.get("future").is_none());
}

#[test]
fn update_remote_host_request_optional_fields_default_to_null() {
    let empty: UpdateRemoteHostRequest = serde_json::from_value(json!({})).unwrap();
    let value = serde_json::to_value(empty).unwrap();
    for field in ["display_name", "base_url", "enabled"] {
        assert!(
            value.get(field).is_some(),
            "{field} must appear on the wire"
        );
        assert_eq!(value[field], json!(null), "{field} must serialize as null");
    }

    let explicit: UpdateRemoteHostRequest =
        serde_json::from_value(json!({ "display_name": "Renamed", "enabled": false })).unwrap();
    let value = serde_json::to_value(explicit).unwrap();
    assert_eq!(value["display_name"], json!("Renamed"));
    assert_eq!(value["enabled"], json!(false));
    assert_eq!(value["base_url"], json!(null));
}

#[test]
fn update_remote_host_request_carries_pairing_code_and_token_on_the_wire() {
    let request: UpdateRemoteHostRequest = serde_json::from_value(json!({
        "display_name": "Renamed",
        "base_url": "http://127.0.0.1:9102",
        "pairing_code": "0123456789abcdef0123",
        "token": "explicit-token",
        "future_field": true
    }))
    .unwrap();
    let value = serde_json::to_value(&request).unwrap();
    assert_eq!(value["display_name"], json!("Renamed"));
    assert_eq!(value["base_url"], json!("http://127.0.0.1:9102"));
    assert!(
        value.get("pairing_code").is_some(),
        "pairing_code must be a declared optional field on the wire"
    );
    assert_eq!(value["pairing_code"], json!("0123456789abcdef0123"));
    assert!(
        value.get("token").is_some(),
        "token must be a declared optional field on the wire"
    );
    assert_eq!(value["token"], json!("explicit-token"));
    assert!(value.get("future_field").is_none());
}

#[test]
fn update_remote_host_request_legacy_json_defaults_new_credentials_to_null() {
    let legacy: UpdateRemoteHostRequest = serde_json::from_value(json!({
        "display_name": "Legacy",
        "enabled": false,
        "future_field": 1
    }))
    .unwrap();
    let value = serde_json::to_value(&legacy).unwrap();
    assert_eq!(value["display_name"], json!("Legacy"));
    assert_eq!(value["enabled"], json!(false));
    assert!(
        value.get("pairing_code").is_some(),
        "legacy JSON must round-trip with an explicit null pairing_code"
    );
    assert_eq!(value["pairing_code"], json!(null));
    assert!(
        value.get("token").is_some(),
        "legacy JSON must round-trip with an explicit null token"
    );
    assert_eq!(value["token"], json!(null));
    assert!(value.get("future_field").is_none());
}

#[test]
fn remote_host_credentials_response_round_trips_token_and_ignores_extras() {
    let creds: RemoteHostCredentialsResponse = serde_json::from_value(json!({
        "host_id": "rh-1",
        "base_url": "http://127.0.0.1:7420",
        "ws_url": "ws://127.0.0.1:7420/ws/rpc",
        "token": "secret-token",
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&creds).unwrap();
    assert_eq!(value["host_id"], json!("rh-1"));
    assert_eq!(value["ws_url"], json!("ws://127.0.0.1:7420/ws/rpc"));
    assert_eq!(value["token"], json!("secret-token"));
    assert!(value.get("future").is_none());
}

#[test]
fn fs_list_entry_kind_round_trips_known_kinds_and_unknown() {
    for wire in ["file", "directory"] {
        let kind: FsListEntryKind = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(wire));
    }
    let unknown: FsListEntryKind = serde_json::from_value(json!("symlink")).unwrap();
    assert!(matches!(unknown, FsListEntryKind::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn fs_list_entry_tolerates_missing_fields_and_unknown_extras() {
    let entry: FsListEntry = serde_json::from_value(json!({
        "name": "a.txt",
        "path": "/roots/proj/a.txt",
        "kind": "file",
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&entry).unwrap();
    assert_eq!(value["name"], json!("a.txt"));
    assert_eq!(value["path"], json!("/roots/proj/a.txt"));
    assert_eq!(value["kind"], json!("file"));
    assert!(value.get("future").is_none());

    let legacy: FsListEntry = serde_json::from_value(json!({})).unwrap();
    assert!(serde_json::to_value(legacy).unwrap().is_object());
}

#[test]
fn fs_list_single_root_view_round_trips() {
    let response: FsListResponse = serde_json::from_value(json!({
        "current_path": "/roots/proj",
        "parent_path": null,
        "roots": ["/roots/proj"],
        "entries": [{ "name": "a.txt", "path": "/roots/proj/a.txt", "kind": "file" }],
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["current_path"], json!("/roots/proj"));
    assert_eq!(value["parent_path"], json!(null));
    assert_eq!(value["roots"], json!(["/roots/proj"]));
    assert_eq!(value["entries"][0]["name"], json!("a.txt"));
    assert!(value.get("future").is_none());
}

#[test]
fn fs_list_multi_root_virtual_view_matches_roots_to_entries() {
    let response: FsListResponse = serde_json::from_value(json!({
        "current_path": "",
        "parent_path": null,
        "roots": ["/roots/a", "/roots/b"],
        "entries": [
            { "name": "a", "path": "/roots/a", "kind": "directory" },
            { "name": "b", "path": "/roots/b", "kind": "directory" }
        ]
    }))
    .unwrap();

    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["current_path"], json!(""));
    assert_eq!(value["parent_path"], json!(null));
    assert_eq!(value["roots"], json!(["/roots/a", "/roots/b"]));
    assert_eq!(value["entries"][0]["path"], value["roots"][0]);
    assert_eq!(value["entries"][1]["path"], value["roots"][1]);
}

#[test]
fn pull_request_state_round_trips_all_states_and_unknown() {
    for wire in ["open", "draft", "merged", "closed"] {
        let state: PullRequestState = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(serde_json::to_value(state).unwrap(), json!(wire));
    }
    assert!(matches!(
        serde_json::from_value::<PullRequestState>(json!("open")).unwrap(),
        PullRequestState::Open
    ));
    let unknown: PullRequestState = serde_json::from_value(json!("reopened")).unwrap();
    assert!(matches!(unknown, PullRequestState::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn pull_request_record_and_response_tolerate_missing_fields_and_extras() {
    let record: PullRequestRecord = serde_json::from_value(json!({
        "number": 42,
        "title": "Stacked change",
        "state": "draft",
        "head_branch": "feat/b",
        "base_branch": "feat/a",
        "stack_order": 2,
        "url": "https://github.com/o/r/pull/42",
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(value["number"], json!(42));
    assert_eq!(value["state"], json!("draft"));
    assert_eq!(value["stack_order"], json!(2));
    assert_eq!(value["url"], json!("https://github.com/o/r/pull/42"));
    assert!(value.get("future").is_none());

    let response: PullRequestsResponse = serde_json::from_value(json!({
        "pull_requests": [{ "number": 42, "state": "open" }],
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["pull_requests"][0]["number"], json!(42));
    assert!(value.get("future").is_none());

    let empty: PullRequestsResponse = serde_json::from_value(json!({})).unwrap();
    assert_eq!(
        serde_json::to_value(empty).unwrap()["pull_requests"],
        json!([])
    );
}

#[test]
fn text_generation_source_round_trips_sources_and_unknown() {
    for wire in ["provider_fast", "local_fallback"] {
        let source: TextGenerationSource = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(serde_json::to_value(source).unwrap(), json!(wire));
    }
    assert!(matches!(
        serde_json::from_value::<TextGenerationSource>(json!("provider_fast")).unwrap(),
        TextGenerationSource::ProviderFast
    ));
    let unknown: TextGenerationSource = serde_json::from_value(json!("hosted_api")).unwrap();
    assert!(matches!(unknown, TextGenerationSource::Unknown));
    assert_eq!(serde_json::to_value(unknown).unwrap(), json!("unknown"));
}

#[test]
fn commit_message_request_optional_fields_default_to_null() {
    let empty: CommitMessageRequest = serde_json::from_value(json!({})).unwrap();
    let value = serde_json::to_value(empty).unwrap();
    assert_eq!(value["workspace_id"], json!(null));
    assert_eq!(value["thread_id"], json!(null));

    let explicit: CommitMessageRequest =
        serde_json::from_value(json!({ "workspace_id": "ws-1", "thread_id": "t-1" })).unwrap();
    let value = serde_json::to_value(explicit).unwrap();
    assert_eq!(value["workspace_id"], json!("ws-1"));
    assert_eq!(value["thread_id"], json!("t-1"));
}

#[test]
fn commit_message_response_round_trips_message_and_source() {
    let response: CommitMessageResponse = serde_json::from_value(json!({
        "message": "feat: add federation",
        "source": "local_fallback",
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["message"], json!("feat: add federation"));
    assert_eq!(value["source"], json!("local_fallback"));
    assert!(value.get("future").is_none());
}

#[test]
fn diagnostics_runtime_summary_counters_round_trip() {
    let runtime: DiagnosticsRuntimeSummary = serde_json::from_value(json!({
        "uptime_ms": 123456,
        "thread_count": 2,
        "turn_count": 7,
        "pending_approval_count": 1,
        "device_token_count": 3,
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&runtime).unwrap();
    assert_eq!(value["uptime_ms"], json!(123456));
    assert_eq!(value["thread_count"], json!(2));
    assert_eq!(value["turn_count"], json!(7));
    assert_eq!(value["pending_approval_count"], json!(1));
    assert_eq!(value["device_token_count"], json!(3));
    assert!(value.get("future").is_none());
}

#[test]
fn diagnostics_bundle_round_trips_and_tolerates_missing_fields() {
    let bundle: DiagnosticsBundle = serde_json::from_value(json!({
        "generated_at": 1700000000000i64,
        "host": { "host_id": "h-1", "display_name": "Host One" },
        "config_toml": "[server]\nallowed_origins = []",
        "runtime": {
            "uptime_ms": 100,
            "thread_count": 1,
            "turn_count": 2,
            "pending_approval_count": 0,
            "device_token_count": 1
        },
        "log_tail": "[redacted] last line",
        "future": true
    }))
    .unwrap();

    let value = serde_json::to_value(&bundle).unwrap();
    assert_eq!(value["generated_at"], json!(1700000000000i64));
    assert_eq!(value["host"]["host_id"], json!("h-1"));
    assert_eq!(
        value["config_toml"],
        json!("[server]\nallowed_origins = []")
    );
    assert_eq!(value["runtime"]["uptime_ms"], json!(100));
    assert_eq!(value["log_tail"], json!("[redacted] last line"));
    assert!(value.get("future").is_none());

    let back: DiagnosticsBundle = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(back).unwrap(), value);

    let legacy: DiagnosticsBundle = serde_json::from_value(json!({})).unwrap();
    assert!(serde_json::to_value(legacy).unwrap().is_object());
}

#[test]
fn global_subscribe_and_session_ping_commands_are_recognized() {
    let global: Command = serde_json::from_value(json!({ "method": "global_subscribe" })).unwrap();
    assert!(matches!(global, Command::GlobalSubscribe));
    assert_eq!(
        serde_json::to_value(&global).unwrap()["method"],
        json!("global_subscribe")
    );

    let ping: Command = serde_json::from_value(json!({ "method": "session_ping" })).unwrap();
    assert!(matches!(ping, Command::SessionPing));
    assert_eq!(
        serde_json::to_value(&ping).unwrap()["method"],
        json!("session_ping")
    );
}

#[test]
fn thread_rename_command_round_trips() {
    let command: Command = serde_json::from_value(json!({
        "method": "thread_rename",
        "thread_id": "t-1",
        "title": "Renamed thread"
    }))
    .unwrap();

    assert!(matches!(command, Command::ThreadRename { .. }));
    let value = serde_json::to_value(&command).unwrap();
    assert_eq!(value["method"], json!("thread_rename"));
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(value["title"], json!("Renamed thread"));
}

#[test]
fn future_command_methods_still_map_to_unknown() {
    for method in ["future_federation_method", "global_subscribe_v2"] {
        let command: Command = serde_json::from_value(json!({ "method": method })).unwrap();
        assert!(
            matches!(command, Command::Unknown),
            "{method} must stay unknown"
        );
        assert_eq!(
            serde_json::to_value(command).unwrap()["method"],
            json!("unknown")
        );
    }
}

#[test]
fn global_subscribe_result_defaults_empty_lists_and_round_trips() {
    let empty: GlobalSubscribeResult = serde_json::from_value(json!({})).unwrap();
    assert!(empty.pending_approvals.is_empty());
    assert!(empty.pending_action_approvals.is_empty());
    assert!(empty.auth_required_threads.is_empty());
    let value = serde_json::to_value(empty).unwrap();
    assert_eq!(value["pending_approvals"], json!([]));
    assert_eq!(value["pending_action_approvals"], json!([]));
    assert_eq!(value["auth_required_threads"], json!([]));

    let populated: GlobalSubscribeResult = serde_json::from_value(json!({
        "pending_approvals": [{ "approval_id": "ap-1" }],
        "pending_action_approvals": [{ "approval_id": "aap-1" }],
        "auth_required_threads": ["t-1", "t-2"],
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(populated).unwrap();
    assert_eq!(value["pending_approvals"][0]["approval_id"], json!("ap-1"));
    assert_eq!(
        value["pending_action_approvals"][0]["approval_id"],
        json!("aap-1")
    );
    assert_eq!(value["auth_required_threads"], json!(["t-1", "t-2"]));
    assert!(value.get("future").is_none());
}

#[test]
fn pong_result_round_trips_server_time() {
    let pong: PongResult =
        serde_json::from_value(json!({ "server_time": 1700000000000i64 })).unwrap();
    let value = serde_json::to_value(&pong).unwrap();
    assert_eq!(value["server_time"], json!(1700000000000i64));

    let legacy: PongResult = serde_json::from_value(json!({})).unwrap();
    assert!(serde_json::to_value(legacy).unwrap().is_object());
}

#[test]
fn federation_events_are_recognized_and_round_trip() {
    let pr: ServerEvent = serde_json::from_value(json!({
        "type": "pull_requests_updated",
        "thread_id": "t-1",
        "pull_requests": [{ "number": 42, "state": "open" }],
        "future": true
    }))
    .unwrap();
    assert!(matches!(pr, ServerEvent::PullRequestsUpdated { .. }));
    let value = serde_json::to_value(&pr).unwrap();
    assert_eq!(value["type"], json!("pull_requests_updated"));
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(value["pull_requests"][0]["number"], json!(42));
    assert!(value.get("future").is_none());

    let hosts: ServerEvent = serde_json::from_value(json!({
        "type": "remote_hosts_updated",
        "hosts": [{ "host_id": "rh-1" }],
        "future": true
    }))
    .unwrap();
    assert!(matches!(hosts, ServerEvent::RemoteHostsUpdated { .. }));
    let value = serde_json::to_value(&hosts).unwrap();
    assert_eq!(value["type"], json!("remote_hosts_updated"));
    assert_eq!(value["hosts"][0]["host_id"], json!("rh-1"));
    assert!(value.get("future").is_none());

    let renamed: ServerEvent = serde_json::from_value(json!({
        "type": "thread_renamed",
        "thread": { "thread_id": "t-1", "title": "Renamed" },
        "future": true
    }))
    .unwrap();
    assert!(matches!(renamed, ServerEvent::ThreadRenamed { .. }));
    let value = serde_json::to_value(&renamed).unwrap();
    assert_eq!(value["type"], json!("thread_renamed"));
    assert_eq!(value["thread"]["thread_id"], json!("t-1"));
    assert_eq!(value["thread"]["title"], json!("Renamed"));
    assert!(value.get("future").is_none());

    let future: ServerEvent =
        serde_json::from_value(json!({ "type": "future_federation_event", "x": 1 })).unwrap();
    assert!(matches!(future, ServerEvent::Unknown));
}

#[test]
fn provider_summary_omitting_the_authority_flag_decodes_as_authoritative() {
    let summary: ProviderSummary = serde_json::from_value(json!({
        "provider_id": "opencode",
        "display_name": "OpenCode",
        "health": { "status": "ready" },
        "models": [{ "model_id": "opencode/default" }]
    }))
    .unwrap();

    assert!(
        summary.catalog_is_authoritative,
        "a peer that predates the flag must decode as authoritative, as it always behaved"
    );
    let value = serde_json::to_value(&summary).unwrap();
    assert_eq!(value["catalog_is_authoritative"], json!(true));
}

#[test]
fn provider_summary_authority_flag_survives_the_round_trip() {
    let summary: ProviderSummary = serde_json::from_value(json!({
        "provider_id": "gateway",
        "display_name": "Gateway",
        "health": { "status": "ready" },
        "models": [],
        "catalog_is_authoritative": false
    }))
    .unwrap();

    assert!(!summary.catalog_is_authoritative);
    let value = serde_json::to_value(&summary).unwrap();
    assert_eq!(value["catalog_is_authoritative"], json!(false));
    let back: ProviderSummary = serde_json::from_value(value).unwrap();
    assert!(!back.catalog_is_authoritative);
}

#[test]
fn providers_updated_is_a_known_server_event_and_round_trips() {
    let event: ServerEvent = serde_json::from_value(json!({
        "type": "providers_updated",
        "providers": [{
            "provider_id": "gateway",
            "display_name": "Gateway",
            "health": { "status": "ready" },
            "models": [{
                "model_id": "gateway/deepseek-v4.1-flash",
                "display_name": "DeepSeek V4.1 Flash"
            }],
            "catalog_is_authoritative": true
        }],
        "future": true
    }))
    .unwrap();

    let ServerEvent::ProvidersUpdated { providers } = &event else {
        panic!("providers_updated must decode to its known variant, not Unknown");
    };
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].provider_id, "gateway");
    assert!(providers[0].catalog_is_authoritative);
    assert_eq!(
        providers[0].models[0].model_id,
        "gateway/deepseek-v4.1-flash"
    );

    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["type"], json!("providers_updated"));
    assert_eq!(value["providers"][0]["provider_id"], json!("gateway"));
    assert!(value.get("future").is_none());
}

#[test]
fn handoff_activity_kind_round_trips_and_future_kind_is_unknown() {
    let kind: ActivityKind = serde_json::from_value(json!("handoff")).unwrap();
    assert!(matches!(kind, ActivityKind::Handoff));
    assert_eq!(serde_json::to_value(kind).unwrap(), json!("handoff"));

    let future: ActivityKind = serde_json::from_value(json!("teleport")).unwrap();
    assert!(matches!(future, ActivityKind::Unknown));
    assert_eq!(serde_json::to_value(future).unwrap(), json!("unknown"));
}

#[test]
fn host_capabilities_expose_federation_flags_with_legacy_defaults() {
    let legacy: HostCapabilities = serde_json::from_value(json!({})).unwrap();
    assert!(!legacy.supports_remote_fs);
    assert!(!legacy.supports_diagnostics);
    assert!(!legacy.supports_pr_sync);
    assert!(!legacy.supports_handoff);

    let enabled: HostCapabilities = serde_json::from_value(json!({
        "supports_remote_fs": true,
        "supports_diagnostics": true,
        "supports_pr_sync": true,
        "supports_handoff": true,
        "supports_sdk_bridge": true,
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&enabled).unwrap();
    assert_eq!(value["supports_remote_fs"], json!(true));
    assert_eq!(value["supports_diagnostics"], json!(true));
    assert_eq!(value["supports_pr_sync"], json!(true));
    assert_eq!(value["supports_handoff"], json!(true));
    assert_eq!(value["supports_sdk_bridge"], json!(true));
    assert!(value.get("future").is_none());
}

#[test]
fn hidden_project_json_stays_additive_on_the_project_dto() {
    let hidden: Project = serde_json::from_value(json!({
        "project_id": "p-hidden",
        "name": "No Project",
        "hidden": 1,
        "future_flag": true
    }))
    .unwrap();
    let value = serde_json::to_value(&hidden).unwrap();
    assert_eq!(value["project_id"], json!("p-hidden"));
    assert_eq!(value["name"], json!("No Project"));
    assert!(
        value.get("future_flag").is_none(),
        "an unknown field must stay ignored"
    );

    let legacy: Project = serde_json::from_value(json!({ "project_id": "p-legacy" })).unwrap();
    let legacy_value = serde_json::to_value(legacy).unwrap();
    assert_eq!(legacy_value["project_id"], json!("p-legacy"));
    assert!(
        legacy_value.get("auto_worktree").is_some(),
        "a missing optional auto_worktree must still round-trip"
    );
    assert_eq!(legacy_value["auto_worktree"], json!(null));
}

// Thread lifecycle: archived_at is additive and optional on the wire.
#[test]
fn thread_archived_at_is_additive_and_round_trips() {
    let legacy: Thread = serde_json::from_value(json!({
        "thread_id": "t-archive-1",
        "title": "Legacy thread",
        "future_flag": true
    }))
    .expect("a thread without archived_at and with an unknown field must deserialize");
    let legacy_value = serde_json::to_value(&legacy).unwrap();
    assert_eq!(legacy_value["thread_id"], json!("t-archive-1"));
    assert!(
        legacy_value.get("archived_at").is_some(),
        "archived_at must be a declared nullable field"
    );
    assert_eq!(legacy_value["archived_at"], json!(null));
    assert!(legacy_value.get("future_flag").is_none());

    let archived: Thread = serde_json::from_value(json!({
        "thread_id": "t-archive-2",
        "archived_at": 1_700_000_000_123i64,
        "future_flag": true
    }))
    .expect("a thread with archived_at and an unknown field must deserialize");
    let value = serde_json::to_value(&archived).unwrap();
    assert_eq!(value["archived_at"], json!(1_700_000_000_123i64));
    assert!(value.get("future_flag").is_none());
}

#[test]
fn thread_delete_event_and_lifecycle_commands_round_trip_on_the_wire() {
    let deleted: ServerEvent = serde_json::from_value(json!({
        "type": "thread_deleted",
        "thread_id": "t-deleted",
        "future_flag": true
    }))
    .expect("thread_deleted must be a known server event");
    let value = serde_json::to_value(&deleted).unwrap();
    assert_eq!(value["type"], json!("thread_deleted"));
    assert_eq!(value["thread_id"], json!("t-deleted"));
    assert!(value.get("future_flag").is_none());

    for method in ["thread_archive", "thread_unarchive", "thread_delete"] {
        let command: Command =
            serde_json::from_value(json!({ "method": method, "thread_id": "t-lifecycle" }))
                .unwrap_or_else(|_| panic!("{method} must accept a thread_id"));
        assert!(
            !matches!(command, Command::Unknown),
            "{method} must decode to a known command variant"
        );
        let value = serde_json::to_value(&command).unwrap();
        assert_eq!(value["method"], json!(method));
        assert_eq!(value["thread_id"], json!("t-lifecycle"));
    }
}

#[test]
fn thread_cleanup_command_accepts_optional_archived_before_cutoff() {
    let manual: Command = serde_json::from_value(json!({
        "method": "thread_cleanup",
        "thread_id": "t-cleanup"
    }))
    .expect("thread_cleanup must accept a thread_id without a cutoff");
    match &manual {
        Command::ThreadCleanup {
            thread_id,
            archived_before,
        } => {
            assert_eq!(thread_id, "t-cleanup");
            assert!(archived_before.is_none());
        }
        other => panic!("expected thread_cleanup, got {other:?}"),
    }
    let value = serde_json::to_value(&manual).unwrap();
    assert_eq!(value["method"], json!("thread_cleanup"));
    assert_eq!(value["archived_before"], json!(null));

    let expired: Command = serde_json::from_value(json!({
        "method": "thread_cleanup",
        "thread_id": "t-cleanup",
        "archived_before": 1_700_000_000_000i64,
        "future_flag": true
    }))
    .expect("thread_cleanup must accept an archived_before cutoff");
    match &expired {
        Command::ThreadCleanup {
            thread_id,
            archived_before,
        } => {
            assert_eq!(thread_id, "t-cleanup");
            assert_eq!(*archived_before, Some(1_700_000_000_000i64));
        }
        other => panic!("expected thread_cleanup, got {other:?}"),
    }
    let value = serde_json::to_value(&expired).unwrap();
    assert_eq!(value["archived_before"], json!(1_700_000_000_000i64));
    assert!(value.get("future_flag").is_none());
}

#[test]
fn project_delete_event_and_command_round_trip_on_the_wire() {
    let deleted: ServerEvent = serde_json::from_value(json!({
        "type": "project_deleted",
        "project_id": "p-deleted",
        "future_flag": true
    }))
    .expect("project_deleted must be a known server event");
    let value = serde_json::to_value(&deleted).unwrap();
    assert_eq!(value["type"], json!("project_deleted"));
    assert_eq!(value["project_id"], json!("p-deleted"));
    assert!(value.get("future_flag").is_none());

    let command: Command = serde_json::from_value(json!({
        "method": "project_delete",
        "project_id": "p-lifecycle",
        "future_flag": true
    }))
    .expect("project_delete must accept a project_id");
    assert!(
        !matches!(command, Command::Unknown),
        "project_delete must decode to a known command variant"
    );
    let value = serde_json::to_value(&command).unwrap();
    assert_eq!(value["method"], json!("project_delete"));
    assert_eq!(value["project_id"], json!("p-lifecycle"));
    assert!(value.get("future_flag").is_none());
}

#[test]
fn thread_deleted_stays_known_while_a_future_event_is_unknown() {
    assert!(
        event_type_is_known("thread_deleted"),
        "thread_deleted must be a known event type"
    );
    assert!(
        !event_type_is_known("future_thread_lifecycle_event"),
        "an unrecognized event type must still degrade to Unknown"
    );
}

#[test]
fn host_capabilities_missing_supports_issue_sync_defaults_false() {
    let caps: HostCapabilities = serde_json::from_value(json!({
        "supports_pr_sync": true
    }))
    .expect("old host capabilities must deserialize");
    assert!(caps.supports_pr_sync);
    assert!(
        !caps.supports_issue_sync,
        "missing supports_issue_sync must default to false for older peers"
    );
}

#[test]
fn thread_search_result_round_trips_and_unknown_match_kind_falls_back() {
    let result: ThreadSearchResult = serde_json::from_value(json!({
        "thread_id": "t-search",
        "project_id": "p-search",
        "title": "Search title",
        "match_kind": "title",
        "archived_at": 123_i64,
        "updated_at": 456_i64,
        "future_flag": true
    }))
    .expect("thread search result must deserialize");
    let value = serde_json::to_value(&result).expect("serialize");
    assert_eq!(value["thread_id"], json!("t-search"));
    assert_eq!(value["project_id"], json!("p-search"));
    assert_eq!(value["match_kind"], json!("title"));
    assert_eq!(value["archived_at"], json!(123));
    assert_eq!(value["updated_at"], json!(456));
    assert!(value.get("future_flag").is_none());

    let unknown: ThreadSearchResult = serde_json::from_value(json!({
        "thread_id": "t-unknown",
        "project_id": "p-unknown",
        "title": "Unknown match",
        "match_kind": "semantic",
        "archived_at": null,
        "updated_at": 1_i64
    }))
    .expect("unknown match kind must deserialize");
    let value = serde_json::to_value(&unknown).expect("serialize");
    assert_eq!(value["match_kind"], json!("unknown"));
    assert!(value["archived_at"].is_null());
}

#[test]
fn thread_search_response_round_trips_additively() {
    let response: ThreadSearchResponse = serde_json::from_value(json!({
        "results": [{
            "thread_id": "t-1",
            "project_id": "p-1",
            "title": "Hit",
            "match_kind": "message",
            "archived_at": null,
            "updated_at": 10
        }],
        "future_flag": true
    }))
    .expect("search response must deserialize");
    assert_eq!(response.results.len(), 1);
    let value = serde_json::to_value(&response).expect("serialize");
    assert_eq!(value["results"][0]["match_kind"], json!("message"));
    assert!(value.get("future_flag").is_none());
}

#[test]
fn usage_summary_round_trips_and_reuses_turn_usage() {
    let summary: UsageSummary = serde_json::from_value(json!({
        "days": 7,
        "totals": {
            "input_tokens": 10,
            "output_tokens": 20,
            "total_tokens": 30,
            "cost_usd": null
        },
        "providers": [{
            "key": "codex",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 20,
                "total_tokens": 30,
                "cost_usd": null
            }
        }],
        "models": [],
        "projects": [],
        "future_flag": true
    }))
    .expect("usage summary must deserialize");
    assert_eq!(summary.days, 7);
    assert_eq!(summary.totals.input_tokens, 10);
    assert_eq!(summary.providers.len(), 1);
    assert_eq!(summary.providers[0].cost, Default::default());
    assert_eq!(summary.cost, Default::default());
    assert!(summary.daily.is_empty());
    assert!(summary.weekly.is_empty());
    let value = serde_json::to_value(&summary).expect("serialize");
    assert_eq!(value["totals"]["total_tokens"], json!(30));
    assert_eq!(
        value["cost"],
        json!({"reported_usd": 0.0, "reported_turns": 0, "missing_turns": 0})
    );
    assert_eq!(value["providers"][0]["cost"]["reported_usd"], json!(0.0));
    assert!(value.get("future_flag").is_none());

    let populated: UsageSummary = serde_json::from_value(json!({
        "days": 1,
        "totals": {
            "input_tokens": 10,
            "output_tokens": 20,
            "total_tokens": 30,
            "cost_usd": null
        },
        "providers": [{
            "key": "codex",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 20,
                "total_tokens": 30,
                "cost_usd": null
            },
            "cost": {"reported_usd": 0.25, "reported_turns": 3, "missing_turns": 2}
        }],
        "models": [],
        "projects": [],
        "cost": {"reported_usd": 0.25, "reported_turns": 3, "missing_turns": 2},
        "daily": [{
            "key": "2026-01-05",
            "usage": {"input_tokens": 10, "output_tokens": 20, "total_tokens": 30, "cost_usd": null},
            "cost": {"reported_usd": 0.25, "reported_turns": 3, "missing_turns": 2},
            "future_flag": true
        }],
        "weekly": [{
            "key": "2026-01-05",
            "usage": {"input_tokens": 10, "output_tokens": 20, "total_tokens": 30, "cost_usd": null},
            "cost": {"reported_usd": 0.25, "reported_turns": 3, "missing_turns": 2}
        }],
        "future_flag": true
    }))
    .expect("populated usage summary must deserialize");
    assert_eq!(populated.cost.reported_usd, 0.25);
    assert_eq!(populated.cost.reported_turns, 3);
    assert_eq!(populated.cost.missing_turns, 2);
    assert_eq!(populated.daily.len(), 1);
    assert_eq!(populated.daily[0].key, "2026-01-05");
    assert_eq!(populated.daily[0].usage.total_tokens, 30);
    assert_eq!(populated.daily[0].cost.reported_usd, 0.25);
    assert_eq!(populated.weekly.len(), 1);
    let round_trip = serde_json::to_value(&populated).expect("serialize");
    assert_eq!(round_trip["cost"]["reported_turns"], json!(3));
    assert_eq!(round_trip["cost"]["missing_turns"], json!(2));
    assert_eq!(round_trip["daily"][0]["key"], json!("2026-01-05"));
    assert_eq!(round_trip["weekly"][0]["cost"]["reported_usd"], json!(0.25));
    assert!(round_trip.get("future_flag").is_none());
    assert!(round_trip["daily"][0].get("future_flag").is_none());

    let group: UsageGroup = serde_json::from_value(json!({
        "key": "proj",
        "usage": {"input_tokens": 1, "output_tokens": 2, "total_tokens": 3, "cost_usd": 0.5},
        "cost": {"reported_usd": 0.5, "reported_turns": 1, "missing_turns": 1},
        "future_flag": true
    }))
    .expect("usage group must deserialize");
    assert_eq!(group.key, "proj");
    assert_eq!(group.usage.cost_usd, Some(0.5));
    assert_eq!(group.cost.reported_usd, 0.5);
    assert_eq!(group.cost.reported_turns, 1);
    assert_eq!(group.cost.missing_turns, 1);
}

#[test]
fn forge_read_summaries_round_trip_additively() {
    let prs: ProjectPullRequests = serde_json::from_value(json!({
        "project_id": "p-1",
        "pull_requests": [{
            "number": 7,
            "title": "Add sidebar",
            "state": "open",
            "head_branch": "feat/sidebar",
            "base_branch": "main",
            "url": "https://github.com/o/r/pull/7",
            "future_flag": true
        }],
        "unavailable": false,
        "future_flag": true
    }))
    .expect("project pull requests must deserialize");
    assert_eq!(prs.project_id, "p-1");
    assert!(!prs.unavailable);
    assert_eq!(prs.pull_requests.len(), 1);
    assert_eq!(prs.pull_requests[0].number, 7);
    let value = serde_json::to_value(&prs).expect("serialize");
    assert_eq!(value["pull_requests"][0]["state"], json!("open"));
    assert!(value.get("future_flag").is_none());

    let issues: ProjectIssues = serde_json::from_value(json!({
        "project_id": "p-2",
        "issues": [{
            "number": 11,
            "title": "Fix search",
            "labels": ["bug", "sidebar"],
            "url": "https://github.com/o/r/issues/11",
            "future_flag": true
        }],
        "unavailable": true,
        "future_flag": true
    }))
    .expect("project issues must deserialize");
    assert!(issues.unavailable);
    assert_eq!(issues.issues.len(), 1);
    assert_eq!(issues.issues[0].labels, vec!["bug", "sidebar"]);
    let value = serde_json::to_value(&issues).expect("serialize");
    assert_eq!(value["issues"][0]["number"], json!(11));
    assert!(value.get("future_flag").is_none());

    let _pr: PullRequestSummary = serde_json::from_value(json!({
        "number": 1, "title": "t", "state": "draft", "head_branch": "h", "base_branch": "b", "url": "u"
    }))
    .expect("pull request summary must deserialize");
    let _issue: IssueSummary = serde_json::from_value(json!({
        "number": 2, "title": "i", "labels": [], "url": "u"
    }))
    .expect("issue summary must deserialize");
}

// --- Structured tool execution evidence: additive wire fields and typed metadata. ---

#[test]
fn legacy_tool_call_row_decodes_with_new_fields_absent_and_reserializes() {
    // AC-001: a row written before tool evidence existed still decodes cleanly.
    let raw = r#"{
        "tool_call_id": "tc-legacy",
        "name": "Bash",
        "status": "completed",
        "output_preview": "ok",
        "blob_sha256": "abc"
    }"#;
    let call: ToolCallProgress =
        serde_json::from_str(raw).expect("a legacy tool call row must decode");

    assert_eq!(call.tool_call_id, "tc-legacy");
    assert_eq!(call.name, "Bash");
    assert!(matches!(call.status, ToolCallStatus::Completed));
    assert_eq!(call.output_preview.as_deref(), Some("ok"));
    assert_eq!(call.blob_sha256.as_deref(), Some("abc"));
    // Every new field degrades to an absent or neutral value on the wire.
    assert_eq!(call.category, None);
    assert_eq!(call.title, None);
    assert_eq!(call.input, None);
    assert_eq!(call.input_truncated, None);
    assert_eq!(call.started_at, None);
    assert_eq!(call.finished_at, None);
    assert_eq!(call.exit_code, None);
    assert_eq!(call.metadata, None);

    let back = serde_json::to_value(&call).expect("reserialize must succeed");
    assert_eq!(back["tool_call_id"], json!("tc-legacy"));
    assert_eq!(back["name"], json!("Bash"));
    assert_eq!(back["status"], json!("completed"));
    assert_eq!(back["output_preview"], json!("ok"));
}

#[test]
fn tool_call_category_uses_snake_case_and_unknown_fallback() {
    // AC-002 / REQ-002: shared vocabulary with a forward-compatible fallback.
    let cases = [
        ("command", ToolCallCategory::Command),
        ("file_read", ToolCallCategory::FileRead),
        ("file_change", ToolCallCategory::FileChange),
        ("file_search", ToolCallCategory::FileSearch),
        ("web_search", ToolCallCategory::WebSearch),
        ("web_fetch", ToolCallCategory::WebFetch),
        ("todo_list", ToolCallCategory::TodoList),
        ("subagent", ToolCallCategory::Subagent),
        ("context_compaction", ToolCallCategory::ContextCompaction),
        ("skill", ToolCallCategory::Skill),
        ("dynamic", ToolCallCategory::Dynamic),
    ];
    for (wire, expected) in cases {
        let decoded: ToolCallCategory =
            serde_json::from_value(json!(wire)).expect("known category must decode");
        assert_eq!(decoded, expected, "wire value {wire} must round-trip");
        assert_eq!(serde_json::to_value(decoded).unwrap(), json!(wire));
    }
    let future: ToolCallCategory =
        serde_json::from_value(json!("time_travel")).expect("unknown category must degrade");
    assert!(matches!(future, ToolCallCategory::Unknown));
    assert_eq!(serde_json::to_value(future).unwrap(), json!("unknown"));
}

#[test]
fn todo_status_uses_snake_case_and_unknown_fallback() {
    let cases = [
        ("pending", ToolTodoStatus::Pending),
        ("in_progress", ToolTodoStatus::InProgress),
        ("completed", ToolTodoStatus::Completed),
    ];
    for (wire, expected) in cases {
        let decoded: ToolTodoStatus =
            serde_json::from_value(json!(wire)).expect("known todo status must decode");
        assert_eq!(decoded, expected);
        assert_eq!(serde_json::to_value(decoded).unwrap(), json!(wire));
    }
    let future: ToolTodoStatus =
        serde_json::from_value(json!("deferred")).expect("unknown status must degrade");
    assert!(matches!(future, ToolTodoStatus::Unknown));
    assert_eq!(serde_json::to_value(future).unwrap(), json!("unknown"));
}

#[test]
fn enriched_tool_calls_round_trip_with_typed_metadata() {
    // AC-002: command, file read, file change and web search carry evidence on the wire.
    let calls = vec![
        ToolCallProgress {
            tool_call_id: "tc-cmd".to_owned(),
            name: "shell".to_owned(),
            status: ToolCallStatus::Completed,
            category: Some(ToolCallCategory::Command),
            title: Some("cargo test".to_owned()),
            input: Some("cargo test -p braid-core".to_owned()),
            input_truncated: Some(false),
            started_at: Some(1_700_000_000_000i64),
            finished_at: Some(1_700_000_000_250i64),
            exit_code: Some(1),
            output_preview: Some("1 test failed".to_owned()),
            blob_sha256: None,
            metadata: None,
        },
        ToolCallProgress {
            tool_call_id: "tc-read".to_owned(),
            name: "read_file".to_owned(),
            status: ToolCallStatus::Completed,
            category: Some(ToolCallCategory::FileRead),
            title: Some("Read src/app.ts".to_owned()),
            input: Some(r#"{"path":"src/app.ts"}"#.to_owned()),
            input_truncated: Some(false),
            started_at: Some(1_700_000_001_000i64),
            finished_at: Some(1_700_000_001_010i64),
            exit_code: None,
            output_preview: Some("first line".to_owned()),
            blob_sha256: None,
            metadata: None,
        },
        ToolCallProgress {
            tool_call_id: "tc-edit".to_owned(),
            name: "apply_patch".to_owned(),
            status: ToolCallStatus::Completed,
            category: Some(ToolCallCategory::FileChange),
            title: Some("Edit src/app.ts".to_owned()),
            input: Some(r#"{"path":"src/app.ts"}"#.to_owned()),
            input_truncated: Some(false),
            started_at: Some(1_700_000_002_000i64),
            finished_at: Some(1_700_000_002_020i64),
            exit_code: None,
            output_preview: Some("patched".to_owned()),
            blob_sha256: None,
            metadata: Some(ToolCallMetadata {
                files: vec![ToolFileChange {
                    path: "src/app.ts".to_owned(),
                    additions: Some(2),
                    deletions: Some(1),
                    diff: Some("@@ -1 +1 @@\n-old\n+new\n+touched".to_owned()),
                    is_new: None,
                    edit_count: None,
                }],
                ..Default::default()
            }),
        },
        ToolCallProgress {
            tool_call_id: "tc-web".to_owned(),
            name: "web_search".to_owned(),
            status: ToolCallStatus::Completed,
            category: Some(ToolCallCategory::WebSearch),
            title: Some("Search braid".to_owned()),
            input: Some(r#"{"query":"braid protocol"}"#.to_owned()),
            input_truncated: Some(false),
            started_at: Some(1_700_000_003_000i64),
            finished_at: Some(1_700_000_003_900i64),
            exit_code: None,
            output_preview: Some("2 results".to_owned()),
            blob_sha256: None,
            metadata: Some(ToolCallMetadata {
                search: Some(ToolSearchMetadata {
                    pattern: "braid protocol".to_owned(),
                    matches: vec!["src/protocol.rs".to_owned()],
                }),
                web: Some(ToolWebMetadata {
                    query: Some("braid protocol".to_owned()),
                    url: None,
                    results: vec![ToolWebResult {
                        title: "Braid".to_owned(),
                        url: "https://example.test/braid".to_owned(),
                        snippet: Some("Local workbench".to_owned()),
                    }],
                    content: None,
                }),
                ..Default::default()
            }),
        },
    ];

    let serialized = serde_json::to_string(&calls).expect("enriched calls must serialize");
    let decoded: Vec<ToolCallProgress> =
        serde_json::from_str(&serialized).expect("enriched calls must decode");
    assert_eq!(decoded, calls);

    let value = serde_json::to_value(&decoded[0]).unwrap();
    assert_eq!(value["category"], json!("command"));
    assert_eq!(value["title"], json!("cargo test"));
    assert_eq!(value["input"], json!("cargo test -p braid-core"));
    assert_eq!(value["input_truncated"], json!(false));
    assert_eq!(value["started_at"], json!(1_700_000_000_000i64));
    assert_eq!(value["finished_at"], json!(1_700_000_000_250i64));
    assert_eq!(value["exit_code"], json!(1));

    let edit = serde_json::to_value(&decoded[2]).unwrap();
    assert_eq!(edit["category"], json!("file_change"));
    assert_eq!(edit["metadata"]["files"][0]["path"], json!("src/app.ts"));
    assert_eq!(edit["metadata"]["files"][0]["additions"], json!(2));
    assert_eq!(edit["metadata"]["files"][0]["deletions"], json!(1));
}

#[test]
fn tool_metadata_supports_todos_compaction_skill_and_web_fetch() {
    // AC-008: the remaining typed metadata shapes round-trip and tolerate omission.
    let metadata = ToolCallMetadata {
        files: Vec::new(),
        search: None,
        web: Some(ToolWebMetadata {
            query: None,
            url: Some("https://example.test/doc.md".to_owned()),
            results: Vec::new(),
            content: Some("# Doc\nbody".to_owned()),
        }),
        todos: vec![
            ToolTodoItem {
                text: "one".to_owned(),
                status: ToolTodoStatus::Completed,
            },
            ToolTodoItem {
                text: "two".to_owned(),
                status: ToolTodoStatus::InProgress,
            },
        ],
        compaction: Some(ToolCompactionMetadata {
            before_tokens: Some(120_000),
            after_tokens: Some(24_000),
            failed: false,
            reason: None,
        }),
        skill: Some(ToolSkillMetadata {
            name: "planning".to_owned(),
            arguments: Some("build feature".to_owned()),
        }),
    };
    let value = serde_json::to_value(&metadata).expect("metadata must serialize");
    let decoded: ToolCallMetadata =
        serde_json::from_value(value.clone()).expect("metadata must decode");
    assert_eq!(decoded, metadata);
    assert_eq!(value["web"]["url"], json!("https://example.test/doc.md"));
    assert_eq!(value["web"]["content"], json!("# Doc\nbody"));
    assert_eq!(value["todos"][0]["status"], json!("completed"));
    assert_eq!(value["compaction"]["before_tokens"], json!(120_000u64));
    assert_eq!(value["skill"]["name"], json!("planning"));

    let empty: ToolCallMetadata = serde_json::from_value(json!({})).unwrap();
    assert!(empty.files.is_empty());
    assert!(empty.todos.is_empty());
    assert_eq!(empty.web, None);
    assert_eq!(empty.compaction, None);
    assert_eq!(empty.skill, None);
}

#[test]
fn todo_steps_accept_provider_field_names() {
    // The OpenCode adapter forwards the provider's `todos` metadata verbatim,
    // where a step's label is `content`; without the alias the text would
    // decode as empty and the Tasks card would render blank rows.
    let metadata: ToolCallMetadata = serde_json::from_value(json!({
        "todos": [
            { "content": "Inspect the session card", "status": "completed" },
            { "content": "Add the tasks block", "status": "in_progress" },
            { "step": "Verify in the browser", "status": "pending" }
        ]
    }))
    .expect("provider todo metadata must decode");
    let texts: Vec<&str> = metadata
        .todos
        .iter()
        .map(|todo| todo.text.as_str())
        .collect();
    assert_eq!(
        texts,
        [
            "Inspect the session card",
            "Add the tasks block",
            "Verify in the browser"
        ]
    );
    assert_eq!(metadata.todos[1].status, ToolTodoStatus::InProgress);
}

#[test]
fn oversized_inline_input_marker_round_trips_on_the_wire() {
    // AC-002 counterexample: the truncation marker is explicit in the persisted field.
    let preview = "x".repeat(8 * 1024);
    let call = ToolCallProgress {
        tool_call_id: "tc-big".to_owned(),
        name: "shell".to_owned(),
        status: ToolCallStatus::Completed,
        category: Some(ToolCallCategory::Command),
        title: Some("long command".to_owned()),
        input: Some(preview.clone()),
        input_truncated: Some(true),
        started_at: Some(10),
        finished_at: Some(11),
        exit_code: Some(0),
        output_preview: None,
        blob_sha256: None,
        metadata: None,
    };
    let value = serde_json::to_value(&call).unwrap();
    assert_eq!(value["input_truncated"], json!(true));
    assert_eq!(value["input"].as_str().map(str::len), Some(8 * 1024));

    let decoded: ToolCallProgress = serde_json::from_value(value).unwrap();
    assert_eq!(decoded.input.as_deref(), Some(preview.as_str()));
    assert_eq!(decoded.input_truncated, Some(true));
}

// REQ-014 / AC-019: a decision for a multi-field question carries one answer per field as an
// ordered list beside the legacy single `answer` field.
#[test]
fn approval_decision_answers_round_trip_in_field_order() {
    let decision: ApprovalDecision = serde_json::from_value(json!({
        "outcome": "answered",
        "answers": ["first answer", "second answer"]
    }))
    .unwrap();

    let value = serde_json::to_value(&decision).unwrap();
    assert_eq!(
        value.get("answers"),
        Some(&json!(["first answer", "second answer"])),
        "an answered decision must serialize its ordered answers"
    );
    let decoded: ApprovalDecision = serde_json::from_value(value).unwrap();
    let decoded_value = serde_json::to_value(&decoded).unwrap();
    assert_eq!(
        decoded_value["answers"],
        json!(["first answer", "second answer"]),
        "answers must keep their submitted field order across a round trip"
    );
}

// REQ-014 / AC-019 legacy path: a decision from an older client carries only `answer`, and the
// ordered list stays unset instead of being invented from that single string.
#[test]
fn legacy_decision_with_only_answer_keeps_answers_unset() {
    let decision: ApprovalDecision = serde_json::from_value(json!({
        "outcome": "answered",
        "answer": "option-b"
    }))
    .unwrap();

    let value = serde_json::to_value(&decision).unwrap();
    assert_eq!(value["answer"], json!("option-b"));
    assert!(
        value.get("answers").is_none_or(serde_json::Value::is_null),
        "a legacy single answer must not populate the ordered answers: {value}"
    );

    let explicit_null: ApprovalDecision = serde_json::from_value(json!({
        "outcome": "answered",
        "answer": "option-b",
        "answers": null
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&explicit_null).unwrap()["answer"],
        json!("option-b")
    );
}

// REQ-014: a decision that carries neither answer form stays valid, so an approve/deny decision
// keeps decoding on the same type.
#[test]
fn decision_without_any_answer_round_trips_as_valid() {
    let decision: ApprovalDecision =
        serde_json::from_value(json!({ "outcome": "approved" })).unwrap();

    let value = serde_json::to_value(&decision).unwrap();
    assert_eq!(value["outcome"], json!("approved"));
    let decoded: ApprovalDecision = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&decoded).unwrap()["outcome"],
        json!("approved")
    );
}

// REQ-001 / REQ-024: unknown additions stay ignored while the ordered answers survive.
#[test]
fn approval_decision_tolerates_unknown_extras_without_losing_answers() {
    let decision: ApprovalDecision = serde_json::from_value(json!({
        "outcome": "answered",
        "answers": ["alpha", "beta"],
        "future_field": { "nested": true }
    }))
    .unwrap();

    let value = serde_json::to_value(&decision).unwrap();
    assert_eq!(value["answers"], json!(["alpha", "beta"]));
    assert!(
        value.get("future_field").is_none(),
        "an unknown extra must not be written back onto the wire"
    );
}

// --- Subagent domain, additive snapshot fields and parent-stream events (Step 8) ---

/// A complete run payload as the wire must carry it. Optional fields stay null so the test pins
/// presence rather than a particular omission convention.
fn subagent_run_payload(status: &str) -> serde_json::Value {
    json!({
        "subagent_id": "sa-1",
        "thread_id": "t-1",
        "parent_turn_id": "turn-1",
        "parent_tool_call_id": "call-1",
        "provider": "opencode",
        "model": "gpt-5",
        "title": "Explore the module",
        "prompt": "Inspect the parser and report the boundary.",
        "status": status,
        "progress": "reading files",
        "result_preview": "parser boundary found",
        "error_code": null,
        "started_at": 1000,
        "finished_at": null,
        "capabilities": {
            "native_child_events": true,
            "steer": true,
            "cancel": true,
            "child_approval": true,
            "session_fork": false
        },
        "item_count": 2,
        "last_sequence": 2,
        "browser_session_id": null,
        "browser_run_id": null,
        "isolated_browser_only": false
    })
}

fn subagent_summary_payload() -> serde_json::Value {
    json!({
        "subagent_id": "sa-1",
        "thread_id": "t-1",
        "parent_turn_id": "turn-1",
        "parent_tool_call_id": "call-1",
        "provider": "opencode",
        "model": "gpt-5",
        "title": "Explore the module",
        "status": "running",
        "progress": "reading files",
        "result_preview": null,
        "error_code": null,
        "started_at": 1000,
        "finished_at": null,
        "capabilities": {
            "native_child_events": true,
            "steer": true,
            "cancel": true,
            "child_approval": true,
            "session_fork": false
        },
        "item_count": 2,
        "last_sequence": 2
    })
}

fn subagent_item_payload(kind: &str, ordinal: u64, sequence: u64) -> serde_json::Value {
    json!({
        "item_id": format!("it-{sequence}"),
        "ordinal": ordinal,
        "sequence": sequence,
        "kind": kind,
        "text": format!("item {sequence}"),
        "text_truncated": false,
        "blob_sha256": null,
        "created_at": 1000 + sequence as i64
    })
}

/// REQ-015 / AC-021: a started run round-trips every parent link, identity, state, timing and
/// capability field the snapshot and history consumers rely on.
#[test]
fn subagent_run_event_round_trips_parent_links_and_capabilities() {
    let event: ServerEvent = serde_json::from_value(json!({
        "type": "subagent_started",
        "run": subagent_run_payload("running")
    }))
    .unwrap();

    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["type"], json!("subagent_started"));

    let run = &value["run"];
    for field in [
        "subagent_id",
        "thread_id",
        "parent_turn_id",
        "parent_tool_call_id",
        "provider",
        "model",
        "title",
        "prompt",
        "status",
        "progress",
        "result_preview",
        "error_code",
        "started_at",
        "finished_at",
        "capabilities",
        "item_count",
        "last_sequence",
    ] {
        assert!(
            run.get(field).is_some(),
            "a subagent run must expose {field}: {value}"
        );
    }
    assert_eq!(run["subagent_id"], json!("sa-1"));
    assert_eq!(run["parent_turn_id"], json!("turn-1"));
    assert_eq!(run["parent_tool_call_id"], json!("call-1"));
    assert_eq!(run["capabilities"]["native_child_events"], json!(true));
    assert_eq!(run["capabilities"]["steer"], json!(true));
    assert_eq!(run["capabilities"]["cancel"], json!(true));
    assert_eq!(run["capabilities"]["child_approval"], json!(true));
    assert_eq!(run["capabilities"]["session_fork"], json!(false));
}

/// REQ-024: a status outside the known set degrades to `Unknown` instead of failing the event.
#[test]
fn subagent_status_falls_back_to_unknown() {
    let event: ServerEvent = serde_json::from_value(json!({
        "type": "subagent_started",
        "run": subagent_run_payload("hibernating")
    }))
    .unwrap();
    let value = serde_json::to_value(&event).unwrap();

    assert_eq!(value["type"], json!("subagent_started"));
    assert_eq!(value["run"]["status"], json!("unknown"));
}

/// REQ-015: a parent-stream delta carries the item and a sequence that increases with ordinals.
#[test]
fn subagent_delta_items_carry_monotonic_sequences() {
    let mut sequences = Vec::new();
    for (ordinal, sequence) in [(0_u64, 1_u64), (1, 2), (2, 3)] {
        let event: ServerEvent = serde_json::from_value(json!({
            "type": "subagent_delta",
            "thread_id": "t-1",
            "subagent_id": "sa-1",
            "item": subagent_item_payload("message", ordinal, sequence)
        }))
        .unwrap();
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], json!("subagent_delta"));
        assert_eq!(value["subagent_id"], json!("sa-1"));
        assert_eq!(value["item"]["ordinal"], json!(ordinal));
        sequences.push(
            value["item"]["sequence"]
                .as_u64()
                .expect("the delta must carry a numeric item sequence"),
        );
    }
    assert!(
        sequences.windows(2).all(|pair| pair[0] < pair[1]),
        "delta sequences must be strictly monotonic: {sequences:?}"
    );
}

/// REQ-024: an item kind outside the known set degrades to `Unknown`.
#[test]
fn subagent_item_kind_falls_back_to_unknown() {
    let event: ServerEvent = serde_json::from_value(json!({
        "type": "subagent_delta",
        "thread_id": "t-1",
        "subagent_id": "sa-1",
        "item": subagent_item_payload("telepathy", 0, 1)
    }))
    .unwrap();
    let value = serde_json::to_value(&event).unwrap();

    assert_eq!(value["type"], json!("subagent_delta"));
    assert_eq!(value["item"]["kind"], json!("unknown"));
}

/// REQ-015: the completion event carries the terminal run state and its result preview.
#[test]
fn subagent_completed_event_carries_terminal_run() {
    let mut run = subagent_run_payload("completed");
    run["result_preview"] = json!("all checks passed");
    run["finished_at"] = json!(2000);

    let event: ServerEvent = serde_json::from_value(json!({
        "type": "subagent_completed",
        "thread_id": "t-1",
        "run": run
    }))
    .unwrap();
    let value = serde_json::to_value(&event).unwrap();

    assert_eq!(value["type"], json!("subagent_completed"));
    assert_eq!(value["run"]["status"], json!("completed"));
    assert_eq!(value["run"]["result_preview"], json!("all checks passed"));
    assert_eq!(value["run"]["finished_at"], json!(2000));
}

/// REQ-017 / AC-033: an approval optionally names the child run it belongs to, while legacy
/// approvals without the field keep decoding.
#[test]
fn approval_carries_optional_subagent_id() {
    let child: Approval = serde_json::from_value(json!({
        "approval_id": "ap-child",
        "thread_id": "t-1",
        "turn_id": "turn-1",
        "subagent_id": "sa-1",
        "status": "pending"
    }))
    .unwrap();
    let value = serde_json::to_value(&child).unwrap();
    assert_eq!(value["subagent_id"], json!("sa-1"));

    let legacy: Approval = serde_json::from_value(json!({
        "approval_id": "ap-legacy",
        "thread_id": "t-1",
        "turn_id": "turn-1",
        "status": "pending"
    }))
    .unwrap();
    assert_eq!(legacy.thread_id, "t-1");
    let legacy_value = serde_json::to_value(&legacy).unwrap();
    assert!(
        legacy_value.get("subagent_id").is_none_or(Value::is_null),
        "an approval without a child must not gain a subagent id: {legacy_value}"
    );
}

/// REQ-015 / AC-021: a thread snapshot carries the additive subagent summary list and still
/// decodes a legacy payload that has none.
#[test]
fn thread_subscribe_result_carries_additive_subagent_summaries() {
    let result: ThreadSubscribeResult = serde_json::from_value(json!({
        "thread": { "thread_id": "t-1" },
        "committed_seq": 4,
        "subagents": [subagent_summary_payload()]
    }))
    .unwrap();
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["subagents"][0]["subagent_id"], json!("sa-1"));
    assert_eq!(value["subagents"][0]["parent_turn_id"], json!("turn-1"));
    assert_eq!(value["subagents"][0]["last_sequence"], json!(2));
    assert_eq!(
        value["subagents"][0]["capabilities"]["child_approval"],
        json!(true)
    );

    let legacy: ThreadSubscribeResult = serde_json::from_value(json!({
        "thread": { "thread_id": "t-legacy" },
        "committed_seq": 9
    }))
    .unwrap();
    assert_eq!(legacy.thread.thread_id, "t-legacy");
    let legacy_value = serde_json::to_value(&legacy).unwrap();
    assert!(
        legacy_value["subagents"].is_array(),
        "a snapshot without any run must still expose an empty subagent list: {legacy_value}"
    );
    assert_eq!(legacy_value["subagents"], json!([]));
}

/// REQ-015 / REQ-024: the history command decodes with its ordered-item selector while an older
/// build maps it to `Unknown` only because the type is unrecognized, not because it is malformed.
#[test]
fn subagent_history_command_round_trips_thread_and_after_sequence() {
    let command: Command = serde_json::from_value(json!({
        "method": "subagent_history",
        "thread_id": "t-1",
        "subagent_id": "sa-1",
        "after_sequence": 2
    }))
    .unwrap();
    let value = serde_json::to_value(&command).unwrap();

    assert_eq!(value["method"], json!("subagent_history"));
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(value["subagent_id"], json!("sa-1"));
    assert_eq!(value["after_sequence"], json!(2));

    let without_selector: Command = serde_json::from_value(json!({
        "method": "subagent_history",
        "thread_id": "t-1",
        "subagent_id": "sa-1"
    }))
    .unwrap();
    let value = serde_json::to_value(&without_selector).unwrap();
    assert_eq!(value["method"], json!("subagent_history"));
    assert!(
        value.get("after_sequence").is_none_or(Value::is_null),
        "an omitted selector resolves to the full ordered history: {value}"
    );
}

/// REQ-017 / AC-023: child steer and cancel are additive commands that older builds keep
/// rejecting as unrecognized methods, and each bare result is the updated run document.
#[test]
fn subagent_control_commands_round_trip_and_older_methods_stay_unknown() {
    for method in ["subagent_steer", "subagent_cancel"] {
        assert!(
            command_method_is_known(method),
            "{method} must be a known additive command"
        );
    }

    let steer: Command = serde_json::from_value(json!({
        "method": "subagent_steer",
        "thread_id": "t-1",
        "subagent_id": "sa-1",
        "text": "Focus on the parser boundary"
    }))
    .unwrap();
    assert!(
        matches!(
            &steer,
            Command::SubagentSteer { thread_id, subagent_id, text }
                if thread_id == "t-1"
                    && subagent_id == "sa-1"
                    && text == "Focus on the parser boundary"
        ),
        "steer must decode into its additive variant: {steer:?}"
    );
    let value = serde_json::to_value(&steer).unwrap();
    assert_eq!(value["method"], json!("subagent_steer"));
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(value["subagent_id"], json!("sa-1"));
    assert_eq!(value["text"], json!("Focus on the parser boundary"));

    let cancel: Command = serde_json::from_value(json!({
        "method": "subagent_cancel",
        "thread_id": "t-1",
        "subagent_id": "sa-1"
    }))
    .unwrap();
    assert!(
        matches!(
            &cancel,
            Command::SubagentCancel { thread_id, subagent_id }
                if thread_id == "t-1" && subagent_id == "sa-1"
        ),
        "cancel must decode into its additive variant: {cancel:?}"
    );
    let value = serde_json::to_value(&cancel).unwrap();
    assert_eq!(value["method"], json!("subagent_cancel"));
    assert_eq!(value["thread_id"], json!("t-1"));
    assert_eq!(value["subagent_id"], json!("sa-1"));

    for method in ["subagent_pause", "subagent_resume", "subagent_close"] {
        let command: Command =
            serde_json::from_value(json!({ "method": method, "thread_id": "t-1" })).unwrap();
        assert!(
            matches!(command, Command::Unknown),
            "an unrecognized child command stays unknown: {method}"
        );
    }

    // Both commands answer with the bare updated run DTO, so that document must round-trip.
    let run: SubagentRun = serde_json::from_value(subagent_run_payload("running")).unwrap();
    assert_eq!(run.subagent_id, "sa-1");
    assert!(run.capabilities.steer && run.capabilities.cancel);
    let round_trip = serde_json::to_value(&run).unwrap();
    assert_eq!(
        round_trip,
        subagent_run_payload("running"),
        "the updated run result keeps every additive field"
    );
}

/// REQ-017 / AC-023: provider capability bits stay optional and defaulted for older adapters.
#[test]
fn provider_capabilities_expose_subagent_and_fork_bits() {
    let legacy: ProviderCapabilities = serde_json::from_value(json!({})).unwrap();
    let value = serde_json::to_value(&legacy).unwrap();
    for flag in [
        "supports_subagent_events",
        "supports_subagent_steer",
        "supports_subagent_cancel",
        "supports_child_approval",
        "supports_session_fork",
    ] {
        assert_eq!(value[flag], json!(false), "{flag} must default to false");
    }

    let enabled: ProviderCapabilities = serde_json::from_value(json!({
        "supports_subagent_events": true,
        "supports_subagent_steer": true,
        "supports_subagent_cancel": true,
        "supports_child_approval": true,
        "supports_session_fork": true,
        "future": true
    }))
    .unwrap();
    let value = serde_json::to_value(&enabled).unwrap();
    for flag in [
        "supports_subagent_events",
        "supports_subagent_steer",
        "supports_subagent_cancel",
        "supports_child_approval",
        "supports_session_fork",
    ] {
        assert_eq!(value[flag], json!(true), "{flag} must round-trip");
    }
    assert!(
        value.get("future").is_none(),
        "an unknown capability must stay ignored: {value}"
    );
}

/// REQ-024 / AC-031: payloads written and served before this change keep decoding through the
/// unchanged types, so a legacy client never meets a protocol error.
#[test]
fn legacy_thread_and_approval_payloads_still_decode() {
    let result: ThreadSubscribeResult = serde_json::from_value(json!({
        "thread": { "thread_id": "t-legacy", "title": "Old thread" },
        "turns": [],
        "queued_turns": [],
        "approvals": [{ "approval_id": "ap-legacy", "status": "pending" }],
        "committed_seq": 12,
        "hot": null
    }))
    .expect("a snapshot with no subagent fields must decode");
    assert_eq!(result.thread.thread_id, "t-legacy");
    assert_eq!(result.approvals[0].approval_id, "ap-legacy");

    let approval: Approval = serde_json::from_value(json!({
        "approval_id": "ap-legacy",
        "thread_id": "t-legacy",
        "turn_id": "turn-legacy",
        "kind": "tool",
        "status": "approved",
        "request": { "tool_name": "shell" },
        "created_at": 1000,
        "resolved_at": 2000
    }))
    .expect("an approval without a subagent id must decode");
    assert_eq!(approval.status, ApprovalStatus::Approved);
    assert_eq!(approval.created_at, 1000);
}

/// REQ-019 / REQ-020 / REQ-022: the session-boundary dividers are additive activity kinds, while
/// an activity row written by an older build keeps decoding.
#[test]
fn session_boundary_activity_kinds_are_additive() {
    for expected in ["worktree_setup", "context_compaction", "fork"] {
        let kind: ActivityKind = serde_json::from_value(json!(expected)).unwrap();
        assert_eq!(
            kind.as_str(),
            expected,
            "a session-boundary divider kind must stay known: {kind:?}"
        );
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(expected));
    }

    let legacy: Activity = serde_json::from_value(json!({
        "activity_id": "act-legacy",
        "thread_id": "t-legacy",
        "turn_id": "turn-legacy",
        "kind": "system",
        "summary": "old row",
        "payload": { "message": "still readable" },
        "created_at": 1000
    }))
    .expect("an activity row without a new divider kind must decode");
    assert_eq!(legacy.kind, ActivityKind::System);
    assert_eq!(legacy.payload, json!({ "message": "still readable" }));

    let future: ActivityKind = serde_json::from_value(json!("future_divider")).unwrap();
    assert_eq!(
        future,
        ActivityKind::Unknown,
        "an unrecognized divider degrades instead of failing the row"
    );
}

/// REQ-022 / REQ-024: the fork command is additive, and an older host's unknown-method behavior
/// stays exactly as before.
#[test]
fn thread_fork_command_is_additive_and_unknown_methods_stay_unknown() {
    let fork: Command = serde_json::from_value(json!({
        "method": "thread_fork",
        "thread_id": "t-source"
    }))
    .expect("thread_fork must decode");
    let value = serde_json::to_value(&fork).unwrap();
    assert_eq!(
        value["method"],
        json!("thread_fork"),
        "thread_fork must be a known command: {fork:?}"
    );
    assert_eq!(value["thread_id"], json!("t-source"));

    let unknown: Command = serde_json::from_value(json!({
        "method": "thread_summon",
        "thread_id": "t-source"
    }))
    .expect("an unknown command keeps decoding");
    assert!(matches!(unknown, Command::Unknown));
    assert_eq!(
        serde_json::to_value(&unknown).unwrap()["method"],
        json!("unknown"),
        "an older build still rejects a newer method as unknown"
    );
}

/// REQ-022 / REQ-024: a fork link is an optional, defaulted thread field so old rows and old
/// clients still decode.
#[test]
fn thread_fork_link_is_an_optional_thread_field() {
    let thread: Thread = serde_json::from_value(json!({
        "thread_id": "t-legacy",
        "project_id": "p-1",
        "workspace_id": "ws-1",
        "title": "Old thread",
        "status": "idle",
        "provider": "codex",
        "model": "gpt-5"
    }))
    .expect("a legacy thread must decode");
    let value = serde_json::to_value(&thread).unwrap();
    assert!(
        value
            .get("forked_from_thread_id")
            .is_some_and(serde_json::Value::is_null),
        "a thread with no fork source must serialize a null link: {value}"
    );
}

#[test]
fn project_flow_dtos_round_trip_and_tolerate_missing_or_unknown_fields() {
    let empty_defaults: ProjectDefaultsResponse =
        serde_json::from_value(json!({})).expect("an empty defaults payload must decode");
    assert!(empty_defaults.default_projects_dir.is_none());

    let defaults: ProjectDefaultsResponse = serde_json::from_value(json!({
        "default_projects_dir": "/tmp/BraidProjects",
        "future_field": true
    }))
    .expect("a defaults payload with an unknown field must decode");
    assert_eq!(
        defaults.default_projects_dir.as_deref(),
        Some("/tmp/BraidProjects")
    );
    let value = serde_json::to_value(&defaults).expect("defaults must serialize");
    assert_eq!(value["default_projects_dir"], json!("/tmp/BraidProjects"));
    assert!(value.get("future_field").is_none());

    let empty_init: InitProjectRequest =
        serde_json::from_value(json!({})).expect("an empty init request must decode");
    assert!(empty_init.name.is_empty());
    assert!(empty_init.parent_dir.is_none());
    assert!(empty_init.default_branch.is_none());

    let init: InitProjectRequest = serde_json::from_value(json!({
        "name": "t3-ui-demo",
        "parent_dir": "/tmp/projects",
        "default_branch": "develop",
        "future_field": 1
    }))
    .expect("an init request with an unknown field must decode");
    assert_eq!(init.name, "t3-ui-demo");
    assert_eq!(init.parent_dir.as_deref(), Some("/tmp/projects"));
    assert_eq!(init.default_branch.as_deref(), Some("develop"));
    let value = serde_json::to_value(&init).expect("init request must serialize");
    assert_eq!(value["name"], json!("t3-ui-demo"));
    assert_eq!(value["parent_dir"], json!("/tmp/projects"));
    assert_eq!(value["default_branch"], json!("develop"));
    assert!(value.get("future_field").is_none());

    let empty_entry: FileSearchEntry =
        serde_json::from_value(json!({})).expect("an empty search entry must decode");
    assert!(empty_entry.path.is_empty());
    assert!(empty_entry.name.is_empty());

    let entry: FileSearchEntry = serde_json::from_value(json!({
        "path": "docs/readme.md",
        "name": "readme.md",
        "future_field": true
    }))
    .expect("a search entry with an unknown field must decode");
    assert_eq!(entry.path, "docs/readme.md");
    assert_eq!(entry.name, "readme.md");
    let value = serde_json::to_value(&entry).expect("search entry must serialize");
    assert_eq!(value["path"], json!("docs/readme.md"));
    assert_eq!(value["name"], json!("readme.md"));
    assert!(value.get("future_field").is_none());

    let empty_response: FileSearchResponse =
        serde_json::from_value(json!({})).expect("an empty search response must decode");
    assert!(empty_response.entries.is_empty());
    assert!(!empty_response.truncated);

    let response: FileSearchResponse = serde_json::from_value(json!({
        "entries": [{ "path": "README.md", "name": "README.md" }],
        "truncated": true,
        "future_field": 1
    }))
    .expect("a search response with an unknown field must decode");
    assert_eq!(response.entries.len(), 1);
    assert_eq!(response.entries[0].path, "README.md");
    assert!(response.truncated);
    let value = serde_json::to_value(&response).expect("search response must serialize");
    assert_eq!(value["entries"][0]["name"], json!("README.md"));
    assert_eq!(value["truncated"], json!(true));
    assert!(value.get("future_field").is_none());
}

#[test]
fn archived_session_cleanup_types_round_trip() {
    let empty_rules: ArchivedSessionCleanupRules =
        serde_json::from_value(json!({})).expect("empty cleanup rules must decode");
    assert!(!empty_rules.enabled);
    assert_eq!(empty_rules.retention_days, 0);
    assert_eq!(empty_rules.updated_at, 0);

    let rules: ArchivedSessionCleanupRules = serde_json::from_value(json!({
        "enabled": true,
        "retention_days": 30,
        "updated_at": 1234,
        "future_field": 1
    }))
    .expect("cleanup rules with an unknown field must decode");
    assert_eq!(
        rules,
        ArchivedSessionCleanupRules {
            enabled: true,
            retention_days: 30,
            updated_at: 1234,
        }
    );
    let value = serde_json::to_value(&rules).expect("cleanup rules must serialize");
    assert_eq!(value["enabled"], json!(true));
    assert_eq!(value["retention_days"], json!(30));
    assert_eq!(value["updated_at"], json!(1234));
    assert!(value.get("future_field").is_none());

    let update: UpdateArchivedSessionCleanupRulesRequest = serde_json::from_value(json!({
        "enabled": false,
        "retention_days": 7,
        "future_field": true
    }))
    .expect("update request with an unknown field must decode");
    assert_eq!(
        update,
        UpdateArchivedSessionCleanupRulesRequest {
            enabled: false,
            retention_days: 7,
        }
    );
    let value = serde_json::to_value(&update).expect("update request must serialize");
    assert_eq!(value["enabled"], json!(false));
    assert_eq!(value["retention_days"], json!(7));
    assert!(value.get("future_field").is_none());

    let empty_response: ArchivedSessionCleanupResponse =
        serde_json::from_value(json!({})).expect("empty cleanup response must decode");
    assert!(empty_response.items.is_empty());
    assert_eq!(empty_response.deleted_threads, 0);
    assert_eq!(empty_response.failed_threads, 0);

    let item: ArchivedSessionCleanupItem = serde_json::from_value(json!({
        "thread_id": "thread-1",
        "title": "Old session",
        "provider": "codex",
        "provider_status": "deleted",
        "worktree_status": "none",
        "thread_deleted": true,
        "future_field": "ignored"
    }))
    .expect("cleanup item with unknown field and omitted optionals must decode");
    assert!(item.provider_session_id.is_none());
    assert!(item.provider_detail.is_none());
    assert!(item.worktree_detail.is_none());
    assert!(item.error.is_none());
    assert!(item.thread_deleted);

    let response: ArchivedSessionCleanupResponse = serde_json::from_value(json!({
        "items": [{
            "thread_id": "thread-1",
            "title": "Old session",
            "provider": "codex",
            "provider_session_id": "sess-1",
            "provider_status": "deleted",
            "provider_detail": "gone",
            "worktree_status": "removed",
            "worktree_detail": "pruned",
            "thread_deleted": true,
            "error": "partial",
            "future_field": 1
        }],
        "deleted_threads": 1,
        "failed_threads": 0,
        "future_field": 1
    }))
    .expect("cleanup response with an unknown field must decode");
    assert_eq!(response.items.len(), 1);
    assert_eq!(
        response.items[0].provider_session_id.as_deref(),
        Some("sess-1")
    );
    assert_eq!(response.deleted_threads, 1);
    let value = serde_json::to_value(&response).expect("cleanup response must serialize");
    assert_eq!(value["items"][0]["thread_id"], json!("thread-1"));
    assert_eq!(value["items"][0]["error"], json!("partial"));
    assert_eq!(value["deleted_threads"], json!(1));
    assert!(value.get("future_field").is_none());
    assert!(value["items"][0].get("future_field").is_none());
}

#[test]
fn delegation_record_origin_round_trips_on_turn() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "turn-delegation",
        "thread_id": "thread-1",
        "status": "completed",
        "origin": "delegation_record"
    }))
    .unwrap();
    assert_eq!(
        turn.origin,
        Some(braid_protocol::domain::TurnOrigin::DelegationRecord)
    );
    let value = serde_json::to_value(&turn).unwrap();
    assert_eq!(value["origin"], json!("delegation_record"));

    let unknown: Turn = serde_json::from_value(json!({
        "turn_id": "turn-future",
        "thread_id": "thread-1",
        "status": "completed",
        "origin": "future_origin"
    }))
    .unwrap();
    assert_eq!(
        unknown.origin,
        Some(braid_protocol::domain::TurnOrigin::Unknown)
    );
}

#[test]
fn directed_wake_source_round_trips_on_turn() {
    let turn: Turn = serde_json::from_value(json!({
        "turn_id": "turn-wake",
        "thread_id": "thread-1",
        "status": "completed",
        "origin": "directed_wake",
        "wake_source": "agent_team_feedback"
    }))
    .unwrap();
    assert_eq!(
        turn.wake_source,
        Some(braid_protocol::domain::DirectedWakeSource::AgentTeamFeedback)
    );
    let value = serde_json::to_value(&turn).unwrap();
    assert_eq!(value["wake_source"], json!("agent_team_feedback"));

    let background: Turn = serde_json::from_value(json!({
        "turn_id": "turn-bg",
        "thread_id": "thread-1",
        "status": "completed",
        "origin": "directed_wake",
        "wake_source": "background_task"
    }))
    .unwrap();
    assert_eq!(
        background.wake_source,
        Some(braid_protocol::domain::DirectedWakeSource::BackgroundTask)
    );
}

#[test]
fn agent_team_worker_turn_hot_snapshot_and_delta_round_trip() {
    let turn: braid_protocol::AgentTeamWorkerTurn = serde_json::from_value(json!({
        "turn_id": "wt-1",
        "worker_id": "worker-1",
        "ordinal": 1,
        "status": "running",
        "user_message": { "text": "implement cursor export" },
        "items": [{
            "item_id": "item-1",
            "ordinal": 1,
            "kind": "tool_call",
            "segment_id": "seg-1",
            "tool_call_id": "call-1",
            "created_at": 10
        }],
        "tool_calls": [{
            "tool_call_id": "call-1",
            "name": "edit",
            "status": "completed",
            "output_preview": "ok",
            "blob_sha256": null,
            "exit_code": 0,
            "metadata": {
                "files": [{
                    "path": "src/a.rs",
                    "additions": 3,
                    "deletions": 1,
                    "diff": "+3 -1",
                    "failed": false
                }]
            }
        }],
        "usage": { "input_tokens": 10, "output_tokens": 20, "total_tokens": 30, "cost_usd": 0.01 }
    }))
    .unwrap();
    assert_eq!(turn.worker_id, "worker-1");
    assert_eq!(turn.items[0].segment_id.as_deref(), Some("seg-1"));
    assert_eq!(
        turn.tool_calls[0].metadata.as_ref().unwrap().files[0].path,
        "src/a.rs"
    );
    assert_eq!(turn.usage.unwrap().total_tokens, 30);

    let snapshot: braid_protocol::AgentTeamWorkerHotSnapshot = serde_json::from_value(json!({
        "worker_id": "worker-1",
        "turn_id": "wt-1",
        "delta_seq": 7,
        "base_seq": 3,
        "text": "hello",
        "reasoning": "thinking",
        "active_tools": [],
        "approx_bytes": 42,
        "overflow_truncated": false
    }))
    .unwrap();
    assert_eq!(snapshot.delta_seq, 7);
    assert_eq!(snapshot.text, "hello");

    let delta: braid_protocol::AgentTeamWorkerTurnDelta = serde_json::from_value(json!({
        "worker_id": "worker-1",
        "turn_id": "wt-1",
        "delta_seq": 8,
        "kind": "text",
        "segment_id": "seg-2",
        "text_delta": " world",
        "done": false
    }))
    .unwrap();
    assert_eq!(delta.kind, braid_protocol::AgentTeamWorkerDeltaKind::Text);
    assert_eq!(delta.segment_id.as_deref(), Some("seg-2"));

    let event = ServerEvent::AgentTeamWorkerTurnDelta {
        delta: Box::new(delta.clone()),
    };
    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["type"], json!("agent_team_worker_turn_delta"));
    let back: ServerEvent = serde_json::from_value(value).unwrap();
    assert_eq!(
        back,
        ServerEvent::AgentTeamWorkerTurnDelta {
            delta: Box::new(delta)
        }
    );

    let hot_event = ServerEvent::AgentTeamWorkerHotSnapshot { snapshot };
    let value = serde_json::to_value(&hot_event).unwrap();
    assert_eq!(value["type"], json!("agent_team_worker_hot_snapshot"));
    let back: ServerEvent = serde_json::from_value(value).unwrap();
    assert_eq!(back, hot_event);
}

#[test]
fn thread_artifact_round_trips_as_generic_thread_domain_type() {
    let artifact: braid_protocol::ThreadArtifact = serde_json::from_value(json!({
        "artifact_id": "artifact-1",
        "thread_id": "thread-1",
        "path": ".ai-workflow/plans/x/plan.md",
        "title": "order-export-plan.md",
        "kind": "plan",
        "source": "main_session",
        "pinned": true,
        "created_at": 1,
        "updated_at": 2
    }))
    .unwrap();
    assert_eq!(artifact.kind, braid_protocol::ThreadArtifactKind::Plan);
    assert_eq!(
        artifact.source,
        braid_protocol::ThreadArtifactSource::MainSession
    );
    assert!(artifact.pinned);
    let value = serde_json::to_value(&artifact).unwrap();
    assert_eq!(value["kind"], json!("plan"));
    assert_eq!(value["source"], json!("main_session"));

    let response: braid_protocol::http::ThreadArtifactsResponse =
        serde_json::from_value(json!({ "artifacts": [value] })).unwrap();
    assert_eq!(response.artifacts.len(), 1);
}

#[test]
fn card_document_source_and_save_document_command_round_trip() {
    let artifact: braid_protocol::ThreadArtifact = serde_json::from_value(json!({
        "artifact_id": "artifact-card",
        "thread_id": "thread-1",
        "path": "/tmp/data/session-documents/thread-1/turn-1.md",
        "title": "Card",
        "kind": "doc",
        "source": "card_document",
        "pinned": false,
        "created_at": 1,
        "updated_at": 2
    }))
    .unwrap();
    assert_eq!(
        artifact.source,
        braid_protocol::ThreadArtifactSource::CardDocument
    );
    assert_eq!(
        serde_json::to_value(&artifact).unwrap()["source"],
        json!("card_document")
    );

    let command: Command = serde_json::from_value(json!({
        "method": "thread_artifact_save_document",
        "thread_id": "thread-1",
        "turn_id": "turn-1",
        "title": "Card",
        "kind": "doc",
        "markdown": "# Card\n\nBody"
    }))
    .unwrap();
    match &command {
        Command::ThreadArtifactSaveDocument(params) => {
            assert_eq!(params.thread_id, "thread-1");
            assert_eq!(params.turn_id, "turn-1");
            assert_eq!(params.markdown, "# Card\n\nBody");
        }
        other => panic!("expected thread_artifact_save_document, got {other:?}"),
    }
    let value = serde_json::to_value(&command).unwrap();
    assert_eq!(value["method"], json!("thread_artifact_save_document"));
    assert_eq!(value["turn_id"], json!("turn-1"));
}

#[test]
fn agent_team_playbook_run_and_events_round_trip() {
    let definition: braid_protocol::AgentTeamPlaybookDefinition = serde_json::from_value(json!({
        "playbook_id": "feature-flow",
        "display_name": "Feature Flow",
        "description": "Scout, confirm plan, implement, review, merge.",
        "builtin": true,
        "stages": [
            { "stage_id": "scout", "title": "Scout", "gate": "automatic", "agent_id": "scout" },
            { "stage_id": "plan", "title": "Confirm Plan", "gate": "human_confirm" }
        ]
    }))
    .unwrap();
    assert_eq!(definition.stages.len(), 2);
    assert_eq!(
        definition.stages[0].gate,
        braid_protocol::AgentTeamPlaybookGateKind::Automatic
    );

    let run: braid_protocol::AgentTeamPlaybookRun = serde_json::from_value(json!({
        "playbook_run_id": "prun-1",
        "thread_id": "thread-1",
        "playbook_id": "feature-flow",
        "status": "waiting_gate",
        "current_stage_index": 1,
        "stages": [
            { "stage_id": "scout", "status": "completed" },
            { "stage_id": "plan", "status": "waiting_gate" }
        ],
        "review_round": 0,
        "review_rounds_limit": 2,
        "started_at": 10,
        "updated_at": 20
    }))
    .unwrap();
    assert_eq!(
        run.status,
        braid_protocol::AgentTeamPlaybookRunStatus::WaitingGate
    );
    let event = ServerEvent::AgentTeamPlaybookRunUpdated { run };
    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["type"], json!("agent_team_playbook_run_updated"));
    let back: ServerEvent = serde_json::from_value(value).unwrap();
    assert_eq!(back, event);
}

#[test]
fn usage_summary_splits_sources_and_by_agent() {
    let summary: UsageSummary = serde_json::from_value(json!({
        "days": 30,
        "totals": { "input_tokens": 100, "output_tokens": 50, "total_tokens": 150, "cost_usd": 1.5 },
        "sources": [
            { "source": "main_session", "usage": { "total_tokens": 50 }, "cost": { "reported_usd": 0.5, "reported_turns": 1, "missing_turns": 0 } },
            { "source": "agent_team", "usage": { "total_tokens": 100 }, "cost": { "reported_usd": 1.0, "reported_turns": 2, "missing_turns": 0 } }
        ],
        "by_agent": [
            { "key": "main_session", "usage": { "total_tokens": 50 }, "cost": { "reported_usd": 0.5 } },
            { "key": "implementer", "usage": { "total_tokens": 100 }, "cost": { "reported_usd": 1.0 } }
        ]
    }))
    .unwrap();
    assert_eq!(summary.sources.len(), 2);
    assert_eq!(
        summary.sources[0].source,
        braid_protocol::http::UsageSource::MainSession
    );
    assert_eq!(summary.by_agent[1].key, "implementer");
}

#[test]
fn legacy_role_commands_are_unknown_in_protocol_v5() {
    let old_role: Command = serde_json::from_value(json!({
        "method": "agent_team_role_list",
        "params": {}
    }))
    .unwrap();
    assert_eq!(old_role, Command::Unknown);
    let old_run: Command = serde_json::from_value(json!({
        "method": "agent_team_run_spawn",
        "params": {}
    }))
    .unwrap();
    assert_eq!(old_run, Command::Unknown);

    let list: Command = serde_json::from_value(json!({
        "method": "agent_team_agent_list",
        "params": {}
    }))
    .unwrap();
    assert!(matches!(list, Command::AgentTeamAgentList(_)));
    let spawn: Command = serde_json::from_value(json!({
        "method": "agent_team_worker_spawn",
        "params": { "thread_id": "thread-1", "targets": [] }
    }))
    .unwrap();
    assert!(matches!(spawn, Command::AgentTeamWorkerSpawn(_)));
}

#[test]
fn orchestrator_commands_decode_as_known_variants_and_serialize_snake_case() {
    let promote: Command = serde_json::from_value(json!({
        "method": "thread_promote_to_orchestrator",
        "thread_id": "thread-1",
        "start_workflow": true
    }))
    .expect("promote command must decode");
    assert!(matches!(promote, Command::ThreadPromoteToOrchestrator(_)));
    let value = serde_json::to_value(&promote).unwrap();
    assert_eq!(value["method"], json!("thread_promote_to_orchestrator"));
    assert_eq!(value["thread_id"], json!("thread-1"));
    assert_eq!(value["start_workflow"], json!(true));

    let set_mode: Command = serde_json::from_value(json!({
        "method": "thread_set_team_mode",
        "thread_id": "thread-1",
        "mode": "orchestrator"
    }))
    .expect("set-mode command must decode");
    assert!(matches!(set_mode, Command::ThreadSetTeamMode(_)));
    let value = serde_json::to_value(&set_mode).unwrap();
    assert_eq!(value["method"], json!("thread_set_team_mode"));
    assert_eq!(value["mode"], json!("orchestrator"));

    let reply: Command = serde_json::from_value(json!({
        "method": "agent_team_worker_reply_decision",
        "thread_id": "thread-1",
        "worker_id": "worker-1",
        "decision_id": "decision-1",
        "text": "Use PostgreSQL"
    }))
    .expect("reply-decision command must decode");
    assert!(matches!(reply, Command::AgentTeamWorkerReplyDecision(_)));
    let value = serde_json::to_value(&reply).unwrap();
    assert_eq!(value["method"], json!("agent_team_worker_reply_decision"));
    assert_eq!(value["decision_id"], json!("decision-1"));

    let list: Command = serde_json::from_value(json!({
        "method": "agent_team_worker_list_events",
        "thread_id": "thread-1",
        "limit": 20
    }))
    .expect("list-events command must decode");
    assert!(matches!(list, Command::AgentTeamWorkerListEvents(_)));
    let value = serde_json::to_value(&list).unwrap();
    assert_eq!(value["method"], json!("agent_team_worker_list_events"));
    assert_eq!(value["limit"], json!(20));
}

#[test]
fn orchestrator_command_malformed_payloads_are_rejected_not_unknown() {
    for payload in [
        json!({ "method": "thread_promote_to_orchestrator", "thread_id": 7 }),
        json!({ "method": "thread_set_team_mode", "mode": 3 }),
        json!({
            "method": "agent_team_worker_reply_decision",
            "thread_id": "thread-1",
            "text": true
        }),
        json!({
            "method": "agent_team_worker_list_events",
            "thread_id": "thread-1",
            "limit": "twenty"
        }),
    ] {
        let decoded: Result<Command, _> = serde_json::from_value(payload.clone());
        assert!(
            decoded.is_err(),
            "{payload} must be rejected, not decoded as Unknown"
        );
    }
}
