# Braid soak & chaos harness (WP-8)

Self-contained release gate for long-running stability, fault injection and rollback rehearsal.
Both scripts use only `bash`, `node` (>= 22 with global `WebSocket`), `curl`, `ps` and — for DB
inspection scenarios — `sqlite3`; they never touch the real `~/.braid` data directory unless you
explicitly point them at an existing host.

- [`soak.sh`](./soak.sh) — bounded or 8 h soak with thread switching, renames, Review diff reads,
  optional provider streaming, RSS / JS heap / DB / staging sampling and optional metrics capture.
- [`chaos.sh`](./chaos.sh) — four bounded fault-injection scenarios against the real `braid`
  binary, an isolated temp `HOME` and a dependency-free fake `codex app-server` on an isolated
  `PATH`.

Full pass criteria, metrics to watch and the rollback rehearsal procedure live in
[`docs/perf-hardening-soak.md`](../../docs/perf-hardening-soak.md).

## Prerequisites

```bash
# Build the headless host binary the scripts drive.
cargo build -p braid-cli --locked
# Optional: build the web client so the host can serve --web-dist dist.
pnpm build
```

`soak.sh` looks for `target/release/braid`, `target/debug/braid`, then `braid` on `PATH`; override
with `BRAID_BIN=/path/to/braid`. If none is available it exits with a clear message. `chaos.sh`
requires the binary too; `sqlite3` is required for scenarios 1 and 3 (they record `SKIP` and continue
when it is missing). Real provider streaming in `soak.sh` requires a logged-in provider CLI on
`PATH` (for example `codex`); without one the script still runs the control-plane workload and
reports `provider_available=false`.

## Quick run (short default)

```bash
# 60-second soak, isolated temp data dir, ~20 threads, 4 streaming slots if a provider is ready.
scripts/soak/soak.sh

# Run all four bounded chaos scenarios (default 25 cancel/restart rounds).
scripts/soak/chaos.sh

# Run only scenarios 2 and 4, keep temp data for inspection.
CHAOS_SCENARIOS=2,4 CHAOS_KEEP_DATA=1 scripts/soak/chaos.sh
```

## 8 h release soak

```bash
SOAK_DURATION=28800 \
SOAK_THREADS=200 \
SOAK_CONCURRENCY=8 \
SOAK_SAMPLE_INTERVAL=30 \
SOAK_METRICS_PATH=/api/diagnostics \
SOAK_METRICS_INTERVAL_SECS=60 \
SOAK_OUTPUT_DIR="$PWD/soak-results/release-$(date +%Y%m%d-%H%M%S)" \
SOAK_ENFORCE=1 \
scripts/soak/soak.sh
```

Environment knobs:

| Variable | Default | Meaning |
| --- | --- | --- |
| `SOAK_DURATION` | `60` | Workload duration in seconds (`28800` for 8 h). |
| `SOAK_SAMPLE_INTERVAL` | `5` | Seconds between resource samples. |
| `SOAK_THREADS` | `20` | Threads created for switching/rename load (`200` for 8 h). |
| `SOAK_CONCURRENCY` | `4` | Concurrent provider streaming slots (`8` for 8 h). |
| `SOAK_TICK_MS` | `250` | Thread-switch loop tick in milliseconds. |
| `SOAK_REVIEW_INTERVAL_MS` | `1000` | Review diff read cadence; keep at or above 1/s (server rate limit is 2/s refill). |
| `SOAK_RENAME_INTERVAL_MS` | `1000` | Commit-plane rename cadence. |
| `SOAK_PROVIDER` / `SOAK_MODEL` | auto | Override the provider/model chosen from the host descriptor. |
| `SOAK_PERMISSION_MODE` | `full_access` | Permission mode for soak threads (so tool commands run without approvals). |
| `SOAK_PROMPT` | shell-output prompt | Prompt for each streaming turn (default asks the agent to run a ~20k line command). |
| `SOAK_LARGE_OUTPUT_PROMPT` / `SOAK_LARGE_OUTPUT_INTERVAL_SECS` | large-output prompt / `600` | Every N seconds a worker sends the large-output prompt (50 MB tool output scenario). |
| `SOAK_REPO_PATH` | temp Git repo when starting a host | Repository registered for Review/diff reads when attaching to an existing host. |
| `SOAK_OUTPUT_DIR` | `./soak-results/<timestamp>` | Artifact directory (`samples.csv`, `metrics.csv`, `workload-summary.json`, `report.json`, logs). |
| `SOAK_KEEP_DATA` | `0` | Keep the isolated temp `HOME` after the run. |
| `SOAK_JS_HEAP_FILE` | unset | File containing the latest UI JS heap MB value (written by a browser trace probe). |
| `SOAK_METRICS_PATH` / `SOAK_METRICS_URL` | unset | Optional metrics endpoint; `/api/diagnostics` exposes the WP-0 runtime block. |
| `SOAK_METRICS_INTERVAL_SECS` | `60` | Minimum interval between metrics captures. |
| `SOAK_METRICS_RAW` | `0` | Save each raw metrics JSON snapshot alongside `metrics.csv`. |
| `SOAK_WARMUP_SECONDS` | `min(10, duration/5)` | Samples before this elapsed time are ignored when picking the RSS baseline. |
| `SOAK_RSS_GROWTH_LIMIT` | `1.5` | Steady-state RSS growth limit enforced only when `SOAK_ENFORCE=1`. |
| `SOAK_ENFORCE` | `0` | Exit non-zero when RSS growth or staging/`.tmp-*` residue violates the pass thresholds. |
| `BRAID_URL` + `BRAID_AUTH_TOKEN` | unset | Attach to an already-running host instead of starting one. Optional `BRAID_DATA_DIR`, `BRAID_HOST_PID` enable DB/staging/RSS sampling. |

`SOAK_JS_HEAP_FILE` is the hook for UI heap sampling: run the browser benchmark/trace probe in
parallel and have it write the current JS heap in MB to that file; each sample reads the first
numeric token. Without a browser probe the column is written as `na` (headless hosts have no JS
heap).

## Chaos scenarios

| # | Scenario | What it injects | Harness artifacts |
| --- | --- | --- | --- |
| 1 | `kill -9` during streaming + restart reconcile | Streams tool deltas, queues a second turn, kills the host with `SIGKILL`, restarts on the same temp data dir. | SQLite `integrity_check`, unfinished turn reconciled/resumed or terminal, queued turn preserved, no `.staging`/`.tmp-*` residue, provider child exits. |
| 2 | `SIGSTOP` adapter watchdog timeout | Fake `codex app-server` emits one delta then stalls; harness sends `SIGSTOP`; host configured with 2 s watchdog budgets. | Turn fails with `streaming_timeout` (or stage timeout) within `CHAOS_WATCHDOG_BOUND`, host stays healthy, adapter process gone. |
| 3 | WS / maintenance `replay_truncated` snapshot alignment | 300 renames exceed the 256-event replay window, then events are aged and pruned by maintenance (`min_retained_seq` advances); client reconnects with the stale cursor. | `replay_truncated=true`, snapshot thread title is authoritative latest, turns array present, `committed_seq` does not regress, replay frames <= 256. |
| 4 | Concurrent cancel/start + shutdown race | `CHAOS_ITERATIONS` rounds of concurrent `turn_cancel` + `message.submit(restart_active)`; then one active turn + `SIGTERM`. | No active/queued turns left after drain, cancelled turns stay cancelled, no hot-snapshot resurrection, host exits within `CHAOS_SHUTDOWN_TIMEOUT`, no provider children leaked, DB integrity ok. |

Knobs: `CHAOS_SCENARIOS` (comma list, default `1,2,3,4`), `CHAOS_ITERATIONS` (default `25`, use
`100` for release), `CHAOS_SHUTDOWN_TIMEOUT` (default `15` s), `CHAOS_WATCHDOG_BOUND` (default
`15` s), `S3_RENAMES` (default `300`), `CHAOS_KEEP_DATA=1`, `CHAOS_DIR` (results directory, prints
`PASS`/`FAIL`/`SKIP` lines and writes `results.tsv`). Exit code is non-zero if any check fails.

Each scenario runs in its own temp `HOME`/data dir under `$TMPDIR` and cleans up its host, driver
and fake provider processes on exit. A missing built `braid` binary fails immediately with the
build command; a missing `sqlite3` skips only scenarios 1 and 3 with a clear message.
