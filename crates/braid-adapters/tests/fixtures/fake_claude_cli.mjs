// Deterministic fake `claude` CLI: version/auth probes plus bidirectional NDJSON streaming.

import { spawn } from "node:child_process";
import { appendFileSync, closeSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";

const SESSION = "session-fake-claude";
const args = process.argv.slice(2);
const logPath = process.env.FAKE_CLAUDE_LOG;
const echoKeys = (process.env.FAKE_CLAUDE_ECHO_ENV ?? "")
  .split(",")
  .map((key) => key.trim())
  .filter(Boolean);

function log(entry) {
  if (!logPath) return;
  appendFileSync(logPath, `${JSON.stringify(entry)}\n`);
}

function emit(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

function textOf(frame) {
  const content = frame?.message?.content;
  if (typeof content === "string") return content;
  if (Array.isArray(content)) {
    return content
      .filter((part) => part?.type === "text")
      .map((part) => part.text ?? "")
      .join("");
  }
  return "";
}

function successResult() {
  return {
    type: "result",
    subtype: "success",
    result: "done",
    session_id: SESSION,
    usage: { input_tokens: 1, output_tokens: 2 },
  };
}

function authErrorResult() {
  return {
    type: "result",
    subtype: "error",
    is_error: true,
    result: "Invalid API key. Please run /login",
    session_id: SESSION,
  };
}

if (args.includes("--version")) {
  process.stdout.write("2.1.0 (Claude Code fake)\n");
  process.exit(0);
}

if (args.includes("auth") && args.includes("status")) {
  process.stdout.write('{"loggedIn":true}\n');
  process.exit(0);
}

log({ pid: process.pid });
log({ argv: args, config_dir: process.env.CLAUDE_CONFIG_DIR ?? null });
if (echoKeys.length > 0) {
  const envEcho = {};
  for (const key of echoKeys) envEcho[key] = process.env[key] ?? null;
  log({ env_echo: envEcho });
}

let spawnedChild = null;
if (process.env.FAKE_CLAUDE_CHILD === "1") {
  spawnedChild = spawn(process.execPath, ["-e", "setInterval(()=>{},1000)"], { stdio: "ignore" });
  const pidFile = process.env.FAKE_CLAUDE_CHILD_PID_FILE;
  if (pidFile) writeFileSync(pidFile, `${spawnedChild.pid}\n`);
}

// A grandchild the fixture never kills itself: only the adapter's process-group signal can
// reap it, which proves tree cleanup instead of relying on fixture cooperation.
let orphanChild = null;
if (process.env.FAKE_CLAUDE_TREE_CHILD === "1") {
  orphanChild = spawn("sleep", ["300"], { stdio: "ignore" });
  const treePidFile = process.env.FAKE_CLAUDE_CHILD_PID_FILE;
  if (treePidFile) writeFileSync(treePidFile, `${orphanChild.pid}\n`);
}

function shutdown() {
  if (spawnedChild && !spawnedChild.killed) {
    try {
      spawnedChild.kill("SIGKILL");
    } catch {
      // already gone
    }
  }
  process.exit(0);
}
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);

let firstUserSeen = false;
let resolveControl = null;
let selectedModel =
  process.env.FAKE_CLAUDE_DEFAULT_MODEL === "haiku" ? "claude-haiku-5-5" : "claude-sonnet-5-5";

const MODEL_ROWS = [
  {
    value: "default",
    resolvedModel: "claude-sonnet-5-5",
    displayName: "Default (recommended)",
    description: "Default Claude model",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium", "high"],
  },
  {
    value: "opus",
    resolvedModel: "claude-sonnet-5-5",
    displayName: "Opus",
    description: "Opus alias",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium", "high"],
  },
  {
    value: "sonnet",
    resolvedModel: "claude-sonnet-5-5",
    displayName: "Sonnet",
    description: "Sonnet alias",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium", "high"],
  },
  {
    value: "haiku",
    resolvedModel: "claude-haiku-5-5",
    displayName: "Haiku",
    description: "Haiku alias",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium"],
  },
  {
    value: "fable",
    resolvedModel: "claude-fable-5-2",
    displayName: "Fable",
    description: "Fable alias",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium", "high"],
  },
  {
    value: "sonnet-preview",
    resolvedModel: "claude-sonnet-latest",
    displayName: "Sonnet Preview",
    description: "Unversioned preview alias",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium", "high"],
  },
  {
    value: "opus",
    resolvedModel: "claude-opus-5-7",
    displayName: "Opus 5.7 (Custom)",
    description: "Custom Opus alias",
    supportsEffort: true,
    supportedEffortLevels: ["low", "medium", "high"],
  },
];

function controlSuccess(requestId, response) {
  emit({
    type: "control_response",
    response: { subtype: "success", request_id: requestId, response },
  });
}

async function runFirstTurn() {
  emit({ type: "system", subtype: "init", session_id: SESSION, model: "claude-fake" });

  if (process.env.FAKE_CLAUDE_MULTI_MESSAGE_DELTAS === "1") {
    // Two assistant messages whose content block indexes both restart at zero, each announced by
    // its own `message_start`; the adapter must scope segment ids to the message id.
    for (const [messageId, text] of [
      ["msg-1", "narration "],
      ["msg-2", "final report"],
    ]) {
      emit({
        type: "stream_event",
        event: {
          type: "message_start",
          message: { id: messageId, role: "assistant", content: [] },
        },
        session_id: SESSION,
      });
      emit({
        type: "stream_event",
        event: {
          type: "content_block_delta",
          index: 0,
          delta: { type: "text_delta", text },
        },
        session_id: SESSION,
      });
      emit({
        type: "assistant",
        message: {
          id: messageId,
          role: "assistant",
          content: [{ type: "text", text }],
        },
        session_id: SESSION,
      });
    }
    emit(successResult());
    return;
  }

  if (process.env.FAKE_CLAUDE_DELTAS === "1") {
    // Two partial thinking chunks are followed by a final assistant block with the exact same
    // thinking text. A correct adapter must stream each distinct chunk once, not repeat the
    // concatenation when the final message arrives.
    emit({
      type: "stream_event",
      event: {
        type: "content_block_delta",
        index: 0,
        delta: { type: "thinking_delta", thinking: "partial " },
      },
      session_id: SESSION,
    });
    emit({
      type: "stream_event",
      event: {
        type: "content_block_delta",
        index: 0,
        delta: { type: "thinking_delta", thinking: "thought " },
      },
      session_id: SESSION,
    });
    emit({
      type: "stream_event",
      event: {
        type: "content_block_delta",
        index: 1,
        delta: { type: "text_delta", text: "dedup " },
      },
      session_id: SESSION,
    });
    emit({
      type: "stream_event",
      event: {
        type: "content_block_delta",
        index: 1,
        delta: { type: "text_delta", text: "answer" },
      },
      session_id: SESSION,
    });
    const content = [
      { type: "thinking", thinking: "partial thought " },
      { type: "text", text: "dedup answer" },
    ];
    if (process.env.FAKE_CLAUDE_SECOND_TEXT_PART) {
      content.push({ type: "text", text: process.env.FAKE_CLAUDE_SECOND_TEXT_PART });
    }
    emit({
      type: "assistant",
      message: {
        role: "assistant",
        content,
      },
      session_id: SESSION,
    });
    emit(successResult());
    return;
  }

  if (process.env.FAKE_CLAUDE_STAGE === "tool") {
    emit({
      type: "assistant",
      message: {
        role: "assistant",
        content: [
          { type: "tool_use", id: "stage-tool", name: "Bash", input: { command: "sleep 30" } },
        ],
      },
      session_id: SESSION,
    });
    await new Promise(() => {});
  }

  if (process.env.FAKE_CLAUDE_STAGE === "reasoning") {
    emit({
      type: "stream_event",
      event: {
        type: "content_block_delta",
        index: 0,
        delta: { type: "thinking_delta", thinking: "thinking without output" },
      },
      session_id: SESSION,
    });
    await new Promise(() => {});
  }

  if (process.env.FAKE_CLAUDE_STDERR_AUTH === "1") {
    process.stderr.write("Not logged in. Run /login to authenticate.\n");
    await new Promise(() => {});
  }

  if (process.env.FAKE_CLAUDE_STDOUT_EOF === "1") {
    // Closing the descriptor itself is what an early provider exit looks like to the adapter; a
    // stream-level `end()` leaves the pipe open for the parent.
    closeSync(1);
    await new Promise(() => {});
  }

  emit({
    type: "assistant",
    message: {
      role: "assistant",
      content: [{ type: "text", text: "hello from claude fake" }],
    },
  });

  if (process.env.FAKE_CLAUDE_APPROVAL === "1") {
    emit({
      type: "control_request",
      request_id: "req-1",
      request: {
        subtype: "can_use_tool",
        tool_name: "Bash",
        input: { command: "ls" },
      },
    });
    await new Promise((resolve) => {
      resolveControl = resolve;
    });
  }

  if (process.env.FAKE_CLAUDE_QUESTION === "1") {
    emit({
      type: "control_request",
      request_id: "req-q",
      request: {
        subtype: "can_use_tool",
        tool_name: "AskUserQuestion",
        input: {
          questions: [
            {
              question: "Which scope should this use?",
              header: "Scope",
              multiSelect: true,
              options: [
                { label: "Both", description: "Run both paths" },
                { label: "One", description: "Run a single path" },
              ],
            },
            {
              question: "What should it be called?",
              header: "Name",
              multiSelect: false,
              options: [{ label: "release", description: "A release" }],
            },
          ],
        },
      },
    });
    await new Promise((resolve) => {
      resolveControl = resolve;
    });
  }

  if (process.env.FAKE_CLAUDE_AUTH_ERROR === "1") {
    emit(authErrorResult());
    return;
  }

  emit({
    type: "user",
    message: {
      role: "user",
      content: [{ type: "tool_result", tool_use_id: "tool-1", content: "ok" }],
    },
  });
  emit(successResult());
}

function runSteeredTurn(text) {
  emit({
    type: "assistant",
    message: {
      role: "assistant",
      content: [{ type: "text", text: `steered: ${text}` }],
    },
  });
  emit(successResult());
}

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }

  // Model catalog control requests are served independently of the turn stream so the adapter
  // can discover models before any user turn starts.
  if (frame?.type === "control_request") {
    const subtype = frame?.request?.subtype;
    const requestId = frame.request_id;
    if (subtype === "list_models") {
      controlSuccess(requestId, {
        models: process.env.FAKE_CLAUDE_EMPTY_MODELS === "1" ? [] : MODEL_ROWS,
      });
      return;
    }
    if (subtype === "set_model") {
      const value = frame.request.model ?? frame.request.value;
      selectedModel = value === "haiku" ? "claude-haiku-5-5" : "claude-sonnet-5-5";
      controlSuccess(requestId, { model: selectedModel });
      return;
    }
    if (subtype === "get_settings") {
      const effort = selectedModel === "claude-haiku-5-5" ? "medium" : "high";
      controlSuccess(requestId, { applied: { model: selectedModel, effort } });
      return;
    }
  }

  if (frame?.type === "user") {
    // Record the exact stream-json input the adapter wrote, so tests can audit attachment blocks
    // at the process boundary without inspecting Rust internals.
    log({ input_frame: frame });
  }

  if (frame?.type === "control_response") {
    log(frame);
    const resolve = resolveControl;
    resolveControl = null;
    if (resolve) resolve(frame);
    return;
  }

  if (frame?.type !== "user") return;
  if (!firstUserSeen) {
    firstUserSeen = true;
    void runFirstTurn();
    return;
  }
  runSteeredTurn(textOf(frame));
});
