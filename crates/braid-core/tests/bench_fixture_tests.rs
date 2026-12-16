//! Regression coverage for the fixed benchmark fixtures.

use braid_core::ports::NormalizedAgentEvent;

#[path = "../benches/support/mod.rs"]
mod support;

use support::{
    CONCURRENT_PROVIDER_COUNT, STREAM_DELTA_FIXTURE_COUNT, TOOL_OUTPUT_CHUNK_BYTES,
    TOOL_OUTPUT_FIXTURE_BYTES, TURN_FIXTURE_COUNT, open_storage, seed_thousand_turn_session,
    spawn_eight_provider_runtime, streaming_code_block_deltas, tool_output_10mb_chunks,
};

#[tokio::test]
async fn thousand_turn_fixture_seeds_full_session() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await.expect("open storage");
    let session = seed_thousand_turn_session(&storage)
        .await
        .expect("seed session");
    let turns = storage
        .list_turns(&session.thread_id)
        .await
        .expect("list fixture turns");
    assert_eq!(turns.len(), TURN_FIXTURE_COUNT);
    assert!(
        storage
            .get_thread(&session.thread_id)
            .await
            .expect("read fixture thread")
            .is_some()
    );
    assert!(!session.project_id.is_empty());
    assert!(!session.workspace_id.is_empty());
}

#[test]
fn tool_output_fixture_is_exactly_10mb() {
    let chunks = tool_output_10mb_chunks();
    assert_eq!(
        chunks.iter().map(String::len).sum::<usize>(),
        TOOL_OUTPUT_FIXTURE_BYTES
    );
    assert!(
        chunks
            .iter()
            .all(|chunk| chunk.len() <= TOOL_OUTPUT_CHUNK_BYTES)
    );
    assert!(
        chunks
            .iter()
            .all(|chunk| std::str::from_utf8(chunk.as_bytes()).is_ok())
    );
}

#[test]
fn streaming_fixture_emits_high_frequency_code_block_deltas() {
    let events = streaming_code_block_deltas();
    assert_eq!(events.len(), STREAM_DELTA_FIXTURE_COUNT);
    assert!(events.iter().all(|event| matches!(
        event,
        NormalizedAgentEvent::TextDelta {
            segment_id: Some(segment),
            ..
        } if segment == "bench-code-block"
    )));
}

#[tokio::test]
async fn eight_provider_fixture_runs_all_threads() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await.expect("open storage");
    let fixture = spawn_eight_provider_runtime(storage)
        .await
        .expect("spawn eight provider fixture");
    assert_eq!(fixture.thread_ids.len(), CONCURRENT_PROVIDER_COUNT);
    assert!(!fixture.project_id.is_empty());
    fixture.run_round().await.expect("run fixture round");
    for thread_id in &fixture.thread_ids {
        assert_eq!(
            fixture
                .storage
                .count_completed_turns(thread_id)
                .await
                .expect("completed turns"),
            1
        );
    }
    fixture.handle.shutdown().await;
}
