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
const fullCaps =
  process.env.FAKE_ACP_CAPABILITIES === "full" || process.argv.includes("--full-caps");
const authError = process.env.FAKE_ACP_AUTH_ERROR === "1";
const stopReason = process.env.FAKE_ACP_STOP_REASON;
const skipTool = process.env.FAKE_ACP_SKIP_TOOL === "1";
const completeToolAtStart = process.env.FAKE_ACP_COMPLETE_TOOL_AT_START === "1";
const lateToolInput = process.env.FAKE_ACP_LATE_TOOL_INPUT === "1";
const emitPlan = process.env.FAKE_ACP_PLAN === "1";
const usageCost = process.env.FAKE_ACP_USAGE_COST;
const usageZeroWindow = process.env.FAKE_ACP_USAGE_ZERO_WINDOW === "1";
const initProbe = process.env.FAKE_ACP_INIT_PROBE === "1";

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

function replyError(id, code, message) {
  emit({ jsonrpc: "2.0", id, error: { code, message } });
}

function update(toolUpdate) {
  emit({
    jsonrpc: "2.0",
    method: "session/update",
    params: { sessionId: activeSession, update: toolUpdate },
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

let activeSession = SESSION;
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
    log({ initialize_params: msg.params });
    if (initProbe) {
      emit({
        jsonrpc: "2.0",
        id: 8001,
        method: "fs/read_text_file",
        params: { sessionId: SESSION, path: "/tmp/x" },
      });
    }
    const agentCapabilities = fullCaps
      ? {
          loadSession: true,
          promptCapabilities: { image: true, embeddedContext: true },
          sessionCapabilities: { resume: {}, fork: {}, close: {} },
        }
      : {};
    reply(msg.id, {
      protocolVersion: 1,
      agentCapabilities,
      authMethods: [],
    });
    return;
  }

  if (msg.method === "session/new") {
    log({ "session/new_params": msg.params ?? null });
    if (authError) {
      replyError(msg.id, -32000, "Authentication required");
      return;
    }
    activeSession = SESSION;
    reply(msg.id, { sessionId: activeSession });
    return;
  }

  if (msg.method === "session/resume") {
    log({ "session/resume_params": msg.params ?? null });
    activeSession = msg.params?.sessionId ?? SESSION;
    log({ resumed_session: activeSession });
    reply(msg.id, { sessionId: activeSession });
    return;
  }

  if (msg.method === "session/load") {
    log({ "session/load_params": msg.params ?? null });
    activeSession = msg.params?.sessionId ?? SESSION;
    log({ loaded_session: activeSession });
    reply(msg.id, {});
    return;
  }

  if (msg.method === "session/fork") {
    log({ "session/fork_params": msg.params ?? null });
    const forked = `${msg.params?.sessionId ?? SESSION}-forked`;
    log({ forked_from: msg.params?.sessionId ?? null, forked_to: forked });
    reply(msg.id, { sessionId: forked });
    return;
  }

  if (msg.method === "session/close") {
    log({ closed_session: msg.params?.sessionId ?? null });
    reply(msg.id, {});
    return;
  }

  if (msg.method === "session/prompt") {
    promptId = msg.id;
    log({ prompt_blocks: msg.params?.prompt ?? [] });
    if (skipTool) {
      if (emitPlan) {
        update({
          sessionUpdate: "plan",
          entries: [
            { content: "Inspect code", priority: "high", status: "completed" },
            { content: "Implement fix", priority: "high", status: "in_progress" },
            { content: "Run tests", priority: "medium", status: "pending" },
          ],
        });
      }
      if (usageCost) {
        update({
          sessionUpdate: "usage_update",
          used: 12,
          size: 100,
          cost: { amount: Number(usageCost), currency: "USD" },
        });
      }
      if (usageZeroWindow) {
        update({ sessionUpdate: "usage_update", used: 12, size: 0 });
      }
      update({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "plain answer" },
      });
      reply(msg.id, {
        stopReason: stopReason ?? "end_turn",
        ...(fullCaps
          ? { usage: { inputTokens: 10, outputTokens: 5, totalTokens: 15 } }
          : {}),
      });
      return;
    }
    if (completeToolAtStart) {
      update({
        sessionUpdate: "tool_call",
        toolCallId: "tool-done",
        title: "write file",
        name: "write_file",
        kind: "edit",
        status: "completed",
        content: [
          { type: "content", content: { type: "text", text: "tool finished" } },
          { type: "diff", path: "/tmp/one.txt", oldText: "a", newText: "b\nc" },
        ],
        rawInput: { path: "/tmp/one.txt" },
        rawOutput: { output: "tool finished", exit_code: 2 },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "done at start" },
      });
      reply(msg.id, { stopReason: "end_turn" });
      return;
    }
    if (lateToolInput) {
      update({
        sessionUpdate: "tool_call",
        toolCallId: "tool-late",
        title: "bash",
        kind: "execute",
        status: "in_progress",
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "tool-late",
        status: "in_progress",
        rawInput: { command: "echo late" },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "tool-late",
        status: "completed",
        rawOutput: { output: "late", exit_code: 0 },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "late done" },
      });
      reply(msg.id, { stopReason: "end_turn" });
      return;
    }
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
        params: { sessionId: activeSession, path: "/tmp/x" },
      });
      emit({
        jsonrpc: "2.0",
        id: 9002,
        method: "elicitation/create",
        params: {
          sessionId: activeSession,
          message: "Need input",
          mode: "form",
          requestedSchema: { type: "object", properties: {} },
        },
      });
    }
    permissionId = nextId++;
    const options = fullCaps
      ? [
          { optionId: "allow", name: "Allow", kind: "allow_once" },
          { optionId: "deny", name: "Deny", kind: "reject_once" },
        ]
      : [
          { optionId: "allow_once", name: "Allow once", kind: "allow_once" },
          { optionId: "allow_always", name: "Allow always", kind: "allow_always" },
          { optionId: "reject_once", name: "Reject once", kind: "reject_once" },
        ];
    emit({
      jsonrpc: "2.0",
      id: permissionId,
      method: "session/request_permission",
      params: {
        sessionId: activeSession,
        toolCallId: "tool-1",
        options,
      },
    });
    return;
  }

  if (msg.id !== undefined && msg.id === permissionId) {
    const outcome = msg.result?.outcome;
    const optionId = outcome?.outcome === "selected" ? outcome.optionId : null;
    log({ selected_option: optionId, permission_outcome: outcome ?? null });
    // Hold mode deliberately never answers the prompt so cancellation can be observed.
    if (hold || promptAnswered || promptId === null) return;
    promptAnswered = true;
    const toolContent = fullCaps
      ? [
          { type: "content", content: { type: "text", text: "done" } },
          {
            type: "diff",
            path: "/tmp/demo.txt",
            oldText: "old line",
            newText: "new line\nsecond line",
          },
        ]
      : [{ type: "content", content: { type: "text", text: "done" } }];
    update({
      sessionUpdate: "tool_call_update",
      toolCallId: "tool-1",
      status: "completed",
      content: toolContent,
      rawOutput: fullCaps ? { output: "done", exit_code: 0 } : undefined,
    });
    const promptResult = fullCaps
      ? {
          stopReason: "end_turn",
          usage: {
            inputTokens: 120,
            outputTokens: 30,
            totalTokens: 150,
          },
        }
      : { stopReason: "end_turn" };
    reply(promptId, promptResult);
    return;
  }

  if (msg.method === undefined && msg.id !== undefined && [8001, 9001, 9002].includes(msg.id)) {
    log({ probe_response: msg });
    return;
  }

  if (msg.method === undefined && msg.id !== undefined) {
    reply(msg.id, {});
  }
});

rl.on("close", () => process.exit(0));
process.on("SIGTERM", () => process.exit(0));
