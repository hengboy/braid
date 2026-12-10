//! Temporary performance probe. Measures the redaction policy, tool classification and the
//! streaming turn buffer so an optimisation can be justified by data instead of intuition.

use std::hint::black_box;
use std::time::Instant;

use braid_core::blob_store::BlobStore;
use braid_core::redaction::redact;
use braid_core::runtime::hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
use braid_core::runtime::tool_activity::classify;
use serde_json::json;

fn bench(name: &str, iterations: u64, mut body: impl FnMut()) {
    // Warm up so allocator growth does not dominate the first batch.
    for _ in 0..2 {
        body();
    }
    let start = Instant::now();
    for _ in 0..iterations {
        body();
    }
    let elapsed = start.elapsed();
    let per_iter = elapsed.as_secs_f64() / iterations as f64;
    println!(
        "{name:<48} {:>10.3} ms total  {:>12.1} ns/iter  {:>12.0} iter/s",
        elapsed.as_secs_f64() * 1e3,
        per_iter * 1e9,
        1.0 / per_iter
    );
}

fn main() {
    let ordinary = "2026-12-10T12:00:00.123456Z  INFO braid_server::ws_rpc: turn started thread_id=0193b7c1-7c2f-7d3e-8a44-0123456789ab turn_id=0193b7c1-7c2f-7d3e-8a44-0123456789ac\n";
    let labelled = "request Authorization: Bearer QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5 cookie braid_session=session-value-123 host=127.0.0.1:8787\n";
    let url_line = "dial ws://user:s3cret-password@example.com:8787/ws/rpc?token=QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5&mode=push\n";
    let mixed = format!("{ordinary}{labelled}{url_line}");

    bench("redact: ordinary log line", 200_000, || {
        black_box(redact(black_box(ordinary)));
    });
    bench("redact: labelled credential line", 200_000, || {
        black_box(redact(black_box(labelled)));
    });
    bench("redact: url credential line", 200_000, || {
        black_box(redact(black_box(url_line)));
    });
    bench("redact: 3-line mixed block", 100_000, || {
        black_box(redact(black_box(&mixed)));
    });

    let command = json!({"command": "cargo test --locked -p braid-core", "timeout": 120000});
    let edit = json!({
        "path": "/Users/operator/projects/braid/crates/braid-core/src/runtime/hot_buffer.rs",
        "old_string": "fn main() {}",
        "new_string": "fn main() { println!(\"hi\"); }"
    });
    bench("classify: command input", 200_000, || {
        black_box(classify(black_box("Bash"), black_box(&command)));
    });
    bench("classify: edit input", 200_000, || {
        black_box(classify(black_box("edit_file"), black_box(&edit)));
    });

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let dir = std::env::temp_dir().join(format!("braid-perf-probe-{}", std::process::id()));
    let blob_store = BlobStore::new(&dir);
    let mut buffer =
        ActiveTurnBuffer::new("thread", "turn", 0, blob_store, HotBufferLimits::default());
    for index in 0..20 {
        buffer.tool_started_with_input(
            &format!("tool-{index}"),
            "edit_file",
            &json!({"path": format!("/repo/src/file-{index}.rs"), "diff": "x".repeat(2048)}),
            0,
        );
    }
    let start = Instant::now();
    let deltas = 20_000u64;
    for _ in 0..deltas {
        runtime
            .block_on(buffer.push_text("streaming token "))
            .expect("push text");
    }
    let elapsed = start.elapsed();
    let per_iter = elapsed.as_secs_f64() / deltas as f64;
    println!(
        "{:<48} {:>10.3} ms total  {:>12.1} ns/iter  {:>12.0} iter/s",
        "buffer: 20 tools, 20k text deltas",
        elapsed.as_secs_f64() * 1e3,
        per_iter * 1e9,
        1.0 / per_iter
    );

    let _ = std::fs::remove_dir_all(&dir);

    // Overflow path: once a stream has spilled, every later delta trims back to the window and
    // rewrites the whole overflow blob. Measure the cost per delta after the first spill.
    let dir = std::env::temp_dir().join(format!("braid-perf-spill-{}", std::process::id()));
    let limits = HotBufferLimits {
        max_bytes: 64 * 1024,
        tool_blob_threshold: 64 * 1024,
        trailing_window_bytes: 8 * 1024,
        checkpoint_interval_ms: 3_600_000,
    };
    let mut spilled = ActiveTurnBuffer::new("thread", "turn", 0, BlobStore::new(&dir), limits);
    runtime.block_on(async {
        for _ in 0..40 {
            spilled.push_text(&"x".repeat(2048)).await.unwrap();
        }
    });
    let start = Instant::now();
    let deltas = 2_000u64;
    runtime.block_on(async {
        for _ in 0..deltas {
            spilled.push_text("0123456789abcdef").await.unwrap();
        }
    });
    let elapsed = start.elapsed();
    println!(
        "{:<48} {:>10.3} ms total  {:>12.1} ns/iter  (overflow blob bytes: {})",
        "buffer: post-overflow 16-byte delta",
        elapsed.as_secs_f64() * 1e3,
        elapsed.as_secs_f64() * 1e9 / deltas as f64,
        spilled.assistant_text().len()
    );
    let _ = std::fs::remove_dir_all(&dir);

    // Production cap: the same path once a 4 MiB turn has overflowed.
    let dir = std::env::temp_dir().join(format!("braid-perf-spill4m-{}", std::process::id()));
    let mut spilled = ActiveTurnBuffer::new(
        "thread",
        "turn",
        0,
        BlobStore::new(&dir),
        HotBufferLimits::default(),
    );
    runtime.block_on(async {
        for _ in 0..2_100 {
            spilled.push_text(&"x".repeat(2048)).await.unwrap();
        }
    });
    let start = Instant::now();
    let deltas = 50u64;
    runtime.block_on(async {
        for _ in 0..deltas {
            spilled.push_text("0123456789abcdef").await.unwrap();
        }
    });
    let elapsed = start.elapsed();
    println!(
        "{:<48} {:>10.3} ms total  {:>12.1} ns/iter  (overflow blob bytes: {})",
        "buffer: post-4MiB-overflow 16-byte delta",
        elapsed.as_secs_f64() * 1e3,
        elapsed.as_secs_f64() * 1e9 / deltas as f64,
        spilled.assistant_text().len()
    );
    let _ = std::fs::remove_dir_all(&dir);

    // Tool output path: the same chain rewrite runs per streamed chunk once output spills.
    let dir = std::env::temp_dir().join(format!("braid-perf-tool-{}", std::process::id()));
    let mut tool_buffer = ActiveTurnBuffer::new(
        "thread",
        "turn",
        0,
        BlobStore::new(&dir),
        HotBufferLimits::default(),
    );
    tool_buffer.tool_started_with_input("tool", "Bash", &json!({"command": "make"}), 0);
    runtime.block_on(async {
        for _ in 0..300 {
            tool_buffer
                .push_tool_output("tool", &"y".repeat(1024))
                .await
                .unwrap();
        }
    });
    let start = Instant::now();
    let chunks = 500u64;
    runtime.block_on(async {
        for _ in 0..chunks {
            tool_buffer
                .push_tool_output("tool", &"y".repeat(1024))
                .await
                .unwrap();
        }
    });
    let elapsed = start.elapsed();
    println!(
        "{:<48} {:>10.3} ms total  {:>12.1} ns/iter",
        "buffer: post-spill 1KiB tool chunk",
        elapsed.as_secs_f64() * 1e3,
        elapsed.as_secs_f64() * 1e9 / chunks as f64
    );
    let _ = std::fs::remove_dir_all(&dir);

    // Cost of the alternative: many small immutable segment blobs instead of one rewritten chain.
    let dir = std::env::temp_dir().join(format!("braid-perf-seg-{}", std::process::id()));
    let store = BlobStore::new(&dir);
    for (label, payload_len, iterations) in
        [("16 B", 16usize, 2_000u64), ("64 KiB", 64 * 1024, 200)]
    {
        let start = Instant::now();
        runtime.block_on(async {
            for index in 0..iterations {
                let mut payload = format!("{index:016x}").into_bytes();
                payload.resize(payload_len, b'z');
                store.put(&payload).await.unwrap();
            }
        });
        let elapsed = start.elapsed();
        println!(
            "{:<48} {:>10.3} ms total  {:>12.1} us/iter",
            format!("blob put: unique {label} segment"),
            elapsed.as_secs_f64() * 1e3,
            elapsed.as_secs_f64() * 1e6 / iterations as f64
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
