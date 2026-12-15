#!/usr/bin/env bash
# Braid chaos harness (WP-8).
#
# Runs four bounded fault-injection scenarios against the real braid binary with isolated temp
# data directories and a dependency-free fake `codex` app-server on an isolated PATH:
#   1. kill -9 during streaming + restart reconciliation;
#   2. SIGSTOP a stalled provider and require the staged watchdog to fail the turn;
#   3. bounded replay_truncated and maintenance-pruned stale cursor snapshot alignment;
#   4. concurrent cancel/restart + SIGTERM shutdown without resurrection, leaks or deadlock.
# See scripts/soak/README.md and docs/perf-hardening-soak.md.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

log() { printf '[chaos %s] %s\n' "$(date +%H:%M:%S)" "$*" >&2; }
die() { printf 'chaos.sh: %s\n' "$*" >&2; exit 2; }

# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------
CHAOS_SCENARIOS="${CHAOS_SCENARIOS:-1,2,3,4}"
CHAOS_ITERATIONS="${CHAOS_ITERATIONS:-25}"
CHAOS_SHUTDOWN_TIMEOUT="${CHAOS_SHUTDOWN_TIMEOUT:-15}"
CHAOS_WATCHDOG_BOUND="${CHAOS_WATCHDOG_BOUND:-15}"
CHAOS_KEEP_DATA="${CHAOS_KEEP_DATA:-0}"
CHAOS_PORT="${CHAOS_PORT:-0}"
CHAOS_DIR="${CHAOS_DIR:-$PWD/chaos-results/$(date +%Y%m%d-%H%M%S)}"
S3_RENAMES="${S3_RENAMES:-300}"

case "$CHAOS_ITERATIONS" in ''|*[!0-9]*) die "CHAOS_ITERATIONS must be an integer";; esac
case "$CHAOS_SHUTDOWN_TIMEOUT" in ''|*[!0-9]*) die "CHAOS_SHUTDOWN_TIMEOUT must be an integer number of seconds";; esac
case "$CHAOS_WATCHDOG_BOUND" in ''|*[!0-9]*) die "CHAOS_WATCHDOG_BOUND must be an integer number of seconds";; esac
case "$S3_RENAMES" in ''|*[!0-9]*) die "S3_RENAMES must be an integer";; esac

command -v node >/dev/null 2>&1 || die "node is required (Node.js >= 22 with global WebSocket)"
node -e 'process.exit(typeof WebSocket === "function" ? 0 : 1)' >/dev/null 2>&1 \
  || die "Node.js >= 22 with global WebSocket is required (found $(node --version 2>/dev/null || echo unknown))"
command -v curl >/dev/null 2>&1 || die "curl is required"
command -v ps >/dev/null 2>&1 || die "ps is required"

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

BRAID_BIN_PATH="$(find_braid_binary || true)"
if [[ -z "$BRAID_BIN_PATH" ]]; then
  die "no braid binary found: build it with 'cargo build -p braid-cli --locked' or set BRAID_BIN=/path/to/braid"
fi
NODE_BIN="$(command -v node)"

mkdir -p "$CHAOS_DIR"
CHAOS_TMP="$(mktemp -d "${TMPDIR:-/tmp}/braid-chaos.XXXXXX")"
RESULTS_FILE="$CHAOS_DIR/results.tsv"
: > "$RESULTS_FILE"
HARD_FAILS=0
SKIPS=0
HOST_PIDS=""
CHILD_PIDS=""
ALL_PID_FILES=""
H_PID=""
H_URL=""
H_TOKEN=""
H_DATA_DIR=""
CUR_CODEX_MODE="stream"
CUR_PID_LOG=""

cleanup() {
  local rc=$?
  local pid f
  for pid in $CHILD_PIDS; do
    kill "$pid" 2>/dev/null || true
  done
  for pid in $HOST_PIDS; do
    kill -CONT "$pid" 2>/dev/null || true
    kill -TERM "$pid" 2>/dev/null || true
  done
  sleep 0.2 2>/dev/null || true
  for pid in $HOST_PIDS; do
    kill -KILL "$pid" 2>/dev/null || true
  done
  for f in $ALL_PID_FILES; do
    if [[ -f "$f" ]]; then
      while IFS= read -r pid; do
        [[ -n "$pid" ]] || continue
        kill -CONT "$pid" 2>/dev/null || true
        kill -KILL "$pid" 2>/dev/null || true
      done < "$f"
    fi
  done
  if [[ "$CHAOS_KEEP_DATA" != 1 && -d "$CHAOS_TMP" ]]; then
    rm -rf "$CHAOS_TMP"
  else
    log "kept temporary data under $CHAOS_TMP and results under $CHAOS_DIR"
  fi
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

record() {
  local status="$1"
  shift
  printf '[chaos] %s: %s\n' "$status" "$*" >&2
  printf '%s\t%s\n' "$status" "$*" >> "$RESULTS_FILE"
  case "$status" in
    FAIL) HARD_FAILS=$((HARD_FAILS + 1));;
    SKIP) SKIPS=$((SKIPS + 1));;
  esac
}

json_get() {
  node -e '
const fs = require("node:fs");
const value = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let current = value;
for (const key of process.argv[2].split(".")) {
  current = current === null || current === undefined ? undefined : current[key];
}
if (current === undefined || current === null) console.log("");
else if (typeof current === "object") console.log(JSON.stringify(current));
else console.log(String(current));
' "$1" "$2" 2>/dev/null || true
}

json_failures() {
  node -e '
const fs = require("node:fs");
try {
  const value = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
  const list = Array.isArray(value.failures) ? value.failures : [];
  console.log(list.join("; "));
} catch {
  console.log("");
}
' "$1" 2>/dev/null || true
}

wait_pid_exit() {
  local pid="$1" timeout="${2:-10}" max=$(( ${2:-10} * 10 )) i
  for ((i = 0; i < max; i++)); do
    kill -0 "$pid" 2>/dev/null || return 0
    sleep 0.1
  done
  return 1
}

wait_for_file() {
  local file="$1" timeout="${2:-20}" watch_pid="${3:-}" max=$(( ${2:-20} * 5 )) i
  for ((i = 0; i < max; i++)); do
    [[ -f "$file" ]] && return 0
    if [[ -n "$watch_pid" ]] && ! kill -0 "$watch_pid" 2>/dev/null; then
      [[ -f "$file" ]] && return 0
      return 1
    fi
    sleep 0.2
  done
  return 1
}

start_host() {
  local dir="$1" log_name="$2"
  H_TOKEN="chaos$(date +%s)$$"
  H_DATA_DIR="$dir/home/.braid"
  local path="/usr/bin:/bin:/usr/sbin:/sbin"
  if [[ -x "$dir/bin/codex" ]]; then
    path="$dir/bin:$path"
  fi
  local args=(serve --bind "127.0.0.1:${CHAOS_PORT}")
  if [[ -f "$REPO_ROOT/dist/index.html" ]]; then
    args+=(--web-dist "$REPO_ROOT/dist")
  fi
  env HOME="$dir/home" \
    PATH="$path" \
    BRAID_AUTH_TOKEN="$H_TOKEN" \
    CHAOS_CODEX_MODE="$CUR_CODEX_MODE" \
    CHAOS_PID_LOG="$CUR_PID_LOG" \
    "$BRAID_BIN_PATH" "${args[@]}" >"$dir/$log_name" 2>&1 &
  H_PID=$!
  HOST_PIDS="$HOST_PIDS $H_PID"

  local i banner=""
  for ((i = 0; i < 250; i++)); do
    if ! kill -0 "$H_PID" 2>/dev/null; then
      log "host exited before banner (log $dir/$log_name):"
      tail -n 40 "$dir/$log_name" >&2 || true
      return 1
    fi
    banner="$(grep -m1 '^braid listening on http://' "$dir/$log_name" 2>/dev/null || true)"
    [[ -n "$banner" ]] && break
    sleep 0.15
  done
  if [[ -z "$banner" ]]; then
    log "host startup banner timed out (log $dir/$log_name):"
    tail -n 40 "$dir/$log_name" >&2 || true
    return 1
  fi
  H_URL="http://${banner#braid listening on http://}"
  for ((i = 0; i < 120; i++)); do
    if curl -fsS -m 2 "$H_URL/api/health" >/dev/null 2>&1; then
      return 0
    fi
    if ! kill -0 "$H_PID" 2>/dev/null; then
      log "host died before health check (log $dir/$log_name):"
      tail -n 40 "$dir/$log_name" >&2 || true
      return 1
    fi
    sleep 0.15
  done
  log "host health check timed out at $H_URL/api/health"
  return 1
}

stop_host() {
  local pid="$1" timeout="${2:-10}"
  kill -CONT "$pid" 2>/dev/null || true
  kill -TERM "$pid" 2>/dev/null || true
  wait_pid_exit "$pid" "$timeout"
}

write_fake_codex() {
  local target="$1"
  mkdir -p "$(dirname "$target")"
  {
    printf '#!%s\n' "$NODE_BIN"
    cat <<'JS'
const fs = require("node:fs");
const readline = require("node:readline");

const args = process.argv.slice(2);
if (args.includes("--version")) {
  process.stdout.write("codex-cli 9.9.9-chaos\n");
  process.exit(0);
}
if (args.includes("login") && args.includes("status")) {
  process.stdout.write(`${JSON.stringify({ loggedIn: true })}\n`);
  process.exit(0);
}

const mode = process.env.CHAOS_CODEX_MODE || "stream";
const pidLog = process.env.CHAOS_PID_LOG || "";
if (pidLog) {
  try {
    fs.appendFileSync(pidLog, `${process.pid}\n`);
  } catch {
    // Best effort only.
  }
}

const THREAD_ID = "thread-chaos-1";
const send = (frame) => process.stdout.write(`${JSON.stringify(frame)}\n`);
const reply = (id, result) => send({ jsonrpc: "2.0", id, result });
const notify = (method, params) => send({ jsonrpc: "2.0", method, params });

let streamTimer = null;
let turnStarted = false;

function startTurn() {
  if (turnStarted) return;
  turnStarted = true;
  notify("turn/started", { threadId: THREAD_ID });
  notify("item/started", { item: { id: "item-1", type: "agentMessage" } });
  notify("item/agentMessage/delta", {
    threadId: THREAD_ID,
    itemId: "item-1",
    delta: "chaos stream start\n",
  });
  if (mode === "stall") return;
  streamTimer = setInterval(() => {
    notify("item/agentMessage/delta", {
      threadId: THREAD_ID,
      itemId: "item-1",
      delta: `chaos-output-${Math.random().toString(36).slice(2, 12)}\n`,
    });
  }, 25);
}

function stopTimer() {
  if (streamTimer) {
    clearInterval(streamTimer);
    streamTimer = null;
  }
}

process.on("SIGTERM", () => {
  stopTimer();
  process.exit(0);
});
process.on("SIGINT", () => {
  stopTimer();
  process.exit(0);
});

const lines = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  const text = line.trim();
  if (!text) return;
  let frame;
  try {
    frame = JSON.parse(text);
  } catch {
    return;
  }
  if (frame.method === undefined) return;
  switch (frame.method) {
    case "initialize":
      reply(frame.id, { userAgent: "chaos-codex" });
      break;
    case "model/list":
      reply(frame.id, {
        data: [
          {
            id: "gpt-6-luna",
            displayName: "GPT-6-Luna",
            hidden: false,
            defaultReasoningEffort: "medium",
            supportedReasoningEfforts: [{ reasoningEffort: "medium" }],
          },
        ],
        nextCursor: null,
      });
      break;
    case "thread/start":
    case "thread/resume":
      reply(frame.id, { thread: { id: THREAD_ID, sessionId: "session-chaos-1" } });
      break;
    case "turn/start":
      startTurn();
      break;
    case "turn/steer":
      reply(frame.id, { accepted: true });
      break;
    case "turn/interrupt":
      reply(frame.id, {});
      stopTimer();
      break;
    default:
      if (frame.id !== undefined) reply(frame.id, {});
  }
});
lines.on("close", () => {
  stopTimer();
  process.exit(0);
});
JS
  } > "$target"
  chmod 755 "$target"
}

write_chaos_lib() {
  cat > "$CHAOS_TMP/lib.mjs" <<'MJS'
import fs from "node:fs";

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function api(base, token, pathname, options = {}) {
  const { method = "GET", body, timeoutMs = 15000 } = options;
  const headers = { Authorization: `Bearer ${token}` };
  let payload;
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    payload = JSON.stringify(body);
  }
  const response = await fetch(`${base.replace(/\/$/, "")}${pathname}`, {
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

export class Rpc {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.closed = false;
    this.opened = false;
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

  static connect(base, token) {
    const wsUrl = `${base.replace(/\/$/, "").replace(/^http/, "ws")}/ws/rpc`;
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
        rpc.opened = true;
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
      const key = JSON.stringify(frame.id);
      const entry = this.pending.get(key);
      if (entry) {
        this.pending.delete(key);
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
        // Event observers must not break the socket loop.
      }
    }
  }

  request(method, params, timeoutMs = 10000) {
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

export async function hello(rpc, name = "braid-chaos") {
  return rpc.request("session.hello", {
    client_name: name,
    protocol_version: 2,
    min_compatible_protocol: 2,
  });
}

export async function ensureNoProject(base, token) {
  const response = await api(base, token, "/api/no-project", { method: "POST" });
  if (!response.ok) {
    throw new Error(`POST /api/no-project failed: ${response.status} ${response.text.slice(0, 200)}`);
  }
  return response.json.project_id || "no-project";
}

export async function createThread(rpc, projectId, options = {}) {
  const response = await rpc.request("thread.create", {
    project_id: projectId,
    title: options.title || "chaos",
    provider: options.provider || "codex",
    model: options.model || "gpt-6-luna",
    reasoning_effort: null,
    permission_mode: options.permission_mode || "supervised",
    interaction_mode: "normal",
  });
  if (response?.status !== "accepted" || !response?.data?.thread_id) {
    throw new Error(`thread.create failed: ${JSON.stringify(response).slice(0, 300)}`);
  }
  return response.data.thread_id;
}

export function writeJson(file, value) {
  fs.writeFileSync(file, JSON.stringify(value, null, 2));
}

export function percentile(values, p) {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.max(1, Math.ceil((sorted.length * p) / 100));
  return Number(sorted[Math.min(rank - 1, sorted.length - 1)].toFixed(2));
}
MJS
}

# ---------------------------------------------------------------------------
# Scenario driver scripts
# ---------------------------------------------------------------------------
write_s1_driver() {
  cat > "$CHAOS_TMP/s1.mjs" <<'MJS'
import fs from "node:fs";
import { Rpc, ensureNoProject, createThread, hello, sleep, writeJson } from "./lib.mjs";

const BASE = process.env.CHAOS_URL;
const TOKEN = process.env.CHAOS_TOKEN;
const DIR = process.env.CHAOS_DIR;

async function main() {
  const projectId = await ensureNoProject(BASE, TOKEN);
  const rpc = await Rpc.connect(BASE, TOKEN);
  await hello(rpc);
  const threadId = await createThread(rpc, projectId, { title: "chaos-kill9" });

  let deltaSeen = 0;
  rpc.onEvent = (frame) => {
    const event = frame.event;
    if (!event) return;
    if (event.type === "text_delta" || event.type === "tool_progress") deltaSeen++;
  };
  await rpc.request("thread.subscribe", { thread_id: threadId, last_seq: 0 });
  const submitted = await rpc.request("message.submit", {
    thread_id: threadId,
    message: { text: "stream while the host is killed", attachments: [] },
    dispatch_mode: "start_immediately",
    delivery_intent: "auto",
    provider: null,
    model: null,
    reasoning_effort: null,
  });
  if (submitted?.status !== "accepted" || !submitted?.data?.turn_id) {
    throw new Error(`message.submit rejected: ${JSON.stringify(submitted).slice(0, 300)}`);
  }
  const turnId = submitted.data.turn_id;
  const queued = await rpc.request("message.submit", {
    thread_id: threadId,
    message: { text: "queued while the host is killed", attachments: [] },
    dispatch_mode: "queue_after_active",
    delivery_intent: "explicit",
    provider: null,
    model: null,
    reasoning_effort: null,
  });
  const queuedId = queued?.data?.queued_turn_id || queued?.data?.turn_id || null;

  const deadline = Date.now() + 12000;
  while (Date.now() < deadline && deltaSeen === 0 && !rpc.closed) await sleep(50);
  writeJson(`${DIR}/ready.json`, {
    thread_id: threadId,
    turn_id: turnId,
    queued_id: queuedId,
    delta_seen: deltaSeen,
    submitted_status: submitted.status,
    queued_status: queued?.status || null,
    at_ms: Date.now(),
  });
  const end = Date.now() + 60000;
  while (Date.now() < end && !rpc.closed) await sleep(100);
  rpc.close();
}

main().catch((error) => {
  writeJson(`${DIR}/driver-error.json`, { error: String(error?.stack || error) });
  process.exit(1);
});
MJS
}

write_s2_driver() {
  cat > "$CHAOS_TMP/s2.mjs" <<'MJS'
import { Rpc, ensureNoProject, createThread, hello, sleep, writeJson } from "./lib.mjs";

const BASE = process.env.CHAOS_URL;
const TOKEN = process.env.CHAOS_TOKEN;
const DIR = process.env.CHAOS_DIR;

async function main() {
  const projectId = await ensureNoProject(BASE, TOKEN);
  const rpc = await Rpc.connect(BASE, TOKEN);
  await hello(rpc);
  const threadId = await createThread(rpc, projectId, { title: "chaos-watchdog" });

  let turnId = null;
  let readyWritten = false;
  let terminal = null;
  let deltaSeen = 0;

  const maybeFinish = () => {
    if (terminal) {
      writeJson(`${DIR}/result.json`, { thread_id: threadId, turn_id: turnId, delta_seen: deltaSeen, ...terminal });
    }
  };

  rpc.onEvent = (frame) => {
    const event = frame.event;
    if (!event) return;
    if (event.type === "text_delta" || event.type === "tool_progress") {
      deltaSeen++;
      if (!readyWritten && turnId) {
        readyWritten = true;
        writeJson(`${DIR}/ready.json`, {
          thread_id: threadId,
          turn_id: turnId,
          delta_seen: deltaSeen,
          at_ms: Date.now(),
        });
      }
    }
    if (event.type === "auth_required") {
      terminal = { status: "auth_required", error_code: "auth_required", at_ms: Date.now() };
      maybeFinish();
      return;
    }
    if (event.type === "turn_updated" || event.type === "turn_completed") {
      const turn = event.turn;
      if (!turn || turn.turn_id !== turnId) return;
      if (["completed", "failed", "cancelled", "interrupted", "auth_required"].includes(turn.status)) {
        terminal = {
          status: turn.status,
          error_code: turn.error_code || null,
          assistant_message: turn.assistant_message || null,
          at_ms: Date.now(),
        };
        maybeFinish();
      }
    }
  };

  await rpc.request("thread.subscribe", { thread_id: threadId, last_seq: 0 });
  const submitted = await rpc.request("message.submit", {
    thread_id: threadId,
    message: { text: "stall after the first delta", attachments: [] },
    dispatch_mode: "start_immediately",
    delivery_intent: "auto",
    provider: null,
    model: null,
    reasoning_effort: null,
  });
  if (submitted?.status !== "accepted" || !submitted?.data?.turn_id) {
    throw new Error(`message.submit rejected: ${JSON.stringify(submitted).slice(0, 300)}`);
  }
  turnId = submitted.data.turn_id;

  const deadline = Date.now() + 25000;
  while (Date.now() < deadline && !terminal && !rpc.closed) await sleep(50);
  if (!terminal) {
    writeJson(`${DIR}/result.json`, {
      thread_id: threadId,
      turn_id: turnId,
      delta_seen: deltaSeen,
      timeout: true,
      status: "still_active",
      at_ms: Date.now(),
    });
  }
  rpc.close();
}

main().catch((error) => {
  writeJson(`${DIR}/driver-error.json`, { error: String(error?.stack || error) });
  process.exit(1);
});
MJS
}

write_s3_driver() {
  cat > "$CHAOS_TMP/s3.mjs" <<'MJS'
import fs from "node:fs";
import { Rpc, ensureNoProject, createThread, hello, sleep, writeJson } from "./lib.mjs";

const BASE = process.env.CHAOS_URL;
const TOKEN = process.env.CHAOS_TOKEN;
const DIR = process.env.CHAOS_DIR;
const PHASE = process.env.S3_PHASE || "A";
const STATE_FILE = `${DIR}/state.json`;

async function phaseA() {
  const projectId = await ensureNoProject(BASE, TOKEN);
  const rpc = await Rpc.connect(BASE, TOKEN);
  await hello(rpc);
  const threadId = await createThread(rpc, projectId, {
    title: "replay-base",
    provider: "codex",
    model: "model-a",
    permission_mode: "supervised",
  });

  const frames = [];
  rpc.onEvent = (frame) => {
    if (frame.event) frames.push(frame);
  };
  await rpc.request("thread.subscribe", { thread_id: threadId, last_seq: 0 });
  const firstRename = await rpc.request("thread.rename", { thread_id: threadId, title: "replay-one" });
  if (firstRename?.status !== "accepted") throw new Error("first rename rejected");
  const baseline = await rpc.request("thread.subscribe", { thread_id: threadId, last_seq: 0 });
  const cursor = baseline.committed_seq;

  const count = Number(process.env.S3_RENAMES || "300");
  let latestTitle = "replay-one";
  for (let index = 1; index <= count; index++) {
    latestTitle = `replay-${String(index).padStart(4, "0")}-${Date.now()}`;
    const response = await rpc.request("thread.rename", { thread_id: threadId, title: latestTitle });
    if (response?.status !== "accepted") throw new Error(`rename ${index} rejected: ${JSON.stringify(response)}`);
  }

  // Drain live frames forwarded for the rename burst before measuring the bounded replay itself.
  await sleep(400);
  const before = frames.length;
  const snapshot = await rpc.request("thread.subscribe", { thread_id: threadId, last_seq: cursor });
  await sleep(300);
  const replayFrames = frames
    .slice(before)
    .filter((frame) => frame.seq > 0 && frame.stream_id === `thread:${threadId}`);

  const state = {
    thread_id: threadId,
    cursor,
    latest_title: latestTitle,
    max_seq_before: snapshot.committed_seq,
    renames: count,
  };
  writeJson(STATE_FILE, state);

  const failures = [];
  if (snapshot.replay_truncated !== true) failures.push("bounded replay did not report replay_truncated=true after 300 renames");
  if (snapshot.thread?.title !== latestTitle) failures.push(`snapshot title ${JSON.stringify(snapshot.thread?.title)} != latest ${JSON.stringify(latestTitle)}`);
  if (!Array.isArray(snapshot.turns)) failures.push("snapshot has no turns array");
  if (replayFrames.length > 256) failures.push(`replayed ${replayFrames.length} committed frames, expected <= 256`);
  if (!(snapshot.committed_seq > cursor)) failures.push(`committed_seq ${snapshot.committed_seq} did not advance past stale cursor ${cursor}`);

  const result = {
    phase: "A",
    ok: failures.length === 0,
    failures,
    cursor,
    committed_seq: snapshot.committed_seq,
    replay_truncated: snapshot.replay_truncated === true,
    replay_frames: replayFrames.length,
    snapshot_title: snapshot.thread?.title || null,
    latest_title: latestTitle,
    turns_is_array: Array.isArray(snapshot.turns),
  };
  writeJson(`${DIR}/result-a.json`, result);
  rpc.close();
  process.exit(failures.length === 0 ? 0 : 1);
}

async function phaseB() {
  const state = JSON.parse(fs.readFileSync(STATE_FILE, "utf8"));
  const rpc = await Rpc.connect(BASE, TOKEN);
  await hello(rpc);
  const frames = [];
  rpc.onEvent = (frame) => {
    if (frame.event) frames.push(frame);
  };
  const snapshot = await rpc.request("thread.subscribe", {
    thread_id: state.thread_id,
    last_seq: state.cursor,
  });
  await sleep(300);
  const replayFrames = frames.filter(
    (frame) => frame.seq > 0 && frame.stream_id === `thread:${state.thread_id}`,
  );

  const failures = [];
  if (snapshot.replay_truncated !== true) failures.push("stale cursor after maintenance did not report replay_truncated=true");
  if (!snapshot.thread) failures.push("snapshot has no authoritative thread");
  if (snapshot.thread?.title !== state.latest_title) {
    failures.push(`snapshot title ${JSON.stringify(snapshot.thread?.title)} != latest ${JSON.stringify(state.latest_title)}`);
  }
  if (!Array.isArray(snapshot.turns)) failures.push("snapshot has no turns array");
  if (!(snapshot.committed_seq >= state.max_seq_before)) {
    failures.push(`committed_seq ${snapshot.committed_seq} fell below pre-prune watermark ${state.max_seq_before}`);
  }

  const result = {
    phase: "B",
    ok: failures.length === 0,
    failures,
    cursor: state.cursor,
    committed_seq: snapshot.committed_seq,
    max_seq_before: state.max_seq_before,
    replay_truncated: snapshot.replay_truncated === true,
    replay_frames: replayFrames.length,
    snapshot_title: snapshot.thread?.title || null,
    expected_title: state.latest_title,
    turns_is_array: Array.isArray(snapshot.turns),
  };
  writeJson(`${DIR}/result-b.json`, result);
  rpc.close();
  process.exit(failures.length === 0 ? 0 : 1);
}

(PHASE === "B" ? phaseB() : phaseA()).catch((error) => {
  writeJson(`${DIR}/driver-error.json`, { phase: PHASE, error: String(error?.stack || error) });
  process.exit(1);
});
MJS
}

write_s4_driver() {
  cat > "$CHAOS_TMP/s4.mjs" <<'MJS'
import fs from "node:fs";
import { Rpc, api, ensureNoProject, createThread, hello, sleep, writeJson, percentile } from "./lib.mjs";

const BASE = process.env.CHAOS_URL;
const TOKEN = process.env.CHAOS_TOKEN;
const DIR = process.env.CHAOS_DIR;
const ITERATIONS = Number(process.env.CHAOS_ITERATIONS || "25");
const SHUTDOWN_READY = process.env.CHAOS_SHUTDOWN_READY;

async function main() {
  const projectId = await ensureNoProject(BASE, TOKEN);
  const rpc = await Rpc.connect(BASE, TOKEN);
  await hello(rpc);
  const threadId = await createThread(rpc, projectId, { title: "chaos-race" });

  const startedIds = new Set();
  rpc.onEvent = (frame) => {
    const event = frame.event;
    if (event?.type === "turn_started" && event.turn?.turn_id) {
      startedIds.add(event.turn.turn_id);
    }
  };
  await rpc.request("thread.subscribe", { thread_id: threadId, last_seq: 0 });

  const submit = (text, dispatch_mode, delivery_intent) =>
    rpc.request(
      "message.submit",
      {
        thread_id: threadId,
        message: { text, attachments: [] },
        dispatch_mode,
        delivery_intent,
        provider: null,
        model: null,
        reasoning_effort: null,
      },
      15000,
    );

  const failures = [];
  const cancelLatencies = [];
  const cancelledIds = new Set();
  let active = null;
  let submitAccepted = 0;
  let submitRejected = 0;
  let submitErrors = 0;
  let cancelAccepted = 0;
  let cancelNotCancelled = 0;
  let cancelErrors = 0;
  let firstError = null;

  const initial = await submit("race initial", "start_immediately", "auto");
  if (initial?.status === "accepted" && initial?.data?.turn_id) {
    active = initial.data.turn_id;
    submitAccepted++;
  } else {
    failures.push(`initial message.submit rejected: ${JSON.stringify(initial).slice(0, 200)}`);
  }

  for (let index = 0; index < ITERATIONS; index++) {
    const target = active;
    const cancelStarted = performance.now();
    const cancelPromise = rpc
      .request(
        "turn_cancel",
        { thread_id: threadId, turn_id: target, hold_queue: false },
        15000,
      )
      .then((response) => {
        cancelLatencies.push(performance.now() - cancelStarted);
        return response;
      });
    const submitPromise = submit(`race ${index}`, "restart_active", "explicit");
    const [submitOutcome, cancelOutcome] = await Promise.allSettled([submitPromise, cancelPromise]);

    if (submitOutcome.status === "fulfilled") {
      const response = submitOutcome.value;
      if (response?.status === "accepted") {
        submitAccepted++;
        if (response?.data?.turn_id) active = response.data.turn_id;
      } else {
        submitRejected++;
        if (!firstError) firstError = `submit rejected: ${JSON.stringify(response).slice(0, 200)}`;
      }
    } else {
      submitErrors++;
      if (!firstError) firstError = `submit error: ${submitOutcome.reason?.message || submitOutcome.reason}`;
    }

    if (cancelOutcome.status === "fulfilled") {
      const response = cancelOutcome.value;
      if (response?.status === "accepted") {
        cancelAccepted++;
        if (response?.data?.status === "cancelled") {
          if (target) cancelledIds.add(target);
        } else {
          cancelNotCancelled++;
        }
      } else {
        cancelNotCancelled++;
        if (!firstError) firstError = `cancel rejected: ${JSON.stringify(response).slice(0, 200)}`;
      }
    } else {
      cancelErrors++;
      if (!firstError) firstError = `cancel error: ${cancelOutcome.reason?.message || cancelOutcome.reason}`;
    }
  }

  // Cancel any still-active or auto-dequeued turn, then require a settled terminal state.
  for (let round = 0; round < 20; round++) {
    const turnsResponse = await api(BASE, TOKEN, `/api/threads/${threadId}/turns`);
    const turns = turnsResponse.json?.turns || [];
    const live = turns.filter((turn) => ["preparing", "running", "waiting_approval"].includes(turn.status));
    const queued = turns.filter((turn) => turn.status === "queued");
    if (live.length === 0 && queued.length === 0) break;
    for (const turn of [...live, ...queued]) {
      try {
        const response = await rpc.request(
          "turn_cancel",
          { thread_id: threadId, turn_id: turn.turn_id, hold_queue: false },
          10000,
        );
        if (response?.status === "accepted" && response?.data?.status === "cancelled") {
          cancelledIds.add(turn.turn_id);
        }
      } catch (error) {
        if (!firstError) firstError = `drain cancel failed: ${error.message}`;
      }
    }
    await sleep(250);
  }

  await sleep(500);
  const finalTurnsResponse = await api(BASE, TOKEN, `/api/threads/${threadId}/turns`);
  const finalTurns = finalTurnsResponse.json?.turns || [];
  const liveRemaining = finalTurns.filter((turn) =>
    ["preparing", "running", "waiting_approval"].includes(turn.status),
  );
  const queuedRemaining = finalTurns.filter((turn) => turn.status === "queued");
  const byId = new Map(finalTurns.map((turn) => [turn.turn_id, turn]));
  const resurrected = [];
  for (const id of cancelledIds) {
    const turn = byId.get(id);
    if (!turn) continue;
    if (turn.status !== "cancelled") resurrected.push(`${id}->${turn.status}`);
  }
  if (liveRemaining.length > 0) {
    failures.push(`${liveRemaining.length} turns still active after cancel drain`);
  }
  if (queuedRemaining.length > 0) {
    failures.push(`${queuedRemaining.length} turns still queued after cancel drain`);
  }
  if (resurrected.length > 0) {
    failures.push(`cancelled turns changed state: ${resurrected.slice(0, 5).join(", ")}`);
  }
  if (submitErrors > 0) failures.push(`${submitErrors} message.submit RPC errors`);
  if (cancelErrors > 0) failures.push(`${cancelErrors} turn_cancel RPC errors`);
  if (firstError) failures.push(`first RPC error: ${firstError}`);

  const snapshotAfter = await rpc.request("thread.subscribe", { thread_id: threadId, last_seq: 0 });
  if (snapshotAfter.hot && cancelledIds.has(snapshotAfter.hot.turn_id)) {
    failures.push(`cancelled turn ${snapshotAfter.hot.turn_id} reappeared in the hot snapshot`);
  }

  const phase1 = {
    ok: failures.length === 0,
    failures,
    iterations: ITERATIONS,
    submit_accepted: submitAccepted,
    submit_rejected: submitRejected,
    cancel_accepted: cancelAccepted,
    cancel_not_cancelled: cancelNotCancelled,
    cancelled_tracked: cancelledIds.size,
    live_remaining: liveRemaining.length,
    queued_remaining: queuedRemaining.length,
    cancel_latency_ms: {
      p50: percentile(cancelLatencies, 50),
      p95: percentile(cancelLatencies, 95),
      max: cancelLatencies.length ? Number(Math.max(...cancelLatencies).toFixed(2)) : 0,
    },
    turn_statuses: finalTurns.reduce((counts, turn) => {
      counts[turn.status] = (counts[turn.status] || 0) + 1;
      return counts;
    }, {}),
  };
  writeJson(`${DIR}/phase1-verdict.json`, phase1);

  // Shutdown race: start one more turn, hand control to the shell for SIGTERM, then wait for the
  // socket to close. The shell measures process exit time and child cleanup.
  let shutdownSubmit = null;
  let shutdownTurnId = null;
  for (let attempt = 0; attempt < 60; attempt++) {
    shutdownSubmit = await submit("shutdown race", "start_immediately", "auto");
    if (shutdownSubmit?.status === "accepted" && shutdownSubmit?.data?.turn_id) {
      shutdownTurnId = shutdownSubmit.data.turn_id;
      break;
    }
    if (shutdownSubmit?.data?.queued_turn_id) {
      try {
        await rpc.request(
          "turn_cancel",
          { thread_id: threadId, turn_id: shutdownSubmit.data.queued_turn_id, hold_queue: false },
          5000,
        );
      } catch {
        // Best effort cleanup of a staged queue entry while the prior teardown settles.
      }
    }
    await sleep(200);
  }
  let shutdownActiveConfirmed = Boolean(shutdownTurnId && startedIds.has(shutdownTurnId));
  const startDeadline = Date.now() + 5000;
  while (Date.now() < startDeadline && !rpc.closed) {
    if (shutdownTurnId && startedIds.has(shutdownTurnId)) {
      shutdownActiveConfirmed = true;
      break;
    }
    if (shutdownTurnId) {
      try {
        const turnsResponse = await api(BASE, TOKEN, `/api/threads/${threadId}/turns`);
        const turn = (turnsResponse.json?.turns || []).find((entry) => entry.turn_id === shutdownTurnId);
        if (turn && ["preparing", "running", "waiting_approval"].includes(turn.status)) {
          shutdownActiveConfirmed = true;
          break;
        }
      } catch {
        // Retry until the deadline.
      }
    }
    await sleep(50);
  }
  writeJson(SHUTDOWN_READY, {
    turn_id: shutdownTurnId,
    submitted_status: shutdownSubmit?.status || null,
    saw_turn_started: shutdownTurnId ? startedIds.has(shutdownTurnId) : false,
    active_confirmed: shutdownActiveConfirmed,
    at_ms: Date.now(),
  });

  const end = Date.now() + 60000;
  while (!rpc.closed && Date.now() < end) await sleep(50);
  writeJson(`${DIR}/phase2.json`, {
    turn_id: shutdownTurnId,
    submitted_status: shutdownSubmit?.status || null,
    saw_turn_started: shutdownTurnId ? startedIds.has(shutdownTurnId) : false,
    active_confirmed: shutdownActiveConfirmed,
    close_detected: rpc.closed,
    closed_at_ms: Date.now(),
  });
  rpc.close();
}

main().catch((error) => {
  writeJson(`${DIR}/driver-error.json`, { error: String(error?.stack || error) });
  process.exit(1);
});
MJS
}

# ---------------------------------------------------------------------------
# Scenarios
# ---------------------------------------------------------------------------
scenario_kill9() {
  local dir="$CHAOS_TMP/s1"
  mkdir -p "$dir/home/.braid" "$dir/bin"
  if ! command -v sqlite3 >/dev/null 2>&1; then
    record SKIP "scenario 1 skipped: sqlite3 is required to inspect reconcile state and DB integrity"
    return 0
  fi
  cat > "$dir/home/.braid/config.toml" <<'TOML'
maintenance_interval_secs = 5
watchdog_streaming_timeout_secs = 120
watchdog_reasoning_timeout_secs = 300
watchdog_tool_timeout_secs = 600
TOML
  write_fake_codex "$dir/bin/codex"
  CUR_CODEX_MODE="stream"
  CUR_PID_LOG="$dir/pids.log"
  : > "$CUR_PID_LOG"
  ALL_PID_FILES="$ALL_PID_FILES $CUR_PID_LOG"

  start_host "$dir" "host1.log" || { record FAIL "scenario 1: first host failed to start"; return 0; }
  local hpid="$H_PID" hurl="$H_URL" htoken="$H_TOKEN" hdata="$H_DATA_DIR"
  local pid_log="$CUR_PID_LOG"

  CHAOS_URL="$hurl" CHAOS_TOKEN="$htoken" CHAOS_DIR="$dir" \
    node "$CHAOS_TMP/s1.mjs" >"$dir/driver1.log" 2>&1 &
  local dpid=$!
  CHILD_PIDS="$CHILD_PIDS $dpid"

  if ! wait_for_file "$dir/ready.json" 25 "$dpid"; then
    if [[ -f "$dir/driver-error.json" ]]; then
      record FAIL "scenario 1: driver failed: $(json_get "$dir/driver-error.json" error)"
    else
      record FAIL "scenario 1: streaming workload never became ready (see $dir)"
    fi
    stop_host "$hpid" 5 || true
    return 0
  fi

  local turn_id queued_id delta_seen
  turn_id="$(json_get "$dir/ready.json" turn_id)"
  queued_id="$(json_get "$dir/ready.json" queued_id)"
  delta_seen="$(json_get "$dir/ready.json" delta_seen)"
  if [[ -z "$turn_id" || "${delta_seen:-0}" -lt 1 ]]; then
    record FAIL "scenario 1: no streaming delta observed before kill -9 (turn=$turn_id deltas=$delta_seen)"
    stop_host "$hpid" 5 || true
    return 0
  fi

  local pre_status
  pre_status="$(sqlite3 "$hdata/braid.db" "SELECT status FROM proj_turns WHERE turn_id='$turn_id';" 2>/dev/null | tr -d '[:space:]')"
  record PASS "scenario 1: kill -9 injected during active streaming (turn=$turn_id status=$pre_status deltas=$delta_seen)"

  local old_child before_count
  old_child="$(tail -n 1 "$pid_log" 2>/dev/null | tr -d '[:space:]')"
  before_count="$(wc -l < "$pid_log" 2>/dev/null | tr -d ' ')"

  kill -KILL "$hpid" 2>/dev/null || true
  wait "$hpid" 2>/dev/null || true
  wait_pid_exit "$dpid" 5 || kill "$dpid" 2>/dev/null || true

  local integrity
  integrity="$(sqlite3 "$hdata/braid.db" "PRAGMA integrity_check;" 2>&1 | head -n 1 | tr -d '[:space:]')"
  if [[ "$integrity" == "ok" ]]; then
    record PASS "scenario 1: SQLite integrity_check ok after kill -9"
  else
    record FAIL "scenario 1: SQLite integrity_check failed after kill -9: $integrity"
  fi

  if [[ "$pre_status" == "preparing" || "$pre_status" == "running" || "$pre_status" == "waiting_approval" ]]; then
    record PASS "scenario 1: crashed turn was persisted as unfinished ($pre_status)"
  else
    record FAIL "scenario 1: turn was not active before kill -9 (status=$pre_status)"
  fi

  if [[ -n "$old_child" ]]; then
    if wait_pid_exit "$old_child" 5; then
      record PASS "scenario 1: provider child $old_child exited after host kill (stdin EOF)"
    else
      kill -KILL "$old_child" 2>/dev/null || true
      record FAIL "scenario 1: provider child $old_child remained alive 5s after host kill"
    fi
  fi

  # Restart on the same data directory and require startup reconciliation + resume.
  CUR_CODEX_MODE="stream"
  CUR_PID_LOG="$pid_log"
  if ! start_host "$dir" "host2.log"; then
    record FAIL "scenario 1: restarted host failed to start (reconcile failed; see $dir/host2.log)"
    return 0
  fi
  local hpid2="$H_PID"
  local post_status="" spawns="$before_count"
  local deadline=$(( $(date +%s) + 10 ))
  while [[ "$(date +%s)" -lt "$deadline" ]]; do
    post_status="$(sqlite3 "$hdata/braid.db" "SELECT status FROM proj_turns WHERE turn_id='$turn_id';" 2>/dev/null | tr -d '[:space:]')"
    spawns="$(wc -l < "$pid_log" 2>/dev/null | tr -d ' ')"
    if [[ "$spawns" -gt "$before_count" ]] || [[ "$post_status" == "interrupted" || "$post_status" == "completed" || "$post_status" == "failed" || "$post_status" == "cancelled" ]]; then
      break
    fi
    sleep 0.25
  done

  if [[ "$spawns" -gt "$before_count" ]]; then
    record PASS "scenario 1: restart reconciled and resumed the unfinished turn (spawns=$before_count->$spawns status=$post_status)"
  elif [[ "$post_status" == "interrupted" || "$post_status" == "completed" || "$post_status" == "failed" || "$post_status" == "cancelled" ]]; then
    record PASS "scenario 1: restart reconciled unfinished turn to $post_status"
  else
    record FAIL "scenario 1: unfinished turn stayed $post_status without resume after restart"
  fi

  if [[ -n "$queued_id" ]]; then
    local queued_status
    queued_status="$(sqlite3 "$hdata/braid.db" "SELECT status FROM proj_turns WHERE turn_id='$queued_id';" 2>/dev/null | tr -d '[:space:]')"
    if [[ "$queued_status" == "queued" || "$queued_status" == "preparing" || "$queued_status" == "running" || "$queued_status" == "completed" || "$queued_status" == "cancelled" ]]; then
      record PASS "scenario 1: queued turn survived restart (status=$queued_status)"
    else
      record FAIL "scenario 1: queued turn lost after restart (status=$queued_status)"
    fi
  else
    record FAIL "scenario 1: queued turn id was not captured before kill -9"
  fi

  local staging_count tmp_count
  staging_count="$(find "$hdata" -type f -path '*/.staging/*' 2>/dev/null | wc -l | tr -d ' ')"
  tmp_count="$(find "$hdata" -type f -name '.*.tmp-*' 2>/dev/null | wc -l | tr -d ' ')"
  if [[ "$staging_count" -eq 0 && "$tmp_count" -eq 0 ]]; then
    record PASS "scenario 1: no .staging or .tmp-* residue after restart"
  else
    record FAIL "scenario 1: residue after restart staging=$staging_count tmp=$tmp_count"
  fi

  if stop_host "$hpid2" 10; then
    record PASS "scenario 1: restarted host shut down cleanly after reconcile"
  else
    record FAIL "scenario 1: restarted host did not exit within 10s after SIGTERM"
  fi
}

scenario_watchdog() {
  local dir="$CHAOS_TMP/s2"
  mkdir -p "$dir/home/.braid" "$dir/bin"
  cat > "$dir/home/.braid/config.toml" <<'TOML'
maintenance_interval_secs = 300
watchdog_streaming_timeout_secs = 2
watchdog_reasoning_timeout_secs = 2
watchdog_tool_timeout_secs = 2
idle_process_reap_secs = 5
TOML
  write_fake_codex "$dir/bin/codex"
  CUR_CODEX_MODE="stall"
  CUR_PID_LOG="$dir/pids.log"
  : > "$CUR_PID_LOG"
  ALL_PID_FILES="$ALL_PID_FILES $CUR_PID_LOG"

  start_host "$dir" "host.log" || { record FAIL "scenario 2: host failed to start"; return 0; }
  local hpid="$H_PID" hurl="$H_URL" htoken="$H_TOKEN"
  local pid_log="$CUR_PID_LOG"

  CHAOS_URL="$hurl" CHAOS_TOKEN="$htoken" CHAOS_DIR="$dir" \
    node "$CHAOS_TMP/s2.mjs" >"$dir/driver.log" 2>&1 &
  local dpid=$!
  CHILD_PIDS="$CHILD_PIDS $dpid"

  if ! wait_for_file "$dir/ready.json" 20 "$dpid"; then
    if [[ -f "$dir/driver-error.json" ]]; then
      record FAIL "scenario 2: driver failed: $(json_get "$dir/driver-error.json" error)"
    else
      record FAIL "scenario 2: provider never streamed a delta before SIGSTOP (see $dir)"
    fi
    stop_host "$hpid" 5 || true
    return 0
  fi

  local adapter_pid
  adapter_pid="$(tail -n 1 "$pid_log" 2>/dev/null | tr -d '[:space:]')"
  if [[ -z "$adapter_pid" ]] || ! kill -0 "$adapter_pid" 2>/dev/null; then
    record FAIL "scenario 2: no live fake adapter pid recorded for SIGSTOP"
    stop_host "$hpid" 5 || true
    return 0
  fi

  local stop_ms terminal_at_ms elapsed_ms
  stop_ms="$(node -e 'console.log(Date.now())')"
  kill -STOP "$adapter_pid" 2>/dev/null || { record FAIL "scenario 2: could not SIGSTOP adapter pid $adapter_pid"; stop_host "$hpid" 5 || true; return 0; }
  record PASS "scenario 2: SIGSTOP delivered to stalled adapter pid $adapter_pid"

  if ! wait_for_file "$dir/result.json" 25 "$dpid"; then
    kill -KILL "$dpid" 2>/dev/null || true
    record FAIL "scenario 2: turn never reached a terminal state after SIGSTOP (watchdog hang)"
    kill -CONT "$adapter_pid" 2>/dev/null || true
    kill -KILL "$adapter_pid" 2>/dev/null || true
    stop_host "$hpid" 5 || true
    return 0
  fi
  wait_pid_exit "$dpid" 3 || true

  local status error_code timeout
  status="$(json_get "$dir/result.json" status)"
  error_code="$(json_get "$dir/result.json" error_code)"
  timeout="$(json_get "$dir/result.json" timeout)"
  terminal_at_ms="$(json_get "$dir/result.json" at_ms)"

  if [[ "$timeout" == "true" ]]; then
    record FAIL "scenario 2: driver timed out waiting for watchdog terminal state"
  elif [[ "$status" == "failed" ]]; then
    case "$error_code" in
      streaming_timeout|reasoning_timeout|tool_timeout)
        record PASS "scenario 2: watchdog failed the stalled turn (status=$status error_code=$error_code)";;
      *)
        record FAIL "scenario 2: turn failed with unexpected error_code=$error_code";;
    esac
  else
    record FAIL "scenario 2: stalled turn ended with status=$status error_code=$error_code (expected failed watchdog timeout)"
  fi

  if [[ -n "$terminal_at_ms" && -n "$stop_ms" ]]; then
    elapsed_ms=$(( terminal_at_ms - stop_ms ))
    if [[ "$elapsed_ms" -le $(( CHAOS_WATCHDOG_BOUND * 1000 )) ]]; then
      record PASS "scenario 2: watchdog failed the turn in ${elapsed_ms}ms (bound ${CHAOS_WATCHDOG_BOUND}s)"
    else
      record FAIL "scenario 2: watchdog took ${elapsed_ms}ms, exceeding ${CHAOS_WATCHDOG_BOUND}s bound"
    fi
  fi

  if curl -fsS -m 3 "$hurl/api/health" >/dev/null 2>&1; then
    record PASS "scenario 2: host stayed responsive after watchdog failure"
  else
    record FAIL "scenario 2: host health check failed after watchdog failure"
  fi

  kill -CONT "$adapter_pid" 2>/dev/null || true
  if wait_pid_exit "$adapter_pid" 5; then
    record PASS "scenario 2: stalled adapter process was terminated by the watchdog"
  else
    kill -KILL "$adapter_pid" 2>/dev/null || true
    record FAIL "scenario 2: stalled adapter pid $adapter_pid leaked past watchdog failure"
  fi

  if stop_host "$hpid" 10; then
    record PASS "scenario 2: host shut down cleanly after watchdog failure"
  else
    record FAIL "scenario 2: host did not exit within 10s after SIGTERM"
  fi
}

scenario_replay_alignment() {
  local dir="$CHAOS_TMP/s3"
  mkdir -p "$dir/home/.braid" "$dir/bin"
  if ! command -v sqlite3 >/dev/null 2>&1; then
    record SKIP "scenario 3 skipped: sqlite3 is required to age events and read maintenance_state"
    return 0
  fi
  cat > "$dir/home/.braid/config.toml" <<'TOML'
maintenance_interval_secs = 1
outbox_poll_interval_ms = 1000
TOML
  CUR_CODEX_MODE="stream"
  CUR_PID_LOG="$dir/pids.log"
  : > "$CUR_PID_LOG"

  start_host "$dir" "host1.log" || { record FAIL "scenario 3: first host failed to start"; return 0; }
  local hpid="$H_PID" hurl="$H_URL" htoken="$H_TOKEN" hdata="$H_DATA_DIR"

  set +e
  CHAOS_URL="$hurl" CHAOS_TOKEN="$htoken" CHAOS_DIR="$dir" S3_PHASE="A" S3_RENAMES="$S3_RENAMES" \
    node "$CHAOS_TMP/s3.mjs" >"$dir/driver-a.log" 2>&1
  local rc_a=$?
  set -e
  if [[ -f "$dir/result-a.json" ]]; then
    if [[ "$rc_a" -eq 0 ]]; then
      record PASS "scenario 3: 300 renames produced replay_truncated snapshot with latest title (frames=$(json_get "$dir/result-a.json" replay_frames))"
    else
      record FAIL "scenario 3: bounded replay check failed: $(json_failures "$dir/result-a.json")"
    fi
  else
    record FAIL "scenario 3: phase A driver failed: $(json_get "$dir/driver-error.json" error)"
    stop_host "$hpid" 5 || true
    return 0
  fi

  local thread_id cursor
  thread_id="$(json_get "$dir/state.json" thread_id)"
  cursor="$(json_get "$dir/state.json" cursor)"

  if ! stop_host "$hpid" 10; then
    record FAIL "scenario 3: first host did not exit within 10s"
    return 0
  fi

  # Age the thread's committed non-activity events so the next host's maintenance pass prunes
  # them and advances min_retained_seq; the old cursor then replays nothing but must be marked
  # truncated so the client resets from the snapshot.
  if ! sqlite3 "$hdata/braid.db" "UPDATE events SET created_at = 0 WHERE stream_id = 'thread:$thread_id' AND event_type != 'activity';" >/dev/null 2>&1; then
    record FAIL "scenario 3: could not age events for maintenance pruning"
    return 0
  fi

  CUR_CODEX_MODE="stream"
  CUR_PID_LOG="$dir/pids.log"
  if ! start_host "$dir" "host2.log"; then
    record FAIL "scenario 3: restarted host failed to start after event aging"
    return 0
  fi
  local hpid2="$H_PID" hurl2="$H_URL" htoken2="$H_TOKEN" hdata2="$H_DATA_DIR"

  local floor=0 events_left=-1 i
  for ((i = 0; i < 60; i++)); do
    floor="$(sqlite3 "$hdata2/braid.db" "SELECT COALESCE((SELECT value FROM maintenance_state WHERE key='min_retained_seq'), 0);" 2>/dev/null | tr -d '[:space:]')"
    events_left="$(sqlite3 "$hdata2/braid.db" "SELECT COUNT(*) FROM events WHERE stream_id='thread:$thread_id';" 2>/dev/null | tr -d '[:space:]')"
    if [[ "${floor:-0}" -gt 0 ]]; then
      break
    fi
    sleep 0.25
  done
  if [[ "${floor:-0}" -gt 0 ]]; then
    record PASS "scenario 3: maintenance pruned aged events and advanced min_retained_seq=$floor (remaining=$events_left)"
  else
    record FAIL "scenario 3: maintenance did not prune aged events or advance min_retained_seq"
  fi

  set +e
  CHAOS_URL="$hurl2" CHAOS_TOKEN="$htoken2" CHAOS_DIR="$dir" S3_PHASE="B" \
    node "$CHAOS_TMP/s3.mjs" >"$dir/driver-b.log" 2>&1
  local rc_b=$?
  set -e
  if [[ -f "$dir/result-b.json" ]]; then
    if [[ "$rc_b" -eq 0 ]]; then
      record PASS "scenario 3: stale cursor after maintenance returned replay_truncated snapshot aligned to title + turns"
    else
      record FAIL "scenario 3: stale cursor snapshot check failed: $(json_failures "$dir/result-b.json")"
    fi
  else
    record FAIL "scenario 3: phase B driver failed: $(json_get "$dir/driver-error.json" error)"
  fi

  if stop_host "$hpid2" 10; then
    record PASS "scenario 3: restarted host shut down cleanly"
  else
    record FAIL "scenario 3: restarted host did not exit within 10s after SIGTERM"
  fi
}

scenario_cancel_shutdown() {
  local dir="$CHAOS_TMP/s4"
  mkdir -p "$dir/home/.braid" "$dir/bin"
  cat > "$dir/home/.braid/config.toml" <<'TOML'
maintenance_interval_secs = 300
watchdog_streaming_timeout_secs = 2
watchdog_reasoning_timeout_secs = 2
watchdog_tool_timeout_secs = 2
idle_process_reap_secs = 5
TOML
  write_fake_codex "$dir/bin/codex"
  CUR_CODEX_MODE="stream"
  CUR_PID_LOG="$dir/pids.log"
  : > "$CUR_PID_LOG"
  ALL_PID_FILES="$ALL_PID_FILES $CUR_PID_LOG"

  start_host "$dir" "host.log" || { record FAIL "scenario 4: host failed to start"; return 0; }
  local hpid="$H_PID" hurl="$H_URL" htoken="$H_TOKEN" hdata="$H_DATA_DIR"
  local pid_log="$CUR_PID_LOG"

  CHAOS_URL="$hurl" CHAOS_TOKEN="$htoken" CHAOS_DIR="$dir" \
    CHAOS_ITERATIONS="$CHAOS_ITERATIONS" \
    CHAOS_HOST_PID="$hpid" \
    CHAOS_SHUTDOWN_READY="$dir/shutdown_ready.json" \
    node "$CHAOS_TMP/s4.mjs" >"$dir/driver.log" 2>&1 &
  local dpid=$!
  CHILD_PIDS="$CHILD_PIDS $dpid"

  if ! wait_for_file "$dir/shutdown_ready.json" 60 "$dpid"; then
    if [[ -f "$dir/driver-error.json" ]]; then
      record FAIL "scenario 4: driver failed: $(json_get "$dir/driver-error.json" error)"
    else
      record FAIL "scenario 4: concurrent cancel/start phase did not reach shutdown handshake (see $dir)"
    fi
    kill -KILL "$dpid" 2>/dev/null || true
    stop_host "$hpid" 5 || true
    return 0
  fi

  local verdict="$dir/phase1-verdict.json"
  if [[ -f "$verdict" ]]; then
    if [[ "$(json_get "$verdict" ok)" == "true" ]]; then
      record PASS "scenario 4: ${CHAOS_ITERATIONS} concurrent cancel/restart rounds settled with no resurrection (cancel p95=$(json_get "$verdict" cancel_latency_ms.p95)ms)"
    else
      record FAIL "scenario 4: concurrency checks failed: $(json_failures "$verdict")"
    fi
  else
    record FAIL "scenario 4: phase1 verdict missing"
  fi

  local t0 t1 shutdown_ms
  t0="$(node -e 'console.log(Date.now())')"
  kill -TERM "$hpid" 2>/dev/null || true
  if wait_pid_exit "$hpid" "$CHAOS_SHUTDOWN_TIMEOUT"; then
    t1="$(node -e 'console.log(Date.now())')"
    shutdown_ms=$(( t1 - t0 ))
    record PASS "scenario 4: host exited in ${shutdown_ms}ms after SIGTERM during active turn (bound ${CHAOS_SHUTDOWN_TIMEOUT}s)"
  else
    t1="$(node -e 'console.log(Date.now())')"
    shutdown_ms=$(( t1 - t0 ))
    kill -KILL "$hpid" 2>/dev/null || true
    record FAIL "scenario 4: host deadlocked on SIGTERM for ${shutdown_ms}ms (> ${CHAOS_SHUTDOWN_TIMEOUT}s)"
  fi

  wait_pid_exit "$dpid" 10 || kill -KILL "$dpid" 2>/dev/null || true

  local leaked="" pid i
  for ((i = 0; i < 50; i++)); do
    leaked=""
    while IFS= read -r pid; do
      [[ -n "$pid" ]] || continue
      if kill -0 "$pid" 2>/dev/null; then
        leaked="$pid"
        break
      fi
    done < "$pid_log"
    if [[ -z "$leaked" ]]; then break; fi
    sleep 0.1
  done
  if [[ -z "$leaked" ]]; then
    record PASS "scenario 4: no provider child process leaked after shutdown"
  else
    kill -CONT "$leaked" 2>/dev/null || true
    kill -KILL "$leaked" 2>/dev/null || true
    record FAIL "scenario 4: provider child pid $leaked still alive after host shutdown"
  fi

  if command -v sqlite3 >/dev/null 2>&1; then
    local integrity
    integrity="$(sqlite3 "$hdata/braid.db" "PRAGMA integrity_check;" 2>&1 | head -n 1 | tr -d '[:space:]')"
    if [[ "$integrity" == "ok" ]]; then
      record PASS "scenario 4: SQLite integrity_check ok after shutdown race"
    else
      record FAIL "scenario 4: SQLite integrity_check failed after shutdown race: $integrity"
    fi
  fi

  if [[ -f "$dir/phase2.json" ]]; then
    if [[ "$(json_get "$dir/phase2.json" active_confirmed)" == "true" ]]; then
      record PASS "scenario 4: shutdown raced an active turn (turn=$(json_get "$dir/phase2.json" turn_id))"
    else
      record FAIL "scenario 4: shutdown did not race a confirmed active turn (turn=$(json_get "$dir/phase2.json" turn_id) status=$(json_get "$dir/phase2.json" submitted_status))"
    fi
  fi
}

run_scenario() {
  local number="$1" title="$2" fn="$3"
  if [[ ",$CHAOS_SCENARIOS," != *",$number,"* ]]; then
    return 0
  fi
  log "=== scenario $number: $title ==="
  set +e
  "$fn"
  local rc=$?
  set -e
  if [[ "$rc" -ne 0 ]]; then
    record FAIL "scenario $number aborted unexpectedly (rc=$rc)"
  fi
}

write_chaos_lib
write_s1_driver
write_s2_driver
write_s3_driver
write_s4_driver

log "braid binary: $BRAID_BIN_PATH"
log "results dir: $CHAOS_DIR"

run_scenario 1 "kill -9 during streaming + restart reconcile" scenario_kill9
run_scenario 2 "SIGSTOP adapter watchdog timeout" scenario_watchdog
run_scenario 3 "WS/maintenance replay_truncated snapshot alignment" scenario_replay_alignment
run_scenario 4 "concurrent cancel/start + shutdown race" scenario_cancel_shutdown

log "summary:"
cat "$RESULTS_FILE" >&2
if [[ "$SKIPS" -gt 0 ]]; then
  log "$SKIPS check(s) skipped"
fi
if [[ "$HARD_FAILS" -gt 0 ]]; then
  log "chaos FAILED with $HARD_FAILS failed check(s)"
  exit 1
fi
log "chaos PASSED"
