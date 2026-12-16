#!/usr/bin/env bash
# Braid soak harness (WP-8).
#
# Starts an isolated headless host from the locally built `braid` binary (or attaches to an
# existing host with SOAK/BRAID_URL), drives thread switching, renames, Review diff reads and
# provider streaming, and samples RSS / JS heap / database size / staging residue over time.
# See scripts/soak/README.md and docs/perf-hardening-soak.md for the full contract.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

log() { printf '[soak %s] %s\n' "$(date +%H:%M:%S)" "$*" >&2; }
die() { printf 'soak.sh: %s\n' "$*" >&2; exit 2; }

# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------
SOAK_DURATION="${SOAK_DURATION:-60}"
SOAK_SAMPLE_INTERVAL="${SOAK_SAMPLE_INTERVAL:-5}"
SOAK_THREADS="${SOAK_THREADS:-20}"
SOAK_CONCURRENCY="${SOAK_CONCURRENCY:-4}"
SOAK_TICK_MS="${SOAK_TICK_MS:-250}"
SOAK_REVIEW_INTERVAL_MS="${SOAK_REVIEW_INTERVAL_MS:-1000}"
SOAK_RENAME_INTERVAL_MS="${SOAK_RENAME_INTERVAL_MS:-1000}"
SOAK_PROVIDER="${SOAK_PROVIDER:-}"
SOAK_MODEL="${SOAK_MODEL:-}"
SOAK_PERMISSION_MODE="${SOAK_PERMISSION_MODE:-full_access}"
SOAK_PROMPT="${SOAK_PROMPT:-Run the shell command \`bash -c 'seq 1 20000 | sed \"s/^/braid-soak-tool-output /\"'\` and then reply with the number of lines printed. Do not skip the command and do not ask for confirmation.}"
SOAK_LARGE_OUTPUT_PROMPT="${SOAK_LARGE_OUTPUT_PROMPT:-Run the shell command \`bash -c 'yes braid-soak-large-tool-output | head -n 2000000'\` and then reply with the exit code. Do not skip the command and do not ask for confirmation.}"
SOAK_LARGE_OUTPUT_INTERVAL_SECS="${SOAK_LARGE_OUTPUT_INTERVAL_SECS:-600}"
SOAK_REPO_PATH="${SOAK_REPO_PATH:-}"
SOAK_OUTPUT_DIR="${SOAK_OUTPUT_DIR:-$PWD/soak-results/$(date +%Y%m%d-%H%M%S)}"
SOAK_KEEP_DATA="${SOAK_KEEP_DATA:-0}"
SOAK_WARMUP_SECONDS="${SOAK_WARMUP_SECONDS:-}"
SOAK_RSS_GROWTH_LIMIT="${SOAK_RSS_GROWTH_LIMIT:-1.5}"
SOAK_ENFORCE="${SOAK_ENFORCE:-0}"
SOAK_METRICS_PATH="${SOAK_METRICS_PATH:-}"
SOAK_METRICS_URL="${SOAK_METRICS_URL:-}"
SOAK_METRICS_INTERVAL_SECS="${SOAK_METRICS_INTERVAL_SECS:-60}"
SOAK_METRICS_RAW="${SOAK_METRICS_RAW:-0}"
SOAK_JS_HEAP_FILE="${SOAK_JS_HEAP_FILE:-}"
SOAK_PORT="${SOAK_PORT:-0}"

case "$SOAK_DURATION" in ''|*[!0-9]*) die "SOAK_DURATION must be an integer number of seconds";; esac
case "$SOAK_SAMPLE_INTERVAL" in ''|*[!0-9]*) die "SOAK_SAMPLE_INTERVAL must be an integer number of seconds";; esac
case "$SOAK_THREADS" in ''|*[!0-9]*) die "SOAK_THREADS must be an integer";; esac
case "$SOAK_CONCURRENCY" in ''|*[!0-9]*) die "SOAK_CONCURRENCY must be an integer";; esac
[[ "$SOAK_DURATION" -ge 1 ]] || die "SOAK_DURATION must be at least 1 second"
[[ "$SOAK_SAMPLE_INTERVAL" -ge 1 ]] || die "SOAK_SAMPLE_INTERVAL must be at least 1 second"
[[ "$SOAK_THREADS" -ge 1 ]] || die "SOAK_THREADS must be at least 1"

# ---------------------------------------------------------------------------
# Prerequisites
# ---------------------------------------------------------------------------
command -v node >/dev/null 2>&1 || die "node is required (Node.js >= 22 with global WebSocket)"
node -e 'process.exit(typeof WebSocket === "function" ? 0 : 1)' >/dev/null 2>&1 \
  || die "Node.js >= 22 with global WebSocket is required (found $(node --version 2>/dev/null || echo unknown))"
command -v curl >/dev/null 2>&1 || die "curl is required"
command -v ps >/dev/null 2>&1 || die "ps is required"

# ---------------------------------------------------------------------------
# Temporary state and cleanup
# ---------------------------------------------------------------------------
OUT_DIR="$SOAK_OUTPUT_DIR"
mkdir -p "$OUT_DIR"
SAMPLES_CSV="$OUT_DIR/samples.csv"
METRICS_CSV="$OUT_DIR/metrics.csv"
TMP_ROOT=""
WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/braid-soak-work.XXXXXX")"
STARTED_HOST=0
HOST_PID="${BRAID_HOST_PID:-}"
HOST_URL="${BRAID_URL:-}"
AUTH_TOKEN="${BRAID_AUTH_TOKEN:-}"
DATA_DIR="${BRAID_DATA_DIR:-}"
RUN_REPO_PATH="$SOAK_REPO_PATH"

cleanup() {
  local rc=$?
  if [[ -n "${WORK_PID:-}" ]] && kill -0 "$WORK_PID" 2>/dev/null; then
    kill "$WORK_PID" 2>/dev/null || true
  fi
  if [[ "$STARTED_HOST" == 1 && -n "${HOST_PID:-}" ]] && kill -0 "$HOST_PID" 2>/dev/null; then
    kill -TERM "$HOST_PID" 2>/dev/null || true
    local i
    for ((i = 0; i < 100; i++)); do
      kill -0 "$HOST_PID" 2>/dev/null || break
      sleep 0.1 2>/dev/null || sleep 1
    done
    if kill -0 "$HOST_PID" 2>/dev/null; then
      kill -KILL "$HOST_PID" 2>/dev/null || true
    fi
  fi
  if [[ "$SOAK_KEEP_DATA" != 1 && -n "$TMP_ROOT" && -d "$TMP_ROOT" ]]; then
    rm -rf "$TMP_ROOT"
  fi
  rm -rf "$WORK_DIR"
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# ---------------------------------------------------------------------------
# Host lifecycle
# ---------------------------------------------------------------------------
find_braid_binary() {
  local candidate
  if [[ -n "${BRAID_BIN:-}" ]]; then
    [[ -x "$BRAID_BIN" ]] || die "BRAID_BIN=$BRAID_BIN is not executable"
    printf '%s\n' "$BRAID_BIN"
    return 0
  fi
  for candidate in "$REPO_ROOT/target/release/braid" "$REPO_ROOT/target/debug/braid"; do
    if [[ -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  candidate="$(command -v braid 2>/dev/null || true)"
  if [[ -n "$candidate" && -x "$candidate" ]]; then
    printf '%s\n' "$candidate"
    return 0
  fi
  return 1
}

wait_for_banner() {
  local log_file="$1" target_pid="$2" i banner
  for ((i = 0; i < 200; i++)); do
    if ! kill -0 "$target_pid" 2>/dev/null; then
      log "braid host exited before printing its banner; recent log:"
      tail -n 40 "$log_file" >&2 || true
      return 1
    fi
    banner="$(grep -m1 '^braid listening on http://' "$log_file" 2>/dev/null || true)"
    if [[ -n "$banner" ]]; then
      printf '%s\n' "${banner#braid listening on http://}"
      return 0
    fi
    sleep 0.15
  done
  log "braid host did not print its listening banner within 30s; recent log:"
  tail -n 40 "$log_file" >&2 || true
  return 1
}

wait_for_health() {
  local url="$1" i
  for ((i = 0; i < 100; i++)); do
    if curl -fsS -m 2 "$url/api/health" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.15
  done
  return 1
}

if [[ -n "$HOST_URL" ]]; then
  HOST_URL="${HOST_URL%/}"
  [[ -n "$AUTH_TOKEN" ]] || die "BRAID_URL is set, so BRAID_AUTH_TOKEN must carry the bearer token for that host"
  log "using existing host at $HOST_URL"
  if [[ -z "$DATA_DIR" ]]; then
    log "BRAID_DATA_DIR is unset: database size and .staging sampling will be reported as n/a"
  fi
  if [[ -z "$HOST_PID" ]]; then
    log "BRAID_HOST_PID is unset: RSS sampling will be reported as n/a"
  fi
else
  BRAID_BIN_PATH="$(find_braid_binary || true)"
  if [[ -z "$BRAID_BIN_PATH" ]]; then
    die "no braid host available: set BRAID_URL to attach to a running host, or build the binary with 'cargo build -p braid-cli --locked' (or set BRAID_BIN=/path/to/braid)"
  fi
  TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/braid-soak.XXXXXX")"
  TMP_ROOT="$(cd "$TMP_ROOT" && pwd -P)"
  mkdir -p "$TMP_ROOT/home/.braid" "$TMP_ROOT/home/repo"
  DATA_DIR="$TMP_ROOT/home/.braid"
  AUTH_TOKEN="${AUTH_TOKEN:-soak$(date +%s)$$}"
  case "$AUTH_TOKEN" in
    *[!A-Za-z0-9_-]*) die "BRAID_AUTH_TOKEN must contain only letters, digits, '_' and '-' for the WebSocket auth subprotocol";;
  esac
  cat > "$DATA_DIR/config.toml" <<'TOML'
maintenance_interval_secs = 30
outbox_poll_interval_ms = 1000
TOML

  # A small real Git repository gives the Review/diff loop something to read.
  RUN_REPO_PATH="$TMP_ROOT/home/repo"
  (
    cd "$RUN_REPO_PATH"
    git init -q -b main
    git config user.email "soak@example.invalid"
    git config user.name "Braid Soak"
    printf 'soak baseline file\n' > soak.txt
    git add soak.txt
    git commit -q -m "soak baseline"
  ) 2>/dev/null || log "git repository setup failed; review loop will be disabled"

  HOST_ARGS=(serve --bind "127.0.0.1:${SOAK_PORT}")
  if [[ -f "$REPO_ROOT/dist/index.html" ]]; then
    HOST_ARGS+=(--web-dist "$REPO_ROOT/dist")
    log "serving built web client from $REPO_ROOT/dist"
  fi

  log "starting $BRAID_BIN_PATH with isolated HOME=$TMP_ROOT/home"
  HOME="$TMP_ROOT/home" BRAID_AUTH_TOKEN="$AUTH_TOKEN" "$BRAID_BIN_PATH" "${HOST_ARGS[@]}" \
    >"$OUT_DIR/host.log" 2>&1 &
  HOST_PID=$!
  STARTED_HOST=1
  HOST_URL="http://$(wait_for_banner "$OUT_DIR/host.log" "$HOST_PID")" \
    || die "failed to start the braid host (log: $OUT_DIR/host.log)"
  wait_for_health "$HOST_URL" || die "braid host did not become healthy at $HOST_URL/api/health"
  log "braid host listening at $HOST_URL (pid $HOST_PID, data dir $DATA_DIR)"
fi

[[ -n "$AUTH_TOKEN" ]] || die "an auth token is required (BRAID_AUTH_TOKEN)"
case "$AUTH_TOKEN" in
  *[!A-Za-z0-9_-]*) die "auth token must contain only letters, digits, '_' and '-'";;
esac

# ---------------------------------------------------------------------------
# Workload driver (Node.js WebSocket + HTTP)
# ---------------------------------------------------------------------------
cat > "$WORK_DIR/driver.mjs" <<'NODE'
import fs from "node:fs";
import path from "node:path";

const env = process.env;
const BASE = env.SOAK_URL.replace(/\/$/, "");
const TOKEN = env.SOAK_TOKEN;
const DURATION_SEC = Number(env.SOAK_DURATION || "60");
const THREAD_COUNT = Number(env.SOAK_THREADS || "20");
const CONCURRENCY = Number(env.SOAK_CONCURRENCY || "4");
const TICK_MS = Number(env.SOAK_TICK_MS || "250");
const REVIEW_INTERVAL_MS = Number(env.SOAK_REVIEW_INTERVAL_MS || "1000");
const RENAME_INTERVAL_MS = Number(env.SOAK_RENAME_INTERVAL_MS || "1000");
const PROVIDER_OVERRIDE = env.SOAK_PROVIDER || "";
const MODEL_OVERRIDE = env.SOAK_MODEL || "";
const PERMISSION_MODE = env.SOAK_PERMISSION_MODE || "full_access";
const PROMPT = env.SOAK_PROMPT || "Run a shell command that prints a few thousand lines and reply with the line count.";
const LARGE_PROMPT = env.SOAK_LARGE_OUTPUT_PROMPT || PROMPT;
const LARGE_INTERVAL_MS = Number(env.SOAK_LARGE_OUTPUT_INTERVAL_SECS || "600") * 1000;
const REPO_PATH = env.SOAK_REPO_PATH || "";
const OUTPUT_DIR = env.SOAK_OUTPUT_DIR;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const nowMs = () => Date.now();

function logLine(...args) {
  console.log(`[${new Date().toISOString()}]`, ...args);
}

class Rpc {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.closed = false;
    this.onEvent = null;
    ws.addEventListener("message", (event) => this.#onMessage(event.data));
    ws.addEventListener("close", () => {
      this.closed = true;
      for (const { reject, timer } of this.pending.values()) {
        clearTimeout(timer);
        reject(new Error("websocket closed"));
      }
      this.pending.clear();
    });
    ws.addEventListener("error", () => {
      this.closed = true;
    });
  }

  static connect(url, token) {
    const wsUrl = `${url.replace(/^http/, "ws")}/ws/rpc`;
    return new Promise((resolve, reject) => {
      let ws;
      try {
        ws = new WebSocket(wsUrl, ["braid.v1", `auth.${token}`]);
      } catch (error) {
        reject(error);
        return;
      }
      const rpc = new Rpc(ws);
      const timer = setTimeout(() => {
        rpc.close();
        reject(new Error("websocket connect timeout"));
      }, 10000);
      ws.addEventListener("open", () => {
        clearTimeout(timer);
        resolve(rpc);
      });
      ws.addEventListener("error", () => {
        clearTimeout(timer);
        reject(new Error("websocket connect failed"));
      });
      ws.addEventListener("close", () => {
        clearTimeout(timer);
        reject(new Error("websocket closed during connect"));
      });
    });
  }

  #onMessage(data) {
    let frame;
    try {
      frame = JSON.parse(typeof data === "string" ? data : Buffer.from(data).toString("utf8"));
    } catch {
      return;
    }
    if (frame.id !== undefined && frame.id !== null) {
      const entry = this.pending.get(JSON.stringify(frame.id));
      if (entry) {
        this.pending.delete(JSON.stringify(frame.id));
        clearTimeout(entry.timer);
        if (frame.error) {
          entry.reject(new Error(`${frame.error.message || "rpc error"} (${frame.error.code})`));
        } else {
          entry.resolve(frame.result);
        }
      }
      return;
    }
    if (frame.method === "braid.event" && this.onEvent) {
      try {
        this.onEvent(frame);
      } catch {
        // Event accounting must never break the socket loop.
      }
    }
  }

  request(method, params, timeoutMs = 15000) {
    if (this.closed) return Promise.reject(new Error("websocket is closed"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(JSON.stringify(id));
        reject(new Error(`rpc timeout: ${method}`));
      }, timeoutMs);
      this.pending.set(JSON.stringify(id), { resolve, reject, timer });
      try {
        this.ws.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
      } catch (error) {
        clearTimeout(timer);
        this.pending.delete(JSON.stringify(id));
        reject(error);
      }
    });
  }

  close() {
    try {
      this.ws.close();
    } catch {
      // Already closed.
    }
  }
}

async function http(pathname, options = {}) {
  const { method = "GET", body, timeoutMs = 15000 } = options;
  const headers = { Authorization: `Bearer ${TOKEN}` };
  let payload;
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    payload = JSON.stringify(body);
  }
  const response = await fetch(`${BASE}${pathname}`, {
    method,
    headers,
    body: payload,
    signal: AbortSignal.timeout(timeoutMs),
  });
  const text = await response.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = null;
  }
  return { status: response.status, ok: response.ok, text, json };
}

function percentile(values, p) {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.max(1, Math.ceil((sorted.length * p) / 100));
  return Number(sorted[Math.min(rank - 1, sorted.length - 1)].toFixed(2));
}

const eventCounts = Object.create(null);
const summary = {
  started_at: new Date().toISOString(),
  duration_sec: DURATION_SEC,
  provider: null,
  model: null,
  provider_available: false,
  degraded_reason: null,
  project_id: null,
  review_enabled: false,
  threads_created: 0,
  switches: 0,
  switch_errors: 0,
  switch_latency_ms: { p50: 0, p95: 0, p99: 0, max: 0 },
  renames_ok: 0,
  renames_rejected: 0,
  reviews_ok: 0,
  reviews_rate_limited: 0,
  reviews_error: 0,
  submissions: 0,
  submissions_failed: 0,
  turns_completed: 0,
  turns_failed: 0,
  turns_cancelled: 0,
  auth_required: 0,
  streamed_chunks: 0,
  event_counts: eventCounts,
  errors: [],
};

function recordError(bucket, message) {
  if (bucket.length < 5) bucket.push(String(message));
}

async function main() {
  if (env.SOAK_JS_HEAP_FILE) {
    summary.js_heap_source = env.SOAK_JS_HEAP_FILE;
  }
  const helloParams = { client_name: "braid-soak", protocol_version: 2, min_compatible_protocol: 2 };

  // Ensure the hidden No Project scratch space exists so workspace-less soak threads can be made.
  const noProject = await http("/api/no-project", { method: "POST" });
  if (!noProject.ok) {
    throw new Error(`POST /api/no-project failed: ${noProject.status} ${noProject.text.slice(0, 200)}`);
  }

  let projectId = noProject.json.project_id || "no-project";
  if (REPO_PATH) {
    const created = await http("/api/projects", {
      method: "POST",
      body: { name: `Soak Repo ${Date.now()}`, root_path: REPO_PATH, default_branch: "main" },
    });
    if (created.ok && created.json?.project_id) {
      projectId = created.json.project_id;
      summary.review_enabled = true;
      summary.project_id = projectId;
    } else {
      recordError(summary.errors, `project registration failed: ${created.status} ${created.text.slice(0, 160)}`);
      summary.review_degraded = "review loop disabled: could not register the soak repository";
    }
  } else {
    summary.review_degraded = "review loop disabled: SOAK_REPO_PATH is not set";
  }

  const control = await Rpc.connect(BASE, TOKEN);
  control.onEvent = (frame) => {
    const type = frame.event?.type || "unknown";
    eventCounts[type] = (eventCounts[type] || 0) + 1;
  };
  const hello = await control.request("session.hello", helloParams);
  const providers = hello?.host?.available_providers || [];
  let chosenProvider = PROVIDER_OVERRIDE;
  let chosenModel = MODEL_OVERRIDE;
  if (!chosenProvider) {
    const ready = providers.find((provider) => {
      const status = provider?.health?.status;
      const hasModels = Array.isArray(provider?.models) && provider.models.length > 0;
      return (status === "ready" || status === undefined) && hasModels;
    });
    if (ready) {
      chosenProvider = ready.provider_id;
      if (!chosenModel) {
        const models = ready.models || [];
        const preferred = models.find((model) => model.model_id && !model.model_id.includes("default"));
        chosenModel = preferred?.model_id || models[0]?.model_id || "";
      }
      summary.provider_available = true;
    }
  } else {
    const ready = providers.find((provider) => provider.provider_id === chosenProvider);
    if (!ready) {
      summary.degraded_reason = `requested provider ${chosenProvider} is not advertised by the host`;
    } else {
      summary.provider_available = ready.health?.status === "ready" || ready.health?.status === undefined;
      if (!summary.provider_available) {
        summary.degraded_reason = `provider ${chosenProvider} health is ${ready.health?.status}`;
      }
      if (!chosenModel) {
        const models = ready.models || [];
        chosenModel = models.find((model) => model.model_id && !model.model_id.includes("default"))?.model_id
          || models[0]?.model_id || "";
      }
    }
  }
  if (!chosenProvider) chosenProvider = "codex";
  if (!chosenModel) chosenModel = "gpt-6-luna";
  summary.provider = chosenProvider;
  summary.model = chosenModel;
  if (!summary.provider_available && !summary.degraded_reason) {
    summary.degraded_reason = "no ready provider advertised by the host; control-plane workload only";
  }
  if (summary.review_degraded) {
    summary.degraded_reason = summary.degraded_reason
      ? `${summary.degraded_reason}; ${summary.review_degraded}`
      : summary.review_degraded;
  }
  logLine(`provider=${chosenProvider} model=${chosenModel} ready=${summary.provider_available}`);

  // Create the thread pool through the same control socket.
  const threads = [];
  for (let i = 0; i < THREAD_COUNT; i++) {
    try {
      const response = await control.request("thread.create", {
        project_id: projectId,
        title: `soak-${env.SOAK_RUN_TAG || "run"}-${i}`,
        provider: chosenProvider,
        model: chosenModel,
        reasoning_effort: null,
        permission_mode: PERMISSION_MODE,
        interaction_mode: "normal",
        workspace_mode: "main",
      });
      if (response?.status !== "accepted" || !response?.data?.thread_id) {
        recordError(summary.errors, `thread.create rejected: ${JSON.stringify(response).slice(0, 200)}`);
        break;
      }
      threads.push({
        id: response.data.thread_id,
        workspace_id: response.data.workspace_id,
      });
      summary.threads_created++;
    } catch (error) {
      recordError(summary.errors, `thread.create failed: ${error.message}`);
      break;
    }
  }
  if (threads.length === 0) throw new Error("could not create any soak thread");
  logLine(`created ${threads.length} threads in project=${projectId}`);

  const lastSeqByThread = new Map();
  const switchLatencies = [];
  let renameCounter = 0;
  let titleCounter = 0;
  const repoFile = REPO_PATH ? path.join(REPO_PATH, "soak.txt") : null;
  let reviewWrites = 0;

  async function reviewOnce() {
    if (!summary.review_enabled || !repoFile) return;
    try {
      if (reviewWrites % 1 === 0) {
        fs.appendFileSync(repoFile, `soak review change ${reviewWrites} ${new Date().toISOString()}\n`);
      }
      reviewWrites++;
      const response = await http(`/api/projects/${projectId}/diff?limit=20`, { timeoutMs: 10000 });
      if (response.ok) {
        summary.reviews_ok++;
      } else if (response.status === 429) {
        summary.reviews_rate_limited++;
      } else {
        summary.reviews_error++;
        recordError(summary.errors, `diff failed: ${response.status} ${response.text.slice(0, 160)}`);
      }
    } catch (error) {
      summary.reviews_error++;
      recordError(summary.errors, `diff error: ${error.message}`);
    }
  }

  async function renameOnce() {
    const thread = threads[renameCounter % threads.length];
    renameCounter++;
    titleCounter++;
    try {
      const response = await control.request("thread.rename", {
        thread_id: thread.id,
        title: `soak-${env.SOAK_RUN_TAG || "run"}-${threads.indexOf(thread)}-rename-${titleCounter}`,
      });
      if (response?.status === "accepted") {
        summary.renames_ok++;
      } else {
        summary.renames_rejected++;
      }
    } catch (error) {
      summary.renames_rejected++;
      recordError(summary.errors, `rename failed: ${error.message}`);
    }
  }

  const deadline = nowMs() + DURATION_SEC * 1000;
  const workers = [];

  if (summary.provider_available && CONCURRENCY > 0) {
    const workerCount = Math.min(CONCURRENCY, threads.length);
    for (let index = 0; index < workerCount; index++) {
      const thread = threads[index];
      workers.push(
        (async () => {
          let rpc;
          try {
            rpc = await Rpc.connect(BASE, TOKEN);
            await rpc.request("session.hello", helloParams);
            await rpc.request("thread.subscribe", { thread_id: thread.id, last_seq: 0 });
          } catch (error) {
            recordError(summary.errors, `stream worker ${index} connect failed: ${error.message}`);
            return;
          }
          let turnActive = false;
          let lastTerminalAt = Date.now() - 2000;
          let disabled = false;
          let lastSubmitErrorLogged = false;
          let lastLargeAt = Date.now();
          let promptCounter = 0;
          rpc.onEvent = (frame) => {
            const ev = frame.event;
            if (!ev) return;
            const type = ev.type || "unknown";
            eventCounts[type] = (eventCounts[type] || 0) + 1;
            if (type === "text_delta" || type === "reasoning_delta" || type === "tool_progress") {
              summary.streamed_chunks++;
            }
            if (type === "auth_required") {
              summary.auth_required++;
              disabled = true;
              recordError(summary.errors, `auth_required from ${ev.provider || "provider"}: ${ev.message || ""}`);
              return;
            }
            if (type === "turn_started" && ev.turn?.turn_id) {
              turnActive = true;
            }
            if (type === "turn_completed") {
              summary.turns_completed++;
              turnActive = false;
              lastTerminalAt = Date.now();
            }
            if (type === "turn_updated" && ev.turn?.turn_id) {
              const status = ev.turn.status;
              if (["completed", "failed", "cancelled", "interrupted", "auth_required"].includes(status)) {
                if (status === "completed") summary.turns_completed++;
                else if (status === "cancelled") summary.turns_cancelled++;
                else if (status === "failed") summary.turns_failed++;
                turnActive = false;
                lastTerminalAt = Date.now();
                if (status === "failed" && !lastSubmitErrorLogged) {
                  lastSubmitErrorLogged = true;
                  recordError(
                    summary.errors,
                    `turn failed (${ev.turn.error_code || "unknown"}): ${(ev.turn.assistant_message || "").slice(0, 120)}`,
                  );
                }
              }
            }
          };

          async function maybeSubmit() {
            if (disabled || rpc.closed || Date.now() >= deadline) return;
            if (turnActive) return;
            if (Date.now() - lastTerminalAt < 1000) return;
            let prompt = PROMPT;
            if (LARGE_INTERVAL_MS > 0 && Date.now() - lastLargeAt >= LARGE_INTERVAL_MS) {
              lastLargeAt = Date.now();
              prompt = LARGE_PROMPT;
            }
            promptCounter++;
            try {
              const response = await rpc.request("message.submit", {
                thread_id: thread.id,
                message: { text: `${prompt}\n\n[soak worker ${index} turn ${promptCounter}]`, attachments: [] },
                dispatch_mode: "start_immediately",
                delivery_intent: "auto",
                provider: null,
                model: null,
                reasoning_effort: null,
              });
              if (response?.status === "accepted") {
                summary.submissions++;
                turnActive = true;
              } else {
                summary.submissions_failed++;
                if (!lastSubmitErrorLogged) {
                  lastSubmitErrorLogged = true;
                  recordError(summary.errors, `message.submit rejected: ${JSON.stringify(response).slice(0, 200)}`);
                }
              }
            } catch (error) {
              summary.submissions_failed++;
              if (!lastSubmitErrorLogged) {
                lastSubmitErrorLogged = true;
                recordError(summary.errors, `message.submit failed: ${error.message}`);
              }
            }
          }

          await maybeSubmit();
          while (!rpc.closed && Date.now() < deadline) {
            await sleep(Math.min(1000, Math.max(50, deadline - Date.now())));
            await maybeSubmit();
          }
          rpc.close();
        })(),
      );
    }
  }

  let nextReview = Date.now();
  let nextRename = Date.now() + RENAME_INTERVAL_MS;
  let switchIndex = 0;
  while (!control.closed && nowMs() < deadline) {
    const thread = threads[switchIndex % threads.length];
    switchIndex++;
    const started = performance.now();
    try {
      const lastSeq = lastSeqByThread.get(thread.id) || 0;
      const snapshot = await control.request("thread.subscribe", { thread_id: thread.id, last_seq: lastSeq });
      const elapsed = performance.now() - started;
      switchLatencies.push(elapsed);
      summary.switches++;
      if (snapshot?.committed_seq && snapshot.committed_seq > lastSeq) {
        lastSeqByThread.set(thread.id, snapshot.committed_seq);
      }
    } catch (error) {
      summary.switch_errors++;
      recordError(summary.errors, `thread.subscribe failed: ${error.message}`);
      if (control.closed) break;
    }
    if (control.onEvent && summary.switches > 0) {
      // The control socket also receives committed events; keep counting them.
    }
    const now = nowMs();
    if (summary.review_enabled && now >= nextReview) {
      await reviewOnce();
      nextReview = nowMs() + REVIEW_INTERVAL_MS;
    }
    if (now >= nextRename) {
      await renameOnce();
      nextRename = nowMs() + RENAME_INTERVAL_MS;
    }
    const remaining = deadline - nowMs();
    if (remaining <= 0) break;
    await sleep(Math.min(TICK_MS, remaining));
  }

  await Promise.allSettled(workers);
  control.close();

  if (switchLatencies.length > 0) {
    summary.switch_latency_ms = {
      p50: percentile(switchLatencies, 50),
      p95: percentile(switchLatencies, 95),
      p99: percentile(switchLatencies, 99),
      max: Number(Math.max(...switchLatencies).toFixed(2)),
    };
  }
  summary.finished_at = new Date().toISOString();
  summary.ok = summary.threads_created > 0 && summary.switches > 0 && summary.switch_errors === 0;

  fs.writeFileSync(path.join(OUTPUT_DIR, "workload-summary.json"), JSON.stringify(summary, null, 2));
  logLine("workload summary:");
  logLine(
    `threads=${summary.threads_created} switches=${summary.switches} subscribe_p50=${summary.switch_latency_ms.p50}ms p95=${summary.switch_latency_ms.p95}ms p99=${summary.switch_latency_ms.p99}ms`,
  );
  logLine(
    `renames_ok=${summary.renames_ok} reviews_ok=${summary.reviews_ok} rate_limited=${summary.reviews_rate_limited} submissions=${summary.submissions} completed=${summary.turns_completed} failed=${summary.turns_failed} chunks=${summary.streamed_chunks}`,
  );
  logLine(`events=${JSON.stringify(eventCounts)}`);
  if (summary.degraded_reason) {
    logLine(`degraded: ${summary.degraded_reason}`);
  }
  if (summary.errors.length > 0) {
    logLine(`errors: ${JSON.stringify(summary.errors)}`);
  }
  process.exit(summary.ok ? 0 : 1);
}

main().catch((error) => {
  console.error(`[soak-driver] fatal: ${error?.stack || error}`);
  process.exit(1);
});
NODE

# ---------------------------------------------------------------------------
# Sampling
# ---------------------------------------------------------------------------
tree_rss_bytes() {
  local root="$1"
  if [[ -z "$root" ]] || ! kill -0 "$root" 2>/dev/null; then
    printf 'na 0\n'
    return 0
  fi
  ps -axo pid=,ppid=,rss= 2>/dev/null | awk -v root="$root" '
    { line++; pid[line] = $1; parent[$1] = $2; mem[$1] = $3; exists[$1] = 1 }
    END {
      if (!(root in exists)) { print "na 0"; exit }
      include[root] = 1
      changed = 1
      while (changed) {
        changed = 0
        for (i = 1; i <= line; i++) {
          p = pid[i]
          if (!(p in include) && (parent[p] in include)) { include[p] = 1; changed = 1 }
        }
      }
      total_kb = 0
      count = 0
      for (p in include) { total_kb += mem[p] + 0; count++ }
      printf "%.0f %d\n", total_kb * 1024, count
    }'
}

sample_once() {
  local now elapsed rss_raw rss_mb proc_count
  local db_bytes=0 staging_files=0 staging_bytes=0 tmp_files=0
  local js_heap_mb="na" metrics_ok="not_recorded" file size val
  now="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  elapsed=$(( $(date +%s) - START_TS ))

  rss_raw="$(tree_rss_bytes "${HOST_PID:-}")"
  rss_mb="$(printf '%s\n' "$rss_raw" | awk '{ if ($1 == "na") print "na"; else printf "%.1f", $1 / 1048576 }')"
  proc_count="$(printf '%s\n' "$rss_raw" | awk '{ print $2 }')"

  if [[ -n "${DATA_DIR:-}" && -d "$DATA_DIR" ]]; then
    for file in braid.db braid.db-wal braid.db-shm; do
      if [[ -f "$DATA_DIR/$file" ]]; then
        size="$(wc -c < "$DATA_DIR/$file" 2>/dev/null | tr -d ' ')"
        db_bytes=$((db_bytes + ${size:-0}))
      fi
    done
    while IFS= read -r -d '' file; do
      staging_files=$((staging_files + 1))
      size="$(wc -c < "$file" 2>/dev/null | tr -d ' ')"
      staging_bytes=$((staging_bytes + ${size:-0}))
    done < <(find "$DATA_DIR" -type f -path '*/.staging/*' -print0 2>/dev/null)
    while IFS= read -r -d '' file; do
      tmp_files=$((tmp_files + 1))
    done < <(find "$DATA_DIR" -type f -name '.*.tmp-*' -print0 2>/dev/null)
  else
    db_bytes="na"
    staging_files="na"
    staging_bytes="na"
    tmp_files="na"
  fi

  if [[ -n "${SOAK_JS_HEAP_FILE:-}" && -r "$SOAK_JS_HEAP_FILE" ]]; then
    val="$(tr -d '\r\n' < "$SOAK_JS_HEAP_FILE" 2>/dev/null | awk '{ print $1 }')"
    case "$val" in
      ''|*[!0-9.]*) ;;
      *) js_heap_mb="$val" ;;
    esac
  fi

  # Optional metrics endpoint (for example /api/diagnostics, whose runtime block carries WP-0
  # counters). Failure to reach it is reported once and never aborts the soak.
  if [[ -n "${METRICS_URL:-}" && "${METRICS_ENABLED:-0}" == 1 ]]; then
    if (( elapsed - ${LAST_METRICS_AT:-0} >= SOAK_METRICS_INTERVAL_SECS )) || [[ ${LAST_METRICS_AT:-} == "" ]]; then
      LAST_METRICS_AT=$elapsed
      local raw="$OUT_DIR/metrics-latest.json"
      local code
      code="$(curl -sS -m 10 -o "$raw" -w '%{http_code}' -H "Authorization: Bearer $AUTH_TOKEN" "$METRICS_URL" 2>/dev/null || true)"
      if [[ "$code" == "200" ]]; then
        metrics_ok="ok"
        if [[ "$SOAK_METRICS_RAW" == 1 ]]; then
          cp "$raw" "$OUT_DIR/metrics-$(date +%s).json" 2>/dev/null || true
        fi
        node --input-type=commonjs - "$raw" "$now" >> "$METRICS_CSV" <<'NODE' || true
const fs = require("node:fs");
const raw = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const r = raw && raw.runtime ? raw.runtime : raw;
const keys = [
  "uptime_ms", "thread_count", "turn_count", "pending_approval_count", "device_token_count",
  "actor_command_wait_p50_ms", "actor_command_wait_p95_ms", "actor_command_wait_p99_ms",
  "actor_queue_depth", "delta_sql_queries", "persist_tx_count", "blob_bytes_written",
  "blob_write_amplification", "provider_processes", "subscribe_p50_ms", "subscribe_p95_ms",
  "subscribe_p99_ms", "ws_frames_out", "delta_frames_merged",
];
const values = keys.map((key) => (r && r[key] !== undefined && r[key] !== null ? r[key] : ""));
console.log([process.argv[3], ...values].join(","));
NODE
      else
        metrics_ok="http_${code:-000}"
        log "metrics endpoint $METRICS_URL returned HTTP ${code:-000}; continuing without metrics sampling"
        METRICS_ENABLED=0
      fi
    fi
  fi

  printf '%s,%s,%s,%s,%s,%s,%s,%s,%s,%s\n' \
    "$now" "$elapsed" "$rss_mb" "$proc_count" "$db_bytes" "$staging_files" "$staging_bytes" "$tmp_files" "$js_heap_mb" "$metrics_ok" \
    >> "$SAMPLES_CSV"
}

METRICS_URL="${SOAK_METRICS_URL:-}"
if [[ -z "$METRICS_URL" && -n "$SOAK_METRICS_PATH" ]]; then
  case "$SOAK_METRICS_PATH" in
    http://*|https://*) METRICS_URL="$SOAK_METRICS_PATH";;
    *) METRICS_URL="$HOST_URL${SOAK_METRICS_PATH}";;
  esac
fi
METRICS_ENABLED=0
if [[ -n "$METRICS_URL" ]]; then
  METRICS_ENABLED=1
  cat > "$METRICS_CSV" <<'CSV'
timestamp,uptime_ms,thread_count,turn_count,pending_approval_count,device_token_count,actor_command_wait_p50_ms,actor_command_wait_p95_ms,actor_command_wait_p99_ms,actor_queue_depth,delta_sql_queries,persist_tx_count,blob_bytes_written,blob_write_amplification,provider_processes,subscribe_p50_ms,subscribe_p95_ms,subscribe_p99_ms,ws_frames_out,delta_frames_merged
CSV
fi

echo "timestamp,elapsed_s,rss_mb,proc_count,db_bytes,staging_files,staging_bytes,tmp_files,js_heap_mb,metrics_ok" > "$SAMPLES_CSV"

RUN_TAG="$(date +%Y%m%d%H%M%S)$$"
START_TS="$(date +%s)"
LAST_METRICS_AT=""

log "running workload for ${SOAK_DURATION}s (threads=$SOAK_THREADS concurrency=$SOAK_CONCURRENCY tick=${SOAK_TICK_MS}ms sample=${SOAK_SAMPLE_INTERVAL}s)"
log "output directory: $OUT_DIR"

SOAK_URL="$HOST_URL" \
SOAK_TOKEN="$AUTH_TOKEN" \
SOAK_DURATION="$SOAK_DURATION" \
SOAK_THREADS="$SOAK_THREADS" \
SOAK_CONCURRENCY="$SOAK_CONCURRENCY" \
SOAK_TICK_MS="$SOAK_TICK_MS" \
SOAK_REVIEW_INTERVAL_MS="$SOAK_REVIEW_INTERVAL_MS" \
SOAK_RENAME_INTERVAL_MS="$SOAK_RENAME_INTERVAL_MS" \
SOAK_PROVIDER="$SOAK_PROVIDER" \
SOAK_MODEL="$SOAK_MODEL" \
SOAK_PERMISSION_MODE="$SOAK_PERMISSION_MODE" \
SOAK_PROMPT="$SOAK_PROMPT" \
SOAK_LARGE_OUTPUT_PROMPT="$SOAK_LARGE_OUTPUT_PROMPT" \
SOAK_LARGE_OUTPUT_INTERVAL_SECS="$SOAK_LARGE_OUTPUT_INTERVAL_SECS" \
SOAK_REPO_PATH="$RUN_REPO_PATH" \
SOAK_OUTPUT_DIR="$OUT_DIR" \
SOAK_RUN_TAG="$RUN_TAG" \
SOAK_JS_HEAP_FILE="$SOAK_JS_HEAP_FILE" \
node "$WORK_DIR/driver.mjs" >"$OUT_DIR/workload.log" 2>&1 &
WORK_PID=$!

HOST_DIED=0
while kill -0 "$WORK_PID" 2>/dev/null; do
  sample_once || true
  if [[ "$STARTED_HOST" == 1 && -n "${HOST_PID:-}" ]] && ! kill -0 "$HOST_PID" 2>/dev/null; then
    HOST_DIED=1
    log "braid host exited unexpectedly during the soak"
    kill "$WORK_PID" 2>/dev/null || true
    break
  fi
  slept=0
  while [[ "$slept" -lt "$SOAK_SAMPLE_INTERVAL" ]]; do
    kill -0 "$WORK_PID" 2>/dev/null || break
    sleep 1
    slept=$((slept + 1))
  done
done

set +e
wait "$WORK_PID"
WORK_RC=$?
set -e
sample_once || true

log "workload log tail:"
tail -n 20 "$OUT_DIR/workload.log" >&2 || true

if [[ "$HOST_DIED" == 1 ]]; then
  log "soak failed: host process died before the workload finished"
  exit 1
fi
if [[ "$WORK_RC" != 0 ]]; then
  log "soak workload failed with exit code $WORK_RC (see $OUT_DIR/workload.log)"
  exit 1
fi

if [[ -z "${SOAK_WARMUP_SECONDS:-}" ]]; then
  SOAK_WARMUP_SECONDS=$(( SOAK_DURATION / 5 ))
  if [[ "$SOAK_WARMUP_SECONDS" -gt 10 ]]; then SOAK_WARMUP_SECONDS=10; fi
fi

cat > "$WORK_DIR/report.mjs" <<'NODE'
import fs from "node:fs";
const csvPath = process.argv[2];
const warmup = Number(process.argv[3] || "0");
const outPath = process.argv[4];
const growthLimit = Number(process.argv[5] || "1.5");
const enforce = process.argv[6] === "1";

const lines = fs.readFileSync(csvPath, "utf8").trim().split(/\r?\n/);
const header = lines.shift().split(",");
const rows = lines.map((line) => {
  const cells = line.split(",");
  const row = {};
  header.forEach((key, index) => { row[key] = cells[index]; });
  return row;
});
const num = (value) => {
  if (value === undefined || value === "na" || value === "") return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
};
const rssRows = rows.filter((row) => num(row.rss_mb) !== null);
const baseRow = rssRows.find((row) => Number(row.elapsed_s) >= warmup) || rssRows[0] || null;
const lastRow = rssRows[rssRows.length - 1] || rows[rows.length - 1] || null;
const maxRss = rssRows.reduce((max, row) => Math.max(max, num(row.rss_mb) || 0), 0);
const baseRss = baseRow ? num(baseRow.rss_mb) : null;
const lastRss = lastRow ? num(lastRow.rss_mb) : null;
const rssGrowth = baseRss && baseRss > 0 && lastRss !== null ? lastRss / baseRss : null;
const maxRssRatio = baseRss && baseRss > 0 ? maxRss / baseRss : null;

const stagingMax = rows.reduce((max, row) => Math.max(max, num(row.staging_files) || 0), 0);
const stagingLast = lastRow ? num(lastRow.staging_files) : null;
const tmpLast = lastRow ? num(lastRow.tmp_files) : null;
const dbRows = rows.filter((row) => num(row.db_bytes) !== null);
const dbBase = dbRows.length > 0 ? num(dbRows[0].db_bytes) : null;
const dbLast = dbRows.length > 0 ? num(dbRows[dbRows.length - 1].db_bytes) : null;
const heapRows = rows.filter((row) => num(row.js_heap_mb) !== null);
const heapLast = heapRows.length > 0 ? num(heapRows[heapRows.length - 1].js_heap_mb) : null;
const metricsRows = rows.filter((row) => row.metrics_ok === "ok").length;

const report = {
  samples: rows.length,
  duration_s: lastRow ? num(lastRow.elapsed_s) : null,
  rss_baseline_mb: baseRss,
  rss_last_mb: lastRss,
  rss_max_mb: maxRss,
  rss_steady_growth_ratio: rssGrowth === null ? null : Number(rssGrowth.toFixed(3)),
  rss_max_ratio: maxRssRatio === null ? null : Number(maxRssRatio.toFixed(3)),
  rss_growth_limit: growthLimit,
  db_baseline_bytes: dbBase,
  db_last_bytes: dbLast,
  staging_files_max: rows.some((row) => row.staging_files !== "na") ? stagingMax : null,
  staging_files_last: stagingLast,
  tmp_files_last: tmpLast,
  js_heap_mb_last: heapLast,
  metrics_samples: metricsRows,
  pass: true,
  violations: [],
};
if (enforce) {
  if (rssGrowth !== null && rssGrowth > growthLimit) {
    report.pass = false;
    report.violations.push(`RSS steady growth ${rssGrowth.toFixed(3)}x exceeds limit ${growthLimit}x`);
  }
  if (stagingLast !== null && stagingLast > 0) {
    report.pass = false;
    report.violations.push(`${stagingLast} staging files remain at end of soak`);
  }
  if (tmpLast !== null && tmpLast > 0) {
    report.pass = false;
    report.violations.push(`${tmpLast} blob .tmp-* files remain at end of soak`);
  }
}
fs.writeFileSync(outPath, JSON.stringify(report, null, 2));
console.log(`samples=${report.samples} duration=${report.duration_s}s`);
console.log(`rss baseline=${report.rss_baseline_mb}MB last=${report.rss_last_mb}MB max=${report.rss_max_mb}MB steady_growth=${report.rss_steady_growth_ratio ?? "na"}x max_ratio=${report.rss_max_ratio ?? "na"}x limit=${growthLimit}x`);
console.log(`db bytes baseline=${report.db_baseline_bytes ?? "na"} last=${report.db_last_bytes ?? "na"}`);
console.log(`staging files max=${report.staging_files_max ?? "na"} last=${report.staging_files_last ?? "na"} tmp_last=${report.tmp_files_last ?? "na"}`);
console.log(`js_heap_mb_last=${report.js_heap_mb_last ?? "n/a (set SOAK_JS_HEAP_FILE or attach a UI probe)"} metrics_samples=${report.metrics_samples}`);
if (!report.pass) {
  for (const violation of report.violations) console.log(`VIOLATION: ${violation}`);
  process.exit(3);
}
NODE

log "report:"
set +e
node "$WORK_DIR/report.mjs" "$SAMPLES_CSV" "$SOAK_WARMUP_SECONDS" "$OUT_DIR/report.json" "$SOAK_RSS_GROWTH_LIMIT" "$SOAK_ENFORCE" >&2
REPORT_RC=$?
set -e

log "artifacts: $OUT_DIR (samples.csv, workload-summary.json, report.json, host.log, workload.log)"
if [[ "$REPORT_RC" != 0 ]]; then
  log "soak enforcement failed (SOAK_ENFORCE=1); see $OUT_DIR/report.json"
  exit 1
fi
log "soak completed"
