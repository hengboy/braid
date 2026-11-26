use serde_json::json;

use braid_protocol::domain::{
    Approval, ApprovalStatus, InteractionMode, PermissionMode, ServerEvent, Thread, ThreadStatus,
    Turn, TurnStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::{HostCapabilities, HostDescriptor, HostKind, ProviderHealthStatus};
use braid_protocol::http::ErrorBody;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, MessageSubmitParams,
    RpcErrorResponse, RpcRequest, RpcSuccess, TurnHotSnapshot,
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
        serde_json::to_value(&status).unwrap(),
        json!("waiting_approval")
    );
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
    assert_eq!(serde_json::to_value(&status).unwrap(), json!("queued"));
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
    assert_eq!(serde_json::to_value(&mode).unwrap(), json!("supervised"));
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
    assert_eq!(serde_json::to_value(&code).unwrap(), json!("rate_limited"));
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
fn protocol_constants_match_v1_contract() {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MIN_COMPATIBLE_PROTOCOL, 1);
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
fn unknown_host_kind_decodes_to_unknown() {
    let kind: HostKind = serde_json::from_value(json!("orbital")).unwrap();
    assert_eq!(serde_json::to_value(&kind).unwrap(), json!("unknown"));
}

#[test]
fn unknown_provider_health_status_decodes_to_unknown() {
    let status: ProviderHealthStatus = serde_json::from_value(json!("degraded")).unwrap();
    assert_eq!(serde_json::to_value(&status).unwrap(), json!("unknown"));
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
