// Deterministic fake ACP v1 agent: newline-delimited JSON-RPC over stdio.
// Logs every received method name, streams one text chunk, one thought chunk and one tool call,
// asks for permission, and answers the prompt only after the matching option is selected.

import { spawn } from "node:child_process";
import { appendFileSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";

const SESSION = "acp-session-1";
const logPath = process.env.FAKE_ACP_LOG;
const hold = process.env.FAKE_ACP_HOLD === "1";
const childPidFile = process.env.FAKE_ACP_CHILD_PID_FILE;

function log(entry) {
  if (!logPath) return;
  appendFileSync(logPath, `${JSON.stringify(entry)}\n`);
}

function emit(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

function reply(id, result) {
  emit({ jsonrpc: "2.0", id, result });
}

function update(toolUpdate) {
  emit({
    jsonrpc: "2.0",
    method: "session/update",
    params: { sessionId: SESSION, update: toolUpdate },
  });
}

log({ pid: process.pid });

// A grandchild the fixture never kills itself: only a process-group reap by the adapter can
// remove it, which proves the whole tree was cleaned up rather than just the direct child.
if (childPidFile) {
  const child = spawn("sleep", ["300"], { stdio: "ignore" });
  writeFileSync(childPidFile, `${child.pid}\n`);
  log({ child_pid: child.pid });
}

let nextId = 1;
let permissionId = null;
let promptId = null;
let promptAnswered = false;

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });

rl.on("line", (line) => {
  if (!line.trim()) return;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }

  if (msg.method) log({ method: msg.method });

  if (msg.method === "session/cancel") {
    log({ cancelled: true });
    process.exit(0);
  }

  if (msg.method === "initialize") {
    reply(msg.id, {
      protocolVersion: 1,
      agentCapabilities: {},
      authMethods: [],
    });
    return;
  }

  if (msg.method === "session/new") {
    reply(msg.id, { sessionId: SESSION });
    return;
  }

  if (msg.method === "session/prompt") {
    promptId = msg.id;
    update({
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "hello from acp" },
    });
    update({
      sessionUpdate: "agent_thought_chunk",
      content: { type: "text", text: "thinking" },
    });
    update({
      sessionUpdate: "tool_call",
      toolCallId: "tool-1",
      title: "bash",
      kind: "execute",
      status: "pending",
      rawInput: { command: "echo hi" },
    });
    if (process.env.FAKE_ACP_PROBE_REQUESTS === "1") {
      // Requests the host does not implement: it must answer both instead of leaving the agent
      // waiting forever.
      emit({
        jsonrpc: "2.0",
        id: 9001,
        method: "fs/read_text_file",
        params: { sessionId: SESSION, path: "/tmp/x" },
      });
      emit({
        jsonrpc: "2.0",
        id: 9002,
        method: "elicitation/create",
        params: {
          sessionId: SESSION,
          message: "Need input",
          mode: "form",
          requestedSchema: { type: "object", properties: {} },
        },
      });
    }
    permissionId = nextId++;
    emit({
      jsonrpc: "2.0",
      id: permissionId,
      method: "session/request_permission",
      params: {
        sessionId: SESSION,
        toolCallId: "tool-1",
        options: [
          { optionId: "allow_once", name: "Allow once", kind: "allow_once" },
          { optionId: "allow_always", name: "Allow always", kind: "allow_always" },
          { optionId: "reject_once", name: "Reject once", kind: "reject_once" },
        ],
      },
    });
    return;
  }

  if (msg.id !== undefined && msg.id === permissionId) {
    const optionId = msg.result?.optionId ?? msg.params?.optionId ?? null;
    log({ selected_option: optionId });
    // Hold mode deliberately never answers the prompt so cancellation can be observed.
    if (hold || promptAnswered || promptId === null) return;
    promptAnswered = true;
    update({
      sessionUpdate: "tool_call_update",
      toolCallId: "tool-1",
      status: "completed",
      content: [{ type: "text", text: "done" }],
    });
    reply(promptId, { stopReason: "end_turn" });
    return;
  }

  if (msg.method === undefined && msg.id !== undefined && [9001, 9002].includes(msg.id)) {
    log({ probe_response: msg });
    return;
  }

  if (msg.method === undefined && msg.id !== undefined) {
    reply(msg.id, {});
  }
});

rl.on("close", () => process.exit(0));
process.on("SIGTERM", () => process.exit(0));
