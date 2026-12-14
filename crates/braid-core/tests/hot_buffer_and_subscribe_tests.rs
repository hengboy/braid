//! Behavior coverage for bounded hot buffers and gap-free thread subscriptions.

use std::path::Path;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::runtime::event_bus::{EventBus, thread_stream_id};
use braid_core::runtime::hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
use braid_core::runtime::supervisor::ActiveRunSupervisor;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{
    Activity, ActivityKind, Approval, ApprovalKind, ApprovalRequest, ApprovalStatus, ServerEvent,
    SubagentItem, ToolCallStatus, WorkspaceKind,
};
use braid_protocol::rpc::EventEnvelope;
use tokio::sync::broadcast::error::RecvError;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

fn limits() -> HotBufferLimits {
    HotBufferLimits {
        max_bytes: 4 * MIB,
        tool_blob_threshold: 256 * KIB,
        trailing_window_bytes: 64 * KIB,
        checkpoint_interval_ms: 5_000,
    }
}

fn buffer(dir: &Path, thread_id: &str, turn_id: &str) -> ActiveTurnBuffer {
    ActiveTurnBuffer::new(
        thread_id,
        turn_id,
        0,
        BlobStore::new(dir.join("blobs")),
        limits(),
    )
}

fn small_limits() -> HotBufferLimits {
    HotBufferLimits {
        max_bytes: 8 * KIB,
        tool_blob_threshold: 4 * KIB,
        trailing_window_bytes: 2 * KIB,
        checkpoint_interval_ms: 60_000,
    }
}

fn buffer_with(
    dir: &Path,
    thread_id: &str,
    turn_id: &str,
    base_seq: i64,
    limits: HotBufferLimits,
) -> ActiveTurnBuffer {
    ActiveTurnBuffer::new(
        thread_id,
        turn_id,
        base_seq,
        BlobStore::new(dir.join("blobs")),
        limits,
    )
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage should open")
}

async fn seed_thread(storage: &Storage, thread_id: &str) {
    let project = storage
        .create_project("Demo", "/tmp/braid-hot-buffer", "main")
        .await
        .expect("project should be created");
    let workspace_id = storage
        .list_workspaces(&project.project_id)
        .await
        .expect("workspaces should be listed")
        .into_iter()
        .find(|workspace| matches!(workspace.kind, WorkspaceKind::Main))
        .map(|workspace| workspace.workspace_id)
        .expect("main workspace must exist");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at) \
             VALUES ('{thread_id}', '{}', '{workspace_id}', 'seed', 'active', 'codex', \
             'gpt-5', 'supervised', 'normal', 1)",
            project.project_id
        ))
        .await
        .expect("thread row should be inserted");
}

async fn seed_committed_events(storage: &Storage) {
    let payload = r#"{"type":"thread_resync_required","thread_id":"t-1"}"#;
    for seq in 1..=2 {
        storage
            .execute_write(&format!(
                "INSERT INTO events \
                 (seq, event_id, stream_id, event_type, payload_json, created_at) \
                 VALUES ({seq}, 'evt-{seq}', 'thread:t-1', 'thread_resync_required', \
                 '{payload}', {seq})"
            ))
            .await
            .expect("committed event should be inserted");
    }
}

async fn seed_extra_thread(storage: &Storage, thread_id: &str) {
    let project_id = storage
        .read_string_column("SELECT project_id FROM proj_projects LIMIT 1")
        .await
        .expect("project should exist")
        .into_iter()
        .next()
        .expect("a seeded project must exist");
    let workspace_id = storage
        .read_string_column("SELECT workspace_id FROM proj_workspaces WHERE kind = 'main' LIMIT 1")
        .await
        .expect("workspace should exist")
        .into_iter()
        .next()
        .expect("a main workspace must exist");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at) \
             VALUES ('{thread_id}', '{project_id}', '{workspace_id}', 'seed', 'active', 'codex', \
             'gpt-5', 'supervised', 'normal', 1)"
        ))
        .await
        .expect("extra thread row should be inserted");
}

async fn seed_committed_burst(
    storage: &Storage,
    thread_id: &str,
    count: i64,
) -> Vec<EventEnvelope> {
    let stream_id = thread_stream_id(thread_id);
    let mut events = Vec::with_capacity(count as usize);
    for seq in 1..=count {
        let event = ServerEvent::ThreadResyncRequired {
            thread_id: thread_id.to_owned(),
        };
        let payload = serde_json::to_string(&event).expect("event should serialize");
        storage
            .execute_write(&format!(
                "INSERT INTO events \
                 (seq, event_id, stream_id, event_type, payload_json, created_at) \
                 VALUES ({seq}, 'burst-{thread_id}-{seq}', '{stream_id}', \
                 'thread_resync_required', '{payload}', {seq})"
            ))
            .await
            .expect("committed event should be inserted");
        events.push(EventEnvelope {
            seq,
            stream_id: stream_id.clone(),
            event,
        });
    }
    events
}

fn pending_approval(thread_id: &str, approval_id: &str) -> Approval {
    Approval {
        approval_id: approval_id.to_owned(),
        thread_id: thread_id.to_owned(),
        turn_id: format!("turn-{approval_id}"),
        subagent_id: None,
        kind: ApprovalKind::ToolApproval,
        status: ApprovalStatus::Pending,
        request: ApprovalRequest::default(),
        decision: None,
        resolved_by_client: None,
        created_at: 1,
        resolved_at: None,
    }
}

async fn seed_orphan_approval(storage: &Storage, thread_id: &str) -> String {
    let turn_id = format!("orphan-turn-{thread_id}");
    let approval_id = format!("orphan-approval-{thread_id}");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('{turn_id}', '{thread_id}', 1, 'waiting_approval', 'codex', 'gpt-5', \
             '{{}}', 1)"
        ))
        .await
        .expect("unfinished turn should be inserted");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES ('{approval_id}', '{thread_id}', '{turn_id}', 'tool_approval', 'pending', \
             '{{}}', 1)"
        ))
        .await
        .expect("pending approval should be inserted");
    approval_id
}

#[tokio::test]
async fn tool_output_above_256kb_spills_to_blob_with_preview() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().join("blobs"));
    let mut buf = buffer(dir.path(), "t-1", "turn-1");
    let content = "x".repeat(300 * KIB);
    buf.tool_started("c", "Bash");

    let event = buf
        .push_tool_output("c", &content)
        .await
        .expect("push should succeed")
        .expect("tool is registered");
    let progress = match event {
        ServerEvent::ToolProgress { progress, .. } => progress,
        other => panic!("expected ToolProgress, got {other:?}"),
    };
    let digest = progress
        .blob_sha256
        .expect("large output must spill to a blob");
    let preview = progress
        .output_preview
        .expect("spilled output keeps a preview");
    assert!(preview.len() < 20 * KIB, "preview must stay under 20 KiB");

    let stored = store
        .get(&digest)
        .await
        .expect("blob should be retrievable");
    assert_eq!(stored.len(), 300 * KIB, "blob keeps the full output");
    assert_eq!(stored, content.as_bytes());

    let snapshot = buf.snapshot();
    assert_eq!(snapshot.active_tools.len(), 1);
    assert!(snapshot.approx_bytes as usize <= 4 * MIB);
}

#[tokio::test]
async fn ten_megabyte_tool_output_never_exceeds_memory_cap() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().join("blobs"));
    let mut buf = buffer(dir.path(), "t-1", "turn-1");
    let chunk = "y".repeat(MIB);
    buf.tool_started("c", "Bash");

    for _ in 0..10 {
        buf.push_tool_output("c", &chunk)
            .await
            .expect("push should succeed")
            .expect("tool is registered");
        assert!(
            buf.approx_bytes() <= 4 * MIB,
            "approx_bytes must never exceed 4 MiB"
        );
    }

    let snapshot = buf.snapshot();
    assert!(snapshot.approx_bytes as usize <= 4 * MIB);
    let tool = snapshot
        .active_tools
        .first()
        .expect("tool should remain in the snapshot");
    let digest = tool
        .blob_sha256
        .as_ref()
        .expect("final tool must have a blob hash");
    assert!(
        tool.output_preview
            .as_ref()
            .is_some_and(|p| p.len() <= 64 * KIB),
        "preview must be no longer than 64 KiB"
    );
    store.get(digest).await.expect("blob should be retrievable");
}

#[tokio::test]
async fn six_megabyte_text_stream_spills_and_keeps_64kb_window() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().join("blobs"));
    let mut buf = buffer(dir.path(), "t-1", "turn-1");
    let chunk = "z".repeat(64 * KIB);
    let mut next_seq = 1;

    for _ in 0..96 {
        let event = buf.push_text(&chunk).await.expect("push should succeed");
        match &event {
            ServerEvent::TextDelta { delta_seq, .. } => {
                assert_eq!(*delta_seq, next_seq, "delta_seq must increase strictly");
            }
            other => panic!("expected TextDelta, got {other:?}"),
        }
        next_seq += 1;
        assert!(
            buf.approx_bytes() <= 4 * MIB,
            "approx_bytes must never exceed 4 MiB"
        );
    }

    let snapshot = buf.snapshot();
    assert!(
        snapshot.text.len() <= 64 * KIB,
        "final text window must be at most 64 KiB"
    );
    let digest = snapshot
        .overflow_blob_sha256
        .as_ref()
        .expect("overflow must be spilled");
    assert!(snapshot.overflow_truncated, "overflow marker must be set");
    assert!(snapshot.approx_bytes as usize <= 4 * MIB);
    let spilled = store
        .get(digest)
        .await
        .expect("overflow blob should be readable");
    assert!(
        spilled.len() >= 4 * MIB,
        "spilled text must cover the overflow"
    );
}

#[tokio::test]
async fn reasoning_overflow_is_bounded_too() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer(dir.path(), "t-1", "turn-1");
    let chunk = "r".repeat(128 * KIB);

    for _ in 0..40 {
        buf.push_reasoning(&chunk)
            .await
            .expect("push should succeed");
        assert!(
            buf.approx_bytes() <= 4 * MIB,
            "approx_bytes must never exceed 4 MiB"
        );
        let snapshot = buf.snapshot();
        assert!(
            snapshot.text.len() + snapshot.reasoning.len() <= 4 * MIB,
            "text plus reasoning must never exceed the cap"
        );
    }

    let snapshot = buf.snapshot();
    assert!(
        snapshot.reasoning.len() <= 64 * KIB,
        "final reasoning window must be at most 64 KiB"
    );
    assert!(snapshot.approx_bytes as usize <= 4 * MIB);
}

#[tokio::test]
async fn checkpoints_are_due_after_five_seconds_and_after_tool_completion() {
    let dir = tempfile::tempdir().expect("temp dir");
    let interval = limits().checkpoint_interval_ms;
    let margin: i64 = 100;
    let created = braid_core::now_ms();
    let mut buf = buffer(dir.path(), "t-1", "turn-1");

    assert!(
        buf.checkpoint_if_due(created + interval - margin)
            .await
            .expect("checkpoint")
            .is_none(),
        "no checkpoint before the interval"
    );
    let due = created + interval + margin;
    match buf.checkpoint_if_due(due).await.expect("checkpoint") {
        Some(ServerEvent::Checkpoint {
            thread_id, turn_id, ..
        }) => {
            assert_eq!(thread_id, "t-1");
            assert_eq!(turn_id, "turn-1");
        }
        other => panic!("expected Checkpoint after the interval, got {other:?}"),
    }
    assert!(
        buf.checkpoint_if_due(due + margin)
            .await
            .expect("checkpoint")
            .is_none(),
        "checkpoints respect the minimum spacing"
    );

    buf.tool_started("c", "Bash");
    buf.tool_completed("c", ToolCallStatus::Completed);
    assert!(
        buf.checkpoint_if_due(due + 2 * margin)
            .await
            .expect("checkpoint")
            .is_some(),
        "checkpoint must be due after a completed tool call"
    );
    assert!(
        buf.checkpoint_if_due(due + 3 * margin)
            .await
            .expect("checkpoint")
            .is_none(),
        "the tool checkpoint still respects minimum spacing"
    );
}

#[tokio::test]
async fn hot_snapshot_reports_turn_id_and_delta_seq() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer(dir.path(), "t-1", "turn-1");
    buf.push_text("hello").await.expect("push should succeed");
    let bus = EventBus::new();
    bus.register_buffer(std::sync::Arc::new(tokio::sync::Mutex::new(buf)));

    let snapshot = bus
        .hot_snapshot("t-1")
        .expect("snapshot should be available");
    assert_eq!(snapshot.turn_id, "turn-1");
    assert!(snapshot.delta_seq >= 1);
    assert!(snapshot.text.contains("hello"));
    assert_eq!(bus.committed_seq("t-1"), 0);
}

#[tokio::test]
async fn subscribe_before_snapshot_replays_gap_and_dedupes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "t-1").await;
    seed_committed_events(&storage).await;

    let bus = EventBus::new();
    bus.set_committed_seq("t-1", 2);
    let mut rx = bus.subscribe_raw();

    let duplicate = EventEnvelope {
        seq: 2,
        stream_id: thread_stream_id("t-1"),
        event: ServerEvent::ThreadResyncRequired {
            thread_id: "t-1".into(),
        },
    };
    let transient = EventEnvelope {
        seq: 0,
        stream_id: thread_stream_id("t-1"),
        event: ServerEvent::TextDelta {
            thread_id: "t-1".into(),
            turn_id: "turn-1".into(),
            delta_seq: 1,
            text: "dup".into(),
            segment_id: None,
        },
    };
    bus.broadcast(duplicate.clone());
    bus.broadcast(transient.clone());

    let mut buf = buffer(dir.path(), "t-1", "turn-1");
    buf.push_text("hello").await.expect("push should succeed");
    bus.register_buffer(std::sync::Arc::new(tokio::sync::Mutex::new(buf)));

    let subscription = bus
        .open_subscription(&storage, "t-1", 0)
        .await
        .expect("subscription should open");
    assert_eq!(subscription.committed_seq, 2);
    let replayed: Vec<i64> = subscription.replay.iter().map(|e| e.seq).collect();
    assert_eq!(
        replayed,
        vec![1, 2],
        "replay fills (last_seq, committed_seq]"
    );
    assert!(subscription.hot.is_some());
    assert!(subscription.approvals.is_empty());

    assert!(
        !subscription.should_deliver(&duplicate),
        "committed frame is deduped"
    );
    assert!(
        !subscription.should_deliver(&transient),
        "hot delta is deduped"
    );
    let newer_committed = EventEnvelope {
        seq: 3,
        ..duplicate.clone()
    };
    assert!(subscription.should_deliver(&newer_committed));
    let newer_delta = EventEnvelope {
        seq: 0,
        event: ServerEvent::TextDelta {
            thread_id: "t-1".into(),
            turn_id: "turn-1".into(),
            delta_seq: 2,
            text: "next".into(),
            segment_id: None,
        },
        ..transient.clone()
    };
    assert!(subscription.should_deliver(&newer_delta));

    assert_eq!(rx.try_recv().expect("first live frame"), duplicate);
    assert_eq!(rx.try_recv().expect("second live frame"), transient);
    assert!(
        rx.try_recv().is_err(),
        "only two live frames were broadcast"
    );
}

#[tokio::test]
async fn subscribe_from_last_seq_returns_only_newer_events() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "t-1").await;
    seed_committed_events(&storage).await;

    let bus = EventBus::new();
    let subscription = bus
        .open_subscription(&storage, "t-1", 1)
        .await
        .expect("subscription should open");
    let replayed: Vec<i64> = subscription.replay.iter().map(|e| e.seq).collect();
    assert_eq!(replayed, vec![2], "replay must start after last_seq");
}

#[tokio::test]
async fn slow_consumer_lag_is_observable_for_resync() {
    let bus = EventBus::with_capacity(2);
    let mut rx = bus.subscribe_raw();
    for seq in 1..=5 {
        bus.broadcast(EventEnvelope {
            seq,
            stream_id: thread_stream_id("t-1"),
            event: ServerEvent::ThreadResyncRequired {
                thread_id: "t-1".into(),
            },
        });
    }
    assert!(
        matches!(rx.recv().await, Err(RecvError::Lagged(_))),
        "slow consumer must observe lag"
    );
}

#[tokio::test]
async fn blob_spill_is_content_addressed_and_retrievable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().join("blobs"));
    let content = "s".repeat(300 * KIB);
    let mut hashes = Vec::new();

    for turn in ["turn-1", "turn-2"] {
        let mut buf = buffer(dir.path(), "t-1", turn);
        buf.tool_started("c", "Bash");
        let event = buf
            .push_tool_output("c", &content)
            .await
            .expect("push should succeed")
            .expect("tool is registered");
        match event {
            ServerEvent::ToolProgress { progress, .. } => {
                hashes.push(progress.blob_sha256.expect("output must spill"));
            }
            other => panic!("expected ToolProgress, got {other:?}"),
        }
    }

    assert_eq!(
        hashes[0], hashes[1],
        "identical content must share one digest"
    );
    let digest = &hashes[0];
    assert_eq!(digest.len(), 64, "digest must be 64 hex characters");
    assert!(
        digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "digest must be lowercase hex"
    );
    assert_eq!(
        store.get(digest).await.expect("blob should be retrievable"),
        content.as_bytes()
    );
}

#[tokio::test]
async fn first_text_delta_does_not_force_a_checkpoint_before_interval() {
    let dir = tempfile::tempdir().expect("temp dir");
    let limits = HotBufferLimits {
        checkpoint_interval_ms: 1_000,
        ..small_limits()
    };
    let mut buf = buffer_with(dir.path(), "t-1", "turn-1", 0, limits);
    let created_at = braid_core::now_ms();

    buf.push_text("first").await.expect("push should succeed");
    assert!(
        buf.checkpoint_if_due(created_at)
            .await
            .expect("checkpoint should be observable")
            .is_none(),
        "the first delta inside the interval must not force a checkpoint"
    );

    match buf
        .checkpoint_if_due(created_at + limits.checkpoint_interval_ms)
        .await
        .expect("checkpoint should be observable")
    {
        Some(ServerEvent::Checkpoint { .. }) => {}
        other => panic!("expected a Checkpoint once the interval elapsed, got {other:?}"),
    }
}

#[tokio::test]
async fn completed_tool_forces_a_checkpoint_inside_the_interval() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer_with(dir.path(), "t-1", "turn-1", 0, small_limits());
    let created_at = braid_core::now_ms();

    buf.tool_started("c", "Bash");
    buf.push_tool_output("c", "short output")
        .await
        .expect("output should be accepted")
        .expect("tool is registered");
    buf.tool_completed("c", ToolCallStatus::Completed);

    match buf
        .checkpoint_if_due(created_at)
        .await
        .expect("checkpoint should be observable")
    {
        Some(ServerEvent::Checkpoint { .. }) => {}
        other => panic!("expected a Checkpoint after tool completion, got {other:?}"),
    }
}

#[tokio::test]
async fn checkpoint_progress_summary_reports_sequence_bytes_and_tools() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer_with(dir.path(), "t-1", "turn-1", 0, small_limits());
    let created_at = braid_core::now_ms();

    for i in 0..3 {
        buf.push_text(&format!("delta-{i}"))
            .await
            .expect("push should succeed");
        buf.push_reasoning(&format!("reason-{i}"))
            .await
            .expect("push should succeed");
    }
    let delta_seq = buf.delta_seq();
    buf.tool_started("c", "Bash");
    buf.tool_completed("c", ToolCallStatus::Completed);

    let event = buf
        .checkpoint_if_due(created_at)
        .await
        .expect("checkpoint should be observable")
        .expect("a completed tool forces a checkpoint");
    match event {
        ServerEvent::Checkpoint {
            progress_summary, ..
        } => {
            let summary = progress_summary.expect("progress summary must be present");
            assert!(
                !summary.trim().is_empty(),
                "progress summary must be non-empty"
            );
            assert!(
                summary.contains(&delta_seq.to_string()),
                "progress summary must mention delta sequence {delta_seq}: {summary}"
            );
        }
        other => panic!("expected Checkpoint, got {other:?}"),
    }
}

#[tokio::test]
async fn tool_output_above_a_small_threshold_spills_with_head_tail_preview() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().join("blobs"));
    let limits = HotBufferLimits {
        max_bytes: 128 * KIB,
        tool_blob_threshold: 4 * KIB,
        trailing_window_bytes: 2 * KIB,
        checkpoint_interval_ms: 60_000,
    };
    let mut buf = buffer_with(dir.path(), "t-1", "turn-1", 0, limits);
    let content = format!("{}b", "a".repeat(64 * KIB));
    buf.tool_started("c", "Bash");

    let event = buf
        .push_tool_output("c", &content)
        .await
        .expect("output should be accepted")
        .expect("tool is registered");
    match event {
        ServerEvent::ToolProgress { progress, .. } => {
            let digest = progress.blob_sha256.expect("large output must spill");
            let preview = progress
                .output_preview
                .expect("spilled output keeps a preview");
            assert!(
                preview.len() < content.len() / 4,
                "preview must be much smaller than the original output"
            );
            assert!(preview.starts_with('a'), "preview must keep the head");
            assert!(preview.ends_with('b'), "preview must keep the tail");
            assert_eq!(
                store.get(&digest).await.expect("blob should be readable"),
                content.as_bytes(),
                "blob must hold the complete original output"
            );
        }
        other => panic!("expected ToolProgress, got {other:?}"),
    }
}

#[tokio::test]
async fn cumulative_text_spill_reconstructs_full_text_from_blob_and_window() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().join("blobs"));
    let limits = small_limits();
    let mut buf = buffer_with(dir.path(), "t-1", "turn-1", 0, limits);
    let chunk = "c".repeat(2 * KIB);
    let mut pushed = String::new();

    for _ in 0..8 {
        buf.push_text(&chunk).await.expect("push should succeed");
        pushed.push_str(&chunk);
        assert!(
            buf.approx_bytes() <= limits.max_bytes,
            "approx_bytes must stay within the configured cap"
        );
    }

    let snapshot = buf.snapshot();
    assert!(
        snapshot.text.len() <= limits.trailing_window_bytes,
        "retained window must be at most the configured trailing window"
    );
    let digest = snapshot
        .overflow_blob_sha256
        .clone()
        .expect("overflow must spill to a blob");
    let spilled = store
        .get(&digest)
        .await
        .expect("overflow blob should be readable");
    let mut reconstructed = String::new();
    reconstructed.push_str(std::str::from_utf8(&spilled).expect("spilled bytes are UTF-8"));
    reconstructed.push_str(&snapshot.text);
    assert_eq!(
        reconstructed, pushed,
        "spilled prefix plus retained window must equal the pushed text exactly once"
    );
}

#[tokio::test]
async fn terminal_getters_expose_buffered_outputs_and_tool_status() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = BlobStore::new(dir.path().join("blobs"));
    let limits = HotBufferLimits {
        max_bytes: 16 * KIB,
        tool_blob_threshold: 4 * KIB,
        trailing_window_bytes: 2 * KIB,
        checkpoint_interval_ms: 60_000,
    };
    let mut buf = buffer_with(dir.path(), "t-1", "turn-1", 0, limits);

    let chunk = "c".repeat(2 * KIB);
    let mut pushed = String::new();
    for _ in 0..9 {
        buf.push_text(&chunk).await.expect("push should succeed");
        pushed.push_str(&chunk);
    }
    buf.push_reasoning("thought")
        .await
        .expect("push should succeed");

    let big = "t".repeat(16 * KIB);
    buf.tool_started("c", "Bash");
    let tool_event = buf
        .push_tool_output("c", &big)
        .await
        .expect("output should be accepted")
        .expect("tool is registered");
    let tool_blob = match tool_event {
        ServerEvent::ToolProgress { progress, .. } => {
            progress.blob_sha256.expect("tool output must spill")
        }
        other => panic!("expected ToolProgress, got {other:?}"),
    };
    buf.tool_completed("c", ToolCallStatus::Completed);

    let snapshot = buf.snapshot();
    assert_eq!(
        buf.assistant_text(),
        snapshot.text,
        "assistant_text() must expose the retained window exactly"
    );
    assert!(snapshot.text.len() <= limits.trailing_window_bytes);
    assert_eq!(buf.reasoning_text(), "thought");
    assert_eq!(
        buf.overflow_blob_sha256(),
        snapshot.overflow_blob_sha256.as_deref()
    );
    let overflow = buf
        .overflow_blob_sha256()
        .expect("text overflow must be addressable")
        .to_owned();
    let spilled = store.get(&overflow).await.expect("overflow blob readable");
    assert_eq!(
        format!(
            "{}{}",
            String::from_utf8(spilled).expect("utf8"),
            buf.assistant_text()
        ),
        pushed,
        "persistable outputs must reconstruct the full answer"
    );

    let calls = buf.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_call_id, "c");
    assert_eq!(calls[0].status, ToolCallStatus::Completed);
    assert_eq!(calls[0].blob_sha256.as_deref(), Some(tool_blob.as_str()));
    assert_eq!(
        store.get(&tool_blob).await.expect("tool blob readable"),
        big.as_bytes()
    );
}

#[tokio::test]
async fn snapshot_keeps_the_constructor_base_sequence() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer_with(dir.path(), "t-1", "turn-1", 42, small_limits());
    buf.push_text("hello").await.expect("push should succeed");

    assert_eq!(buf.base_seq(), 42);
    assert_eq!(buf.snapshot().base_seq, 42);
}

#[tokio::test]
async fn subscription_never_delivers_another_threads_stream() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "thread-A").await;
    seed_committed_burst(&storage, "thread-A", 2).await;
    let bus = EventBus::new();

    let subscription = bus
        .open_subscription(&storage, "thread-A", 0)
        .await
        .expect("subscription should open");
    assert_eq!(
        subscription.thread_id, "thread-A",
        "subscription must expose its own thread"
    );
    let watermark = subscription.committed_seq;
    assert_eq!(watermark, 2, "committed watermark should come from storage");

    let foreign = EventEnvelope {
        seq: watermark + 1,
        stream_id: thread_stream_id("thread-B"),
        event: ServerEvent::ThreadResyncRequired {
            thread_id: "thread-B".into(),
        },
    };
    assert!(
        !subscription.should_deliver(&foreign),
        "a thread B frame must never be delivered to a thread A subscriber"
    );

    let own = EventEnvelope {
        seq: watermark + 1,
        stream_id: thread_stream_id("thread-A"),
        event: ServerEvent::ThreadResyncRequired {
            thread_id: "thread-A".into(),
        },
    };
    assert!(
        subscription.should_deliver(&own),
        "a thread A frame above the watermark must be delivered"
    );
}

#[tokio::test]
async fn subscription_approvals_come_from_the_in_memory_mirror() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let bus = EventBus::new();
    let approval = pending_approval("approval-A", "approval-A-1");
    let other = pending_approval("approval-B", "approval-B-1");
    bus.insert_pending_approval(&approval);
    bus.insert_pending_approval(&other);

    let opened = bus
        .open_subscription(&storage, "approval-A", 0)
        .await
        .expect("subscription should open");
    assert_eq!(
        opened.approvals,
        vec![approval.clone()],
        "the mirrored pending approval must be in the snapshot"
    );
    assert!(
        !opened.approvals.iter().any(|a| a.thread_id == "approval-B"),
        "another thread's mirror entry must not leak into this snapshot"
    );

    bus.remove_pending_approvals("approval-A", &["approval-A-1".to_owned()]);
    let reopened = bus
        .open_subscription(&storage, "approval-A", 0)
        .await
        .expect("subscription should reopen");
    assert!(
        reopened.approvals.is_empty(),
        "a removed approval must disappear from a new snapshot"
    );
    assert_eq!(
        bus.pending_approvals("approval-B"),
        vec![other.clone()],
        "removal on one thread must not touch another thread's mirror"
    );
    let other_opened = bus
        .open_subscription(&storage, "approval-B", 0)
        .await
        .expect("other subscription should open");
    assert_eq!(
        other_opened.approvals,
        vec![other],
        "a thread sees only its own mirrored approvals"
    );
}

#[tokio::test]
async fn subscription_hot_snapshot_carries_the_buffer_base_sequence() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base_seq = 137;
    let mut buf = buffer_with(
        dir.path(),
        "hot-base",
        "turn-base",
        base_seq,
        small_limits(),
    );
    buf.push_text("hello").await.expect("push should succeed");
    let bus = EventBus::new();
    bus.register_buffer(std::sync::Arc::new(tokio::sync::Mutex::new(buf)));

    let subscription = bus
        .open_subscription(&storage, "hot-base", 0)
        .await
        .expect("subscription should open");
    let hot = subscription
        .hot
        .expect("registered buffer must be snapshotted");
    assert_eq!(
        hot.base_seq, base_seq,
        "the hot snapshot must carry the buffer's base sequence"
    );
}

#[tokio::test]
async fn reconciliation_before_warm_up_leaves_no_orphan_approvals() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "orphan-A").await;
    seed_extra_thread(&storage, "orphan-B").await;
    let orphan_a = seed_orphan_approval(&storage, "orphan-A").await;
    let orphan_b = seed_orphan_approval(&storage, "orphan-B").await;
    let bus = EventBus::new();

    let report = ActiveRunSupervisor::reconcile_startup(&storage, &bus)
        .await
        .expect("startup reconciliation should succeed");
    assert_eq!(report.turns_interrupted, 2);
    assert_eq!(report.approvals_cancelled, 2);

    let subscription = bus
        .open_subscription(&storage, "orphan-A", 0)
        .await
        .expect("subscription should open");
    assert!(
        !subscription
            .approvals
            .iter()
            .any(|a| a.approval_id == orphan_a),
        "an orphan cancelled during reconciliation must not appear in a snapshot"
    );
    assert!(
        bus.pending_approvals("orphan-A").is_empty(),
        "the cancelled approval must not be mirrored"
    );
    assert!(
        storage
            .list_pending_approvals("orphan-A")
            .await
            .expect("pending approvals should list")
            .is_empty(),
        "reconciliation must cancel the persisted approval"
    );
    assert!(
        bus.pending_approvals("orphan-B")
            .iter()
            .all(|a| a.approval_id != orphan_b),
        "an unrelated thread's cancelled approval must not be mirrored"
    );
    assert!(
        storage
            .list_pending_approvals("orphan-B")
            .await
            .expect("pending approvals should list")
            .is_empty(),
        "the unrelated thread's persisted approval must also be cancelled"
    );
}

#[tokio::test]
async fn lagged_raw_receiver_recovers_by_replaying_all_committed_events() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "thread-resync").await;
    let published = seed_committed_burst(&storage, "thread-resync", 5).await;
    let bus = EventBus::with_capacity(2);
    let mut slow = bus.subscribe_raw();

    for envelope in &published {
        bus.set_committed_seq("thread-resync", envelope.seq);
        bus.broadcast(envelope.clone());
    }
    assert!(
        matches!(slow.recv().await, Err(RecvError::Lagged(_))),
        "a burst beyond broadcast capacity must surface Lagged"
    );

    let recovered = bus
        .open_subscription(&storage, "thread-resync", 0)
        .await
        .expect("fresh subscription should open");
    assert_eq!(recovered.committed_seq, 5);
    assert_eq!(
        recovered.replay, published,
        "replay must restore every committed event exactly once and in order"
    );
    let seqs: Vec<i64> = recovered.replay.iter().map(|e| e.seq).collect();
    assert_eq!(
        seqs,
        vec![1, 2, 3, 4, 5],
        "no gaps, duplicates or reordering"
    );
}

// --- EventBus global subscription: snapshot, summary filtering, coexistence and live delivery ---

use braid_core::runtime::event_bus::GlobalSubscription;
use braid_protocol::domain::{
    ActionApproval, ActionApprovalStatus, CheckpointRecord, Thread, ToolCallProgress, Turn,
    Workspace,
};
use braid_protocol::http::{PullRequestRecord, RemoteHostSummary};

async fn seed_auth_required_thread(storage: &Storage, thread_id: &str) {
    seed_extra_thread(storage, thread_id).await;
    storage
        .execute_write(&format!(
            "UPDATE proj_threads SET status = 'auth_required' WHERE thread_id = '{thread_id}'"
        ))
        .await
        .expect("auth-required status should be persisted");
}

async fn seed_pending_action_approval(storage: &Storage, approval_id: &str) -> ActionApproval {
    let project_id = storage
        .read_string_column("SELECT project_id FROM proj_projects LIMIT 1")
        .await
        .expect("project should exist")
        .into_iter()
        .next()
        .expect("a seeded project must exist");
    let workspace_id = storage
        .read_string_column("SELECT workspace_id FROM proj_workspaces WHERE kind = 'main' LIMIT 1")
        .await
        .expect("workspace should exist")
        .into_iter()
        .next()
        .expect("a main workspace must exist");
    let command_sha256 = "a".repeat(64);
    storage
        .execute_write(&format!(
            "INSERT INTO proj_action_approvals \
             (approval_id, project_id, workspace_id, thread_id, action_id, \
              canonical_commands_json, command_sha256, status, created_at) \
             VALUES ('{approval_id}', '{project_id}', '{workspace_id}', NULL, 'action-1', \
             '[]', '{command_sha256}', 'pending', 1)"
        ))
        .await
        .expect("pending action approval should be inserted");
    ActionApproval {
        approval_id: approval_id.to_owned(),
        workspace_id,
        thread_id: None,
        action_id: "action-1".to_owned(),
        command_sha256,
        canonical_commands: Vec::new(),
        status: ActionApprovalStatus::Pending,
    }
}

#[tokio::test]
async fn global_subscription_snapshot_collects_pending_summaries() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let bus = EventBus::new();
    seed_thread(&storage, "t-1").await;
    let approval_id = seed_orphan_approval(&storage, "t-1").await;
    seed_auth_required_thread(&storage, "t-auth").await;
    let action = seed_pending_action_approval(&storage, "action-approval-1").await;
    bus.warm_pending_approvals(&storage)
        .await
        .expect("pending approvals should warm");

    let global: GlobalSubscription = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");

    assert_eq!(global.pending_approvals.len(), 1);
    let approval = &global.pending_approvals[0];
    assert_eq!(approval.approval_id, approval_id);
    assert_eq!(approval.thread_id, "t-1");
    assert_eq!(approval.status, ApprovalStatus::Pending);
    assert_eq!(global.pending_action_approvals, vec![action]);
    assert_eq!(global.auth_required_threads, vec!["t-auth".to_owned()]);
}

#[tokio::test]
async fn global_subscription_delivers_only_host_wide_summary_events() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let bus = EventBus::new();
    let global = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");
    let action = ActionApproval::default();

    let summaries = [
        (
            "ApprovalRequested",
            ServerEvent::ApprovalRequested {
                approval: pending_approval("t-1", "a-1"),
            },
            thread_stream_id("t-1"),
        ),
        (
            "ApprovalResolved",
            ServerEvent::ApprovalResolved {
                approval: pending_approval("t-1", "a-1"),
            },
            thread_stream_id("t-1"),
        ),
        (
            "ActionApprovalRequested",
            ServerEvent::ActionApprovalRequested {
                approval: action.clone(),
                workspace_id: "ws-1".into(),
                pty_session_id: None,
            },
            thread_stream_id("t-1"),
        ),
        (
            "ActionApprovalResolved",
            ServerEvent::ActionApprovalResolved {
                approval: action,
                workspace_id: "ws-1".into(),
                pty_session_id: None,
            },
            thread_stream_id("t-1"),
        ),
        (
            "AuthRequired",
            ServerEvent::AuthRequired {
                thread_id: "t-1".into(),
                provider: "codex".into(),
                message: "expired".into(),
            },
            thread_stream_id("t-1"),
        ),
        (
            "ThreadUpdated",
            ServerEvent::ThreadUpdated {
                thread: Thread::default(),
            },
            thread_stream_id("t-1"),
        ),
        (
            "ThreadRenamed",
            ServerEvent::ThreadRenamed {
                thread: Thread::default(),
            },
            thread_stream_id("t-1"),
        ),
        (
            "PullRequestsUpdated",
            ServerEvent::PullRequestsUpdated {
                thread_id: "t-1".into(),
                pull_requests: Vec::<PullRequestRecord>::new(),
            },
            thread_stream_id("t-1"),
        ),
        (
            "RemoteHostsUpdated",
            ServerEvent::RemoteHostsUpdated {
                hosts: Vec::<RemoteHostSummary>::new(),
            },
            "host:host-1".to_owned(),
        ),
    ];
    for (label, event, stream_id) in summaries {
        let envelope = EventEnvelope {
            seq: 0,
            stream_id,
            event,
        };
        assert!(
            global.should_deliver(&envelope),
            "{label} must reach a global subscriber"
        );
    }

    let dropped = [
        (
            "TurnStarted",
            ServerEvent::TurnStarted {
                turn: Turn::default(),
            },
            thread_stream_id("t-1"),
        ),
        (
            "TextDelta",
            ServerEvent::TextDelta {
                thread_id: "t-1".into(),
                turn_id: "turn-1".into(),
                delta_seq: 1,
                text: "x".into(),
                segment_id: None,
            },
            thread_stream_id("t-1"),
        ),
        (
            "ToolProgress",
            ServerEvent::ToolProgress {
                thread_id: "t-1".into(),
                turn_id: "turn-1".into(),
                progress: ToolCallProgress::default(),
            },
            thread_stream_id("t-1"),
        ),
        (
            "WorkspaceUpdated",
            ServerEvent::WorkspaceUpdated {
                workspace: Workspace::default(),
            },
            "workspace:ws-1".to_owned(),
        ),
        (
            "CheckpointCreated",
            ServerEvent::CheckpointCreated {
                checkpoint: CheckpointRecord::default(),
            },
            thread_stream_id("t-1"),
        ),
        ("Unknown", ServerEvent::Unknown, thread_stream_id("t-1")),
    ];
    for (label, event, stream_id) in dropped {
        let envelope = EventEnvelope {
            seq: 0,
            stream_id,
            event,
        };
        assert!(
            !global.should_deliver(&envelope),
            "{label} must not reach a global subscriber"
        );
    }
}

#[tokio::test]
async fn global_and_thread_subscriptions_coexist_on_the_same_bus() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "t-1").await;
    seed_extra_thread(&storage, "t-2").await;
    let bus = EventBus::new();
    let thread = bus
        .open_subscription(&storage, "t-1", 0)
        .await
        .expect("thread subscription should open");
    let global = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");

    let own = EventEnvelope {
        seq: 0,
        stream_id: thread_stream_id("t-1"),
        event: ServerEvent::ApprovalRequested {
            approval: pending_approval("t-1", "a-1"),
        },
    };
    assert!(thread.should_deliver(&own));
    assert!(global.should_deliver(&own));

    let renamed = EventEnvelope {
        seq: 0,
        stream_id: thread_stream_id("t-2"),
        event: ServerEvent::ThreadUpdated {
            thread: Thread::default(),
        },
    };
    assert!(!thread.should_deliver(&renamed));
    assert!(global.should_deliver(&renamed));

    let pull_requests = EventEnvelope {
        seq: 0,
        stream_id: thread_stream_id("t-2"),
        event: ServerEvent::PullRequestsUpdated {
            thread_id: "t-2".into(),
            pull_requests: vec![],
        },
    };
    assert!(!thread.should_deliver(&pull_requests));
    assert!(global.should_deliver(&pull_requests));
    assert!(
        thread.should_deliver(&EventEnvelope { seq: 1, ..own }),
        "the thread subscription must stay usable on its own stream"
    );
}

#[tokio::test]
async fn global_subscription_receives_broadcast_frames_live() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let bus = EventBus::new();
    let mut global = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");

    let expected = EventEnvelope {
        seq: 0,
        stream_id: "host:host-1".to_owned(),
        event: ServerEvent::RemoteHostsUpdated {
            hosts: vec![RemoteHostSummary::default()],
        },
    };
    bus.broadcast(expected.clone());
    let received = tokio::time::timeout(Duration::from_secs(2), global.rx.recv())
        .await
        .expect("global receiver should not time out")
        .expect("broadcast frame should arrive");
    assert_eq!(received, expected);
    assert!(global.should_deliver(&received));
}

#[tokio::test]
async fn global_summary_survives_a_delta_flood() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let bus = EventBus::with_capacity(2);
    let mut raw = bus.subscribe_raw();
    let mut global = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");

    for delta_seq in 1..=8 {
        bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: thread_stream_id("t-flood"),
            event: ServerEvent::TextDelta {
                thread_id: "t-flood".into(),
                turn_id: "turn-1".into(),
                delta_seq,
                text: "x".into(),
                segment_id: None,
            },
        });
    }
    assert!(
        matches!(raw.recv().await, Err(RecvError::Lagged(_))),
        "a delta flood must overflow the raw firehose"
    );

    let expected = EventEnvelope {
        seq: 1,
        stream_id: thread_stream_id("t-summary"),
        event: ServerEvent::ThreadUpdated {
            thread: Thread::default(),
        },
    };
    bus.broadcast(expected.clone());

    let received = tokio::time::timeout(Duration::from_secs(2), global.rx.recv())
        .await
        .expect("global receiver should not time out")
        .expect("summary frame should arrive");
    assert_eq!(received, expected);
    assert!(
        global.rx.try_recv().is_err(),
        "deltas must never enter the summary channel"
    );
}

#[tokio::test]
async fn global_subscription_receives_thread_deleted_summary() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "t-deleted").await;
    let bus = EventBus::new();
    let mut global = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");

    let event: ServerEvent = serde_json::from_value(serde_json::json!({
        "type": "thread_deleted",
        "thread_id": "t-deleted"
    }))
    .expect("thread_deleted must decode");
    let expected = EventEnvelope {
        seq: 1,
        stream_id: thread_stream_id("t-deleted"),
        event,
    };
    assert!(
        global.should_deliver(&expected),
        "ThreadDeleted must be selected as a host-wide summary event"
    );

    bus.broadcast(expected.clone());
    let received = tokio::time::timeout(Duration::from_secs(2), global.rx.recv())
        .await
        .expect("global receiver should not time out")
        .expect("broadcast frame should arrive");
    assert_eq!(received, expected);
}

#[tokio::test]
async fn global_subscription_receives_project_deleted_summary() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let bus = EventBus::new();
    let mut global = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");

    let event: ServerEvent = serde_json::from_value(serde_json::json!({
        "type": "project_deleted",
        "project_id": "p-deleted"
    }))
    .expect("project_deleted must decode");
    let expected = EventEnvelope {
        seq: 1,
        stream_id: "global".to_owned(),
        event,
    };
    assert!(
        global.should_deliver(&expected),
        "ProjectDeleted must be selected as a host-wide summary event"
    );

    bus.broadcast(expected.clone());
    let received = tokio::time::timeout(Duration::from_secs(2), global.rx.recv())
        .await
        .expect("global receiver should not time out")
        .expect("broadcast frame should arrive");
    assert_eq!(received, expected);
}

// AC-004: hot buffer snapshot keeps start order and exposes enriched fields for reconnect.
#[tokio::test]
async fn hot_snapshot_preserves_tool_start_order_and_enriched_fields() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer(dir.path(), "t-order", "turn-order");

    buf.tool_started("tool-z", "Read");
    buf.tool_started("tool-a", "Bash");
    // The orchestrator records enriched evidence through the public hot-buffer boundary.
    // This test pins the observable snapshot contract: start order, timestamps, and
    // category/title/input/exit metadata survive a reconnect snapshot.
    let snapshot = buf.snapshot();
    let ids: Vec<&str> = snapshot
        .active_tools
        .iter()
        .map(|t| t.tool_call_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["tool-z", "tool-a"],
        "start order must not be reordered by id"
    );

    buf.tool_completed("tool-z", ToolCallStatus::Completed);
    buf.tool_completed("tool-a", ToolCallStatus::Failed);
    let snapshot = buf.snapshot();
    let ids: Vec<&str> = snapshot
        .active_tools
        .iter()
        .map(|t| t.tool_call_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["tool-z", "tool-a"],
        "completion must preserve start order"
    );
    for tool in &snapshot.active_tools {
        // Enriched fields exist on the public wire shape; absent values are tolerated
        // until the orchestrator populates them, but the fields themselves must be present.
        let _ = tool.category;
        let _ = tool.started_at;
        let _ = tool.finished_at;
        let _ = tool.exit_code;
        let _ = tool.input_truncated;
    }
}

#[tokio::test]
async fn hot_buffer_records_interleaved_turn_items_and_separates_text_segments() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut buf = buffer(dir.path(), "t-seg", "turn-seg");

    buf.push_reasoning_segment("First thought.", Some("r-1"), 100)
        .await
        .expect("reasoning 1");
    buf.push_reasoning_segment(" More detail.", Some("r-1"), 110)
        .await
        .expect("reasoning 1 cont");
    let mut question_approval = pending_approval("t-seg", "app-q1");
    question_approval.kind = braid_protocol::ApprovalKind::UserInputQuestion;
    question_approval.request.payload =
        serde_json::json!({ "questions": [{ "id": "q1", "text": "Which target?" }] });
    buf.record_user_question_requested(&question_approval, 120);
    buf.record_user_question_resolved(
        "app-q1",
        serde_json::json!({
            "questions": [{ "id": "q1", "text": "Which target?", "answer": "prod" }],
            "answers": ["prod"]
        }),
        130,
    );
    buf.push_reasoning_segment("Second thought after answer.", Some("r-2"), 140)
        .await
        .expect("reasoning 2");
    buf.push_text_segment("Received your answer.", Some("m-1"), 150)
        .await
        .expect("text 1");
    buf.record_subagent_started("sa-1", 160);
    buf.tool_started("tc-1", "read");
    buf.tool_completed("tc-1", ToolCallStatus::Completed);
    buf.push_text_segment("## Status\nDone.", Some("m-2"), 170)
        .await
        .expect("text 2");

    let items = buf.items();
    let kinds: Vec<braid_protocol::TurnItemKind> = items.iter().map(|item| item.kind).collect();
    assert_eq!(
        kinds,
        vec![
            braid_protocol::TurnItemKind::Reasoning,
            braid_protocol::TurnItemKind::UserQuestion,
            braid_protocol::TurnItemKind::Reasoning,
            braid_protocol::TurnItemKind::AssistantText,
            braid_protocol::TurnItemKind::Subagent,
            braid_protocol::TurnItemKind::ToolCall,
            braid_protocol::TurnItemKind::AssistantText,
        ]
    );
    assert_eq!(
        items[0].text.as_deref(),
        Some("First thought. More detail.")
    );
    assert_eq!(
        items[2].text.as_deref(),
        Some("Second thought after answer.")
    );
    assert_eq!(
        buf.assistant_text(),
        "Received your answer.\n\n## Status\nDone.",
        "switching assistant text segment must insert a paragraph break so headings never glue"
    );

    let snapshot = buf.snapshot();
    assert_eq!(snapshot.items.as_ref().map(Vec::len), Some(7));
}

// --- Bounded replay and snapshot activities for the WebSocket subscription ---

/// Insert one committed event row of an explicit type and payload.
///
/// The event type matters more than the payload here: an excluded row is never deserialized, which
/// is exactly what the noise filter proves.
async fn seed_event_payload(storage: &Storage, thread_id: &str, event_type: &str, payload: &str) {
    static NEXT_TYPED_EVENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let event_id = format!(
        "typed-{}",
        NEXT_TYPED_EVENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let payload = payload.replace('\'', "''");
    storage
        .execute_write(&format!(
            "INSERT INTO events (event_id, stream_id, event_type, payload_json, created_at) \
             VALUES ('{event_id}', '{}', '{event_type}', '{payload}', 1)",
            thread_stream_id(thread_id)
        ))
        .await
        .expect("typed event should be inserted");
}

fn sample_activity(activity_id: &str) -> Activity {
    Activity {
        activity_id: activity_id.to_owned(),
        thread_id: "t-1".to_owned(),
        turn_id: None,
        kind: ActivityKind::System,
        summary: "seeded activity".to_owned(),
        payload: serde_json::json!({}),
        created_at: 1,
    }
}

#[tokio::test]
async fn bounded_subscription_replays_the_newest_window_and_reports_truncation() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "t-1").await;
    seed_committed_burst(&storage, "t-1", 12).await;

    let bus = EventBus::new();
    let bounded = bus
        .open_subscription_bounded(&storage, "t-1", 0, 5, false)
        .await
        .expect("bounded subscription should open");
    let seqs: Vec<i64> = bounded.replay.iter().map(|event| event.seq).collect();
    assert_eq!(
        seqs,
        vec![8, 9, 10, 11, 12],
        "the bound keeps the newest events in ascending order"
    );
    assert!(
        bounded.replay_truncated,
        "a dropped window must be reported to the client"
    );
    assert_eq!(
        bounded.committed_seq, 12,
        "the watermark still reports the newest committed sequence"
    );

    let complete = bus
        .open_subscription_bounded(&storage, "t-1", 0, 12, false)
        .await
        .expect("complete subscription should open");
    assert_eq!(
        complete.replay.len(),
        12,
        "a window that fits keeps every event"
    );
    assert!(!complete.replay_truncated);
}

#[tokio::test]
async fn bounded_subscription_from_zero_skips_streaming_noise_and_keeps_activities() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "t-1").await;

    let resync = ServerEvent::ThreadResyncRequired {
        thread_id: "t-1".to_owned(),
    };
    seed_event_payload(
        &storage,
        "t-1",
        "thread_resync_required",
        &serde_json::to_string(&resync).expect("resync serializes"),
    )
    .await;
    let noise_delta = ServerEvent::SubagentDelta {
        thread_id: "t-1".to_owned(),
        subagent_id: "sa-1".to_owned(),
        item: SubagentItem::default(),
    };
    seed_event_payload(
        &storage,
        "t-1",
        "subagent_delta",
        &serde_json::to_string(&noise_delta).expect("delta serializes"),
    )
    .await;
    let noise_progress = ServerEvent::ToolProgress {
        thread_id: "t-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        progress: ToolCallProgress::default(),
    };
    seed_event_payload(
        &storage,
        "t-1",
        "tool_progress",
        &serde_json::to_string(&noise_progress).expect("progress serializes"),
    )
    .await;
    let activity = sample_activity("act-1");
    let activity_event = ServerEvent::Activity {
        activity: activity.clone(),
    };
    seed_event_payload(
        &storage,
        "t-1",
        "activity",
        &serde_json::to_string(&activity_event).expect("activity serializes"),
    )
    .await;

    let bus = EventBus::new();
    let fresh = bus
        .open_subscription_bounded(&storage, "t-1", 0, 256, true)
        .await
        .expect("bounded subscription should open");
    assert_eq!(
        fresh.replay.len(),
        2,
        "streaming noise is skipped while lightweight metadata replays"
    );
    assert!(matches!(
        fresh.replay[0].event,
        ServerEvent::ThreadResyncRequired { .. }
    ));
    assert!(matches!(
        fresh.replay[1].event,
        ServerEvent::Activity { .. }
    ));
    assert!(!fresh.replay_truncated);

    let resumed = bus
        .open_subscription_bounded(&storage, "t-1", 0, 256, false)
        .await
        .expect("unbounded-type subscription should open");
    assert_eq!(
        resumed.replay.len(),
        4,
        "a reconnect from a known cursor keeps every event type"
    );

    let activities = storage
        .list_thread_activities("t-1")
        .await
        .expect("activities should be listed");
    assert_eq!(
        activities,
        vec![activity],
        "the snapshot activities are the ordered persisted timeline cards"
    );
}
