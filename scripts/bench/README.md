# Braid performance baselines (WP-0)

This directory holds the repeatable baseline and regression scripts used by the workbench
performance plan. Thresholds belong here, not in ordinary unit tests.

## Runtime metrics

`braid-core` exposes a zero-dependency `RuntimeMetrics` module (`crates/braid-core/src/metrics.rs`)
with atomic counters and fixed-bucket latency histograms. The process-wide instance is recorded by
the runtime, blob store, provider process handler and WebSocket transport, and is reported in two
places:

- `GET /api/diagnostics` → `runtime` (`DiagnosticsRuntimeSummary`) carries:

  | Field | Meaning |
  | --- | --- |
  | `actor_command_wait_p50_ms` / `p95_ms` / `p99_ms` | Time a client command waited in the serial actor queue |
  | `actor_queue_depth` | Commands currently waiting in the actor queue |
  | `delta_sql_queries` | SQLite turn reads executed on the high-frequency streaming delta path (target: 0 after WP-1a) |
  | `persist_tx_count` | Write transactions opened by the host core |
  | `blob_bytes_written` | Bytes actually written to the content-addressed blob store |
  | `blob_write_amplification` | `blob_bytes_written` divided by logical payload bytes |
  | `provider_processes` | Live provider subprocesses (gauge) |
  | `subscribe_p50_ms` / `p95_ms` / `p99_ms` | Thread subscription snapshot read latency |
  | `ws_frames_out` | WebSocket frames written to clients |
  | `delta_frames_merged` | Delta frames collapsed by server-side consecutive-delta merging |

- Every 60 seconds the runtime emits one structured `tracing::info!` line named
  `runtime metrics summary` with the same fields.

All metric recording is additive and never changes command results or wire semantics; the new
diagnostics fields are serialized with `serde(default)` so older clients keep decoding.

## Fixed fixtures

The benchmark fixtures live in `crates/braid-core/benches/support/mod.rs` and are covered by
`crates/braid-core/tests/bench_fixture_tests.rs`:

- `seed_thousand_turn_session`: one project/workspace/thread with 1,000 completed turns;
- `spawn_eight_provider_runtime`: eight `MockProvider` adapters with eight threads and a concurrent
  round driver;
- `tool_output_10mb_chunks`: an exact 10 MiB tool output split into 64 KiB chunks;
- `streaming_code_block_deltas`: 2,000 high-frequency code-block text deltas.

## Hot-path benchmarks

`crates/braid-core/benches/hot_path.rs` uses Criterion (declared once in the workspace
`[workspace.dependencies]`) over the fixtures above.

```sh
# Full run (compiles with --locked and writes Criterion reports under target/criterion).
scripts/bench/hot-path.sh

# Compile-only gate.
scripts/bench/hot-path.sh --no-run

# One execution per benchmark for a quick smoke check.
scripts/bench/hot-path.sh --quick

# Compare against a named baseline after an optimisation.
cargo bench -p braid-core --bench hot_path --locked -- --save-baseline before
cargo bench -p braid-core --bench hot_path --locked -- --baseline before
```

Record the before/after numbers and the `api_diagnostics` runtime counters in the work package
report; do not put timing thresholds into unit tests because they are sensitive to machine load.

## UI trace benchmark

`scripts/bench/ui-trace.mjs` drives a Chrome instance via `playwright-core`, records a Playwright
trace and asserts the client-perceived SLOs while a streaming session is active:

- long tasks over 50 ms (default assertion: none);
- dropped-frame rate from `requestAnimationFrame` intervals (default assertion: < 3% above 16.7 ms);
- thread-switch first-screen wall time (default assertion: < 100 ms);
- JS heap growth over the run (default assertion: < 64 MiB).

```sh
# Pair a fresh host through the UI and observe for 10 seconds.
node scripts/bench/ui-trace.mjs \
  --url http://127.0.0.1:8787 \
  --pairing-code <code printed by braid serve --pair> \
  --duration-seconds 10

# Or use an existing device token as the braid_session cookie.
node scripts/bench/ui-trace.mjs --url http://127.0.0.1:8787 --token <device-token>

# Optional outputs (defaults to a temporary directory):
node scripts/bench/ui-trace.mjs --url ... --output-dir /tmp/braid-ui-trace
```

The script prints a JSON summary, writes `<output-dir>/trace.zip` plus
`<output-dir>/ui-trace-summary.json`, and exits non-zero when any threshold is exceeded. Start a
long streaming turn (high-frequency code-block fixture) before running it so the observation window
actually exercises the renderer. Pass `--chrome <path>` or `BRAID_CHROME_PATH` when Chrome or
Chromium is not in a default location.
