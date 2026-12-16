//! Hot-path microbenchmarks over the fixed performance fixtures.
//!
//! Run with `scripts/bench/hot-path.sh` or `cargo bench -p braid-core --bench hot_path --locked`.
//! Thresholds live in the benchmark scripts, never in ordinary unit tests.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};

use braid_core::blob_store::BlobStore;
use braid_core::ports::NormalizedAgentEvent;
use braid_core::runtime::hot_buffer::{ActiveTurnBuffer, HotBufferLimits};

mod support;

use support::{
    CONCURRENT_PROVIDER_COUNT, STREAM_DELTA_FIXTURE_COUNT, TOOL_OUTPUT_FIXTURE_BYTES,
    TURN_FIXTURE_COUNT, open_storage, seed_thousand_turn_session, spawn_eight_provider_runtime,
    streaming_code_block_deltas, tool_output_10mb_chunks,
};

fn build_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark tokio runtime")
}

fn stream_buffering(c: &mut Criterion) {
    let runtime = build_runtime();
    let deltas = streaming_code_block_deltas();
    let mut group = c.benchmark_group("hot_path/stream");
    group.sample_size(20);
    group.throughput(Throughput::Elements(STREAM_DELTA_FIXTURE_COUNT as u64));
    group.bench_function("high_frequency_code_block_buffer", |b| {
        b.iter_batched(
            || {
                ActiveTurnBuffer::new(
                    "bench-thread",
                    "bench-turn",
                    0,
                    BlobStore::new(std::path::Path::new("/nonexistent-bench-blobs")),
                    HotBufferLimits::default(),
                )
            },
            |mut buffer| {
                runtime.block_on(async {
                    for event in &deltas {
                        if let NormalizedAgentEvent::TextDelta { text, .. } = event {
                            buffer.push_text(black_box(text)).await.expect("push delta");
                        }
                    }
                    black_box(buffer.approx_bytes());
                });
            },
            BatchSize::SmallInput,
        );
    });
    group.finish();
}

fn tool_output_paths(c: &mut Criterion) {
    let runtime = build_runtime();
    let chunks = tool_output_10mb_chunks();
    let payload = chunks.concat();
    let mut group = c.benchmark_group("hot_path/tool_output");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(TOOL_OUTPUT_FIXTURE_BYTES as u64));
    group.bench_function("blob_store_put_10mb_chunks", |b| {
        b.iter_batched(
            || tempfile::tempdir().expect("temp dir"),
            |dir| {
                let store = BlobStore::new(dir.path());
                runtime.block_on(async {
                    for chunk in &chunks {
                        black_box(store.put(chunk.as_bytes()).await.expect("put chunk"));
                    }
                });
            },
            BatchSize::SmallInput,
        );
    });
    group.bench_function("buffer_tool_output_10mb_single_chunk", |b| {
        b.iter_batched(
            || {
                let dir = tempfile::tempdir().expect("temp dir");
                let mut buffer = ActiveTurnBuffer::new(
                    "bench-thread",
                    "bench-turn",
                    0,
                    BlobStore::new(dir.path()),
                    HotBufferLimits::default(),
                );
                buffer.tool_started_with_input(
                    "bench-tool",
                    "Bash",
                    &serde_json::json!({"command": "bench"}),
                    0,
                );
                (buffer, dir)
            },
            |(mut buffer, _dir)| {
                runtime.block_on(async {
                    let event = buffer
                        .push_tool_output("bench-tool", black_box(&payload))
                        .await
                        .expect("push tool output");
                    black_box(event);
                });
            },
            BatchSize::SmallInput,
        );
    });
    group.finish();
}

fn session_fixture_load(c: &mut Criterion) {
    let runtime = build_runtime();
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = runtime
        .block_on(open_storage(dir.path()))
        .expect("open fixture storage");
    let session = runtime
        .block_on(seed_thousand_turn_session(&storage))
        .expect("seed 1000 turns");
    assert_eq!(
        runtime
            .block_on(storage.list_turns(&session.thread_id))
            .expect("list fixture turns")
            .len(),
        TURN_FIXTURE_COUNT
    );
    let mut group = c.benchmark_group("hot_path/session");
    group.sample_size(20);
    group.bench_function("list_turns_1000_turn_session", |b| {
        b.iter(|| {
            let turns = runtime
                .block_on(storage.list_turns(&session.thread_id))
                .expect("list turns");
            black_box(turns.len());
        });
    });
    group.finish();
    black_box((&session.project_id, &session.workspace_id));
}

fn concurrent_providers(c: &mut Criterion) {
    let runtime = build_runtime();
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = runtime
        .block_on(open_storage(dir.path()))
        .expect("open fixture storage");
    let fixture = runtime
        .block_on(spawn_eight_provider_runtime(storage))
        .expect("eight provider fixture");
    assert_eq!(fixture.thread_ids.len(), CONCURRENT_PROVIDER_COUNT);
    let mut group = c.benchmark_group("hot_path/providers");
    group.sample_size(10);
    group.bench_function("eight_concurrent_fake_providers_round", |b| {
        b.iter(|| {
            runtime
                .block_on(fixture.run_round())
                .expect("benchmark provider round");
        });
    });
    group.finish();
    black_box(fixture.project_id.len());
    runtime.block_on(fixture.handle.shutdown());
}

criterion_group!(
    benches,
    stream_buffering,
    tool_output_paths,
    session_fixture_load,
    concurrent_providers
);
criterion_main!(benches);
