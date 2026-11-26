//! Behavior coverage for bounded hot buffers and gap-free thread subscriptions.

use std::path::Path;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::runtime::event_bus::{thread_stream_id, EventBus};
use braid_core::runtime::hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{ServerEvent, ToolCallStatus, WorkspaceKind};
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
    let digest = progress.blob_sha256.expect("large output must spill to a blob");
    let preview = progress.output_preview.expect("spilled output keeps a preview");
    assert!(preview.len() < 20 * KIB, "preview must stay under 20 KiB");

    let stored = store.get(&digest).await.expect("blob should be retrievable");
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
    let digest = tool.blob_sha256.as_ref().expect("final tool must have a blob hash");
    assert!(
        tool.output_preview.as_ref().is_some_and(|p| p.len() <= 64 * KIB),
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
    let spilled = store.get(digest).await.expect("overflow blob should be readable");
    assert!(spilled.len() >= 4 * MIB, "spilled text must cover the overflow");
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
        Some(ServerEvent::Checkpoint { thread_id, turn_id, .. }) => {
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

    let snapshot = bus.hot_snapshot("t-1").expect("snapshot should be available");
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
        event: ServerEvent::ThreadResyncRequired { thread_id: "t-1".into() },
    };
    let transient = EventEnvelope {
        seq: 0,
        stream_id: thread_stream_id("t-1"),
        event: ServerEvent::TextDelta {
            thread_id: "t-1".into(),
            turn_id: "turn-1".into(),
            delta_seq: 1,
            text: "dup".into(),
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
    assert_eq!(replayed, vec![1, 2], "replay fills (last_seq, committed_seq]");
    assert!(subscription.hot.is_some());
    assert!(subscription.approvals.is_empty());

    assert!(!subscription.should_deliver(&duplicate), "committed frame is deduped");
    assert!(!subscription.should_deliver(&transient), "hot delta is deduped");
    let newer_committed = EventEnvelope { seq: 3, ..duplicate.clone() };
    assert!(subscription.should_deliver(&newer_committed));
    let newer_delta = EventEnvelope {
        seq: 0,
        event: ServerEvent::TextDelta {
            thread_id: "t-1".into(),
            turn_id: "turn-1".into(),
            delta_seq: 2,
            text: "next".into(),
        },
        ..transient.clone()
    };
    assert!(subscription.should_deliver(&newer_delta));

    assert_eq!(rx.try_recv().expect("first live frame"), duplicate);
    assert_eq!(rx.try_recv().expect("second live frame"), transient);
    assert!(rx.try_recv().is_err(), "only two live frames were broadcast");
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
            event: ServerEvent::ThreadResyncRequired { thread_id: "t-1".into() },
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

    assert_eq!(hashes[0], hashes[1], "identical content must share one digest");
    let digest = &hashes[0];
    assert_eq!(digest.len(), 64, "digest must be 64 hex characters");
    assert!(
        digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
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
        ServerEvent::Checkpoint { progress_summary, .. } => {
            let summary = progress_summary.expect("progress summary must be present");
            assert!(!summary.trim().is_empty(), "progress summary must be non-empty");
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
            let preview = progress.output_preview.expect("spilled output keeps a preview");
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
    let spilled = store.get(&digest).await.expect("overflow blob should be readable");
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
    buf.push_reasoning("thought").await.expect("push should succeed");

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
        format!("{}{}", String::from_utf8(spilled).expect("utf8"), buf.assistant_text()),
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
