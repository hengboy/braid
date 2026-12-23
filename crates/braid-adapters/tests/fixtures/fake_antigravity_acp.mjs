// Deterministic fake `agy` CLI implementing `--version`, `models`, and `acp` over stdio.
// Mirrors the real `agy 1.5.27` wire shapes: tab-separated `models` stdout, ACP v1 capabilities,
// dynamic `thought_level` options per model family, `allow`/`deny` permission options with
// `{ outcome: { outcome: "selected", optionId } }`, diff metadata, token usage, `session/resume`,
// `session/fork`, and merged active steering.

import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const argv = process.argv.slice(2);
const logPath = process.env.FAKE_AGY_LOG;

function log(entry) {
  if (!logPath) return;
  appendFileSync(logPath, `${JSON.stringify(entry)}\n`);
}

if (argv.includes("--version")) {
  process.stdout.write("1.5.27\n");
  process.exit(0);
}

if (argv.includes("models")) {
  if (process.env.FAKE_AGY_UNAUTH === "1") {
    process.stderr.write("error: authentication required; run `agy` to sign in\n");
    process.exit(1);
  }
  process.stderr.write("Fetching available models...\n");
  process.stdout.write(
    [
      "gemini-4-neon-high\tGemini 4 Neon (High)",
      "gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)",
      "gemini-4-neon-medium\tGemini 4 Neon (Medium)",
      "gemini-4-neon-low\tGemini 4 Neon (Low)",
      "gemini-4-carbon-medium\tGemini 4 Carbon (Medium)",
      "gemini-4-carbon-high\tGemini 4 Carbon (High)",
      "gemini-4-carbon-low\tGemini 4 Carbon (Low)",
      "gemini-pro-orchestrator-neon\tOrchestrator (Neon)",
      "claude-opus-5-5-low\tClaude Opus 5.5 (Low)",
      "claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)",
      "claude-opus-5-5-high\tClaude Opus 5.5 (High)",
    ].join("\n") + "\n",
  );
  process.exit(0);
}

// ACP stdio server mode
log({ argv, cwd: process.cwd() });

const skipPermissions = argv.includes("--dangerously-skip-permissions");
const steerMode = process.env.FAKE_AGY_STEER === "1";

let activeSession = "agy-session-1";
let currentModel = "gemini-4-neon";
let currentThought = "high";
let currentMode = "default";
let permissionId = null;
let questionId = null;
let pendingPromptId = null;
let firstPromptId = null;

function emit(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

function reply(id, result) {
  emit({ jsonrpc: "2.0", id, result });
}

function replyError(id, code, message) {
  emit({ jsonrpc: "2.0", id, error: { code, message } });
}

function update(payload) {
  emit({
    jsonrpc: "2.0",
    method: "session/update",
    params: { sessionId: activeSession, update: payload },
  });
}

function envMs(name) {
  const value = Number.parseInt(process.env[name] ?? "", 10);
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function thoughtOptionsFor(model) {
  if (model.startsWith("claude-")) {
    return [
      { value: "low", name: "Low" },
      { value: "medium", name: "Medium" },
      { value: "high", name: "High" },
    ];
  }
  return [
    { value: "low", name: "Low" },
    { value: "medium", name: "Medium" },
    { value: "high", name: "High" },
    { value: "xhigh", name: "Extra" },
  ];
}

function modesSnapshot() {
  return {
    currentModeId: currentMode,
    availableModes: [
      { id: "default", name: "Default" },
      { id: "accept-edits", name: "Accept edits" },
      { id: "auto", name: "Auto" },
      { id: "plan", name: "Plan" },
    ],
  };
}

function configOptionsSnapshot() {
  return [
    {
      id: "model",
      name: "Model",
      category: "model",
      type: "select",
      currentValue: currentModel,
      options: [
        { value: "gemini-4-neon", name: "Gemini 4 Neon" },
        { value: "gemini-4-carbon", name: "Gemini 4 Carbon" },
        { value: "gemini-pro-orchestrator-neon", name: "Orchestrator (Neon)" },
        { value: "claude-opus-5-5", name: "Claude Opus 5.5" },
      ],
    },
    {
      id: "thought_level",
      name: "Thinking Level",
      category: "thought_level",
      type: "select",
      currentValue: currentThought,
      options: thoughtOptionsFor(currentModel),
    },
    {
      id: "mode",
      name: "Mode",
      category: "mode",
      type: "select",
      currentValue: currentMode,
      options: [
        { value: "default", name: "Default" },
        { value: "accept-edits", name: "Accept edits" },
        { value: "auto", name: "Auto" },
        { value: "plan", name: "Plan" },
      ],
    },
  ];
}

function finishNormalPrompt(id) {
  update({
    sessionUpdate: "tool_call_update",
    toolCallId: "call-1",
    status: "completed",
    content: [
      { type: "content", content: { type: "text", text: "file written" } },
      {
        type: "diff",
        path: "/tmp/agy-out.txt",
        oldText: "before",
        newText: "after\nline2",
      },
    ],
    rawOutput: { output: "file written", exit_code: 0 },
  });
  update({
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text: `ok:${currentModel}:${currentThought}:${currentMode}` },
  });
  reply(id, {
    stopReason: "end_turn",
    usage: {
      inputTokens: 210,
      outputTokens: 45,
      cachedReadTokens: 10,
      thoughtTokens: 15,
      totalTokens: 255,
    },
  });
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });

rl.on("line", async (line) => {
  if (!line.trim()) return;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }

  if (msg.method) {
    log({ method: msg.method, params: msg.params ?? null });
  }

  if (msg.method === "initialize") {
    log({ initialize_params: msg.params ?? null });
    reply(msg.id, {
      protocolVersion: 1,
      agentCapabilities: {
        loadSession: true,
        promptCapabilities: { image: true, audio: true, embeddedContext: true },
        sessionCapabilities: { resume: {}, close: {}, load: {}, list: {}, fork: {} },
      },
      agentInfo: { name: "Antigravity ACP Server", version: "1.5.27" },
      authMethods: [{ id: "oauth-personal", name: "Log in with Google" }],
    });
    return;
  }

  if (msg.method === "session/new") {
    if (process.env.FAKE_AGY_UNAUTH === "1") {
      replyError(msg.id, -32000, "Authentication required");
      return;
    }
    activeSession = "agy-session-1";
    reply(msg.id, {
      sessionId: activeSession,
      modes: modesSnapshot(),
      configOptions: configOptionsSnapshot(),
    });
    return;
  }

  if (msg.method === "session/resume") {
    activeSession = msg.params?.sessionId ?? "agy-session-1";
    update({ sessionUpdate: "usage_update", used: 0, size: 1048576 });
    reply(msg.id, {
      sessionId: activeSession,
      modes: modesSnapshot(),
      configOptions: configOptionsSnapshot(),
    });
    return;
  }

  if (msg.method === "session/fork") {
    const forked = `${msg.params?.sessionId ?? "agy-session-1"}-fork-1`;
    reply(msg.id, {
      sessionId: forked,
      modes: modesSnapshot(),
      configOptions: configOptionsSnapshot(),
    });
    return;
  }

  if (msg.method === "session/close") {
    reply(msg.id, {});
    return;
  }

  if (msg.method === "session/set_mode") {
    const modeId = msg.params?.modeId;
    currentMode = modeId;
    reply(msg.id, {});
    update({ sessionUpdate: "current_mode_update", currentModeId: currentMode });
    update({ sessionUpdate: "config_option_update", configOptions: configOptionsSnapshot() });
    return;
  }

  if (msg.method === "session/set_config_option") {
    const { configId, value } = msg.params ?? {};
    if (configId === "model") {
      currentModel = value;
      const allowed = thoughtOptionsFor(currentModel).map((o) => o.value);
      if (!allowed.includes(currentThought)) {
        currentThought = "high";
      }
      reply(msg.id, { configOptions: configOptionsSnapshot() });
      update({ sessionUpdate: "config_option_update", configOptions: configOptionsSnapshot() });
      return;
    }
    if (configId === "thought_level") {
      const allowed = thoughtOptionsFor(currentModel).map((o) => o.value);
      if (!allowed.includes(value)) {
        update({ sessionUpdate: "config_option_update", configOptions: configOptionsSnapshot() });
        replyError(msg.id, -32602, `Unsupported thought level ${value}`);
        return;
      }
      currentThought = value;
      reply(msg.id, { configOptions: configOptionsSnapshot() });
      update({ sessionUpdate: "config_option_update", configOptions: configOptionsSnapshot() });
      return;
    }
    replyError(msg.id, -32602, `Unknown config option: ${configId}`);
    return;
  }

  if (msg.method === "session/cancel") {
    log({ cancelled: true });
    process.exit(0);
  }

  if (msg.method === "session/prompt") {
    if (steerMode) {
      if (firstPromptId === null) {
        firstPromptId = msg.id;
        update({
          sessionUpdate: "agent_thought_chunk",
          content: { type: "text", text: "starting turn" },
        });
        return;
      }
      // Mirror real `agy acp` merged steering: acknowledge the superseded prompt immediately
      // without `usage`, then stream the merged answer and complete the latest prompt id.
      reply(firstPromptId, { stopReason: "end_turn" });
      update({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "merged-steered-answer" },
      });
      reply(msg.id, {
        stopReason: "end_turn",
        usage: { inputTokens: 300, outputTokens: 60, totalTokens: 360 },
      });
      return;
    }

    pendingPromptId = msg.id;
    const backgroundCommandWaitMs = envMs("FAKE_AGY_BACKGROUND_COMMAND_WAIT_MS");
    if (backgroundCommandWaitMs > 0) {
      update({
        sessionUpdate: "tool_call",
        toolCallId: "call-bg",
        name: "run_command",
        title: "sleep 300",
        kind: "execute",
        status: "in_progress",
        rawInput: { CommandLine: "sleep 300" },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-bg-ack",
        content: { type: "text", text: "background command dispatched" },
      });
      await sleep(backgroundCommandWaitMs);
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-bg",
        status: "completed",
        rawOutput: { output: "finished", exit_code: 0 },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-bg-done",
        content: { type: "text", text: "background command done" },
      });
      reply(msg.id, { stopReason: "end_turn" });
      return;
    }

    const serviceCommandWaitMs = envMs("FAKE_AGY_SERVICE_COMMAND_WAIT_MS");
    if (serviceCommandWaitMs > 0) {
      update({
        sessionUpdate: "tool_call",
        toolCallId: "call-svc",
        name: "run_command",
        title: "pnpm dev",
        kind: "execute",
        status: "in_progress",
        rawInput: { CommandLine: "pnpm dev" },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-svc-ack",
        content: { type: "text", text: "service command started" },
      });
      await sleep(serviceCommandWaitMs);
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-svc",
        status: "completed",
        rawOutput: { output: "ready", exit_code: 0 },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-svc-done",
        content: { type: "text", text: "service command done" },
      });
      reply(msg.id, { stopReason: "end_turn" });
      return;
    }

    const subagentWaitMs = envMs("FAKE_AGY_SUBAGENT_WAIT_MS");
    if (subagentWaitMs > 0) {
      update({
        sessionUpdate: "tool_call",
        toolCallId: "call-sub",
        name: "invoke_subagent",
        title: "Invoke Implementer subagent",
        kind: "other",
        status: "pending",
        rawInput: { Role: "Implementer", Prompt: "do work", TypeName: "implementer" },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-sub",
        status: "completed",
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-sub-ack",
        content: { type: "text", text: "subagent dispatched" },
      });
      await sleep(subagentWaitMs);
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-sub-wake",
        content: { type: "text", text: "subagent finished" },
      });
      const wakeStallMs = envMs("FAKE_AGY_SUBAGENT_WAKE_STALL_MS");
      if (wakeStallMs > 0) {
        await sleep(wakeStallMs);
      }
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-sub-wake",
        content: { type: "text", text: "done" },
      });
      reply(msg.id, { stopReason: "end_turn" });
      return;
    }

    const commandThenSubagentWaitMs = envMs("FAKE_AGY_COMMAND_THEN_SUBAGENT_WAIT_MS");
    if (commandThenSubagentWaitMs > 0) {
      update({
        sessionUpdate: "tool_call",
        toolCallId: "call-bg",
        name: "run_command",
        title: "sleep 300",
        kind: "execute",
        status: "in_progress",
        rawInput: { CommandLine: "sleep 300" },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-bg-ack",
        content: { type: "text", text: "background command dispatched" },
      });
      await sleep(Math.max(1, Math.floor(commandThenSubagentWaitMs / 2)));
      update({
        sessionUpdate: "tool_call",
        toolCallId: "call-sub",
        name: "invoke_subagent",
        title: "Invoke Implementer subagent",
        kind: "other",
        status: "pending",
        rawInput: { Role: "Implementer", Prompt: "do work", TypeName: "implementer" },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-sub",
        status: "completed",
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-sub-ack",
        content: { type: "text", text: "subagent dispatched" },
      });
      await sleep(Math.max(1, Math.ceil(commandThenSubagentWaitMs / 2)));
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-bg",
        status: "completed",
        rawOutput: { output: "finished", exit_code: 0 },
      });
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-sub-wake",
        content: { type: "text", text: "subagent finished" },
      });
      reply(msg.id, { stopReason: "end_turn" });
      return;
    }

    const stallMs = envMs("FAKE_AGY_STALL_MS");
    if (stallMs > 0) {
      update({
        sessionUpdate: "agent_message_chunk",
        messageId: "step-plain-1",
        content: { type: "text", text: "working" },
      });
      await sleep(stallMs);
      return;
    }

    if (process.env.FAKE_AGY_QUESTION === "1") {
      const questions = {
        type: "object",
        properties: {
          q1: {
            type: "string",
            title: "Which architecture?",
            oneOf: [
              { const: "opt_a", title: "Option A" },
              { const: "opt_b", title: "Option B" },
            ],
          },
          q1_other: {
            type: "string",
            title: "Optional free-form answer to: Which architecture?",
          },
          q2: {
            type: "array",
            title: "Which features?",
            items: { type: "string", enum: ["grab", "draw"] },
          },
          q2_other: {
            type: "string",
            title: "Optional free-form answer to: Which features?",
          },
        },
        required: ["q1", "q2"],
      };
      update({
        sessionUpdate: "tool_call",
        toolCallId: "call-q1",
        name: "ask_question",
        title: "Ask question",
        kind: "other",
        status: "pending",
        rawInput: { questions: [] },
      });
      questionId = "question-1";
      emit({
        jsonrpc: "2.0",
        id: questionId,
        method: "elicitation/create",
        params: {
          sessionId: activeSession,
          toolCallId: "call-q1",
          mode: "form",
          message: "The agent has 2 questions.",
          requestedSchema: questions,
        },
      });
      return;
    }
    update({
      sessionUpdate: "agent_thought_chunk",
      content: { type: "text", text: "planning edits" },
    });
    update({
      sessionUpdate: "tool_call",
      toolCallId: "call-1",
      name: "write_file",
      title: "File /tmp/agy-out.txt",
      kind: "edit",
      status: "pending",
      rawInput: { Path: "/tmp/agy-out.txt", Content: "after\nline2" },
    });

    if (skipPermissions || currentMode === "accept-edits" || currentMode === "plan") {
      finishNormalPrompt(pendingPromptId);
      return;
    }

    permissionId = "perm-1";
    emit({
      jsonrpc: "2.0",
      id: permissionId,
      method: "session/request_permission",
      params: {
        sessionId: activeSession,
        toolCall: {
          sessionUpdate: "tool_call",
          toolCallId: "call-1",
          name: "write_file",
          title: "File /tmp/agy-out.txt",
          kind: "edit",
          status: "pending",
          args: { Path: "/tmp/agy-out.txt" },
        },
        options: [
          { optionId: "allow", name: "Allow", kind: "allow_once" },
          { optionId: "deny", name: "Deny", kind: "reject_once" },
        ],
      },
    });
    return;
  }

  if (msg.id !== undefined && msg.id === questionId) {
    log({ elicitation_result: msg.result ?? null });
    if (msg.result?.action === "accept") {
      const content = msg.result.content ?? {};
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-q1",
        status: "completed",
        rawOutput: "answered",
      });
      update({
        sessionUpdate: "agent_message_chunk",
        content: {
          type: "text",
          text: `answers:${content.q1 ?? ""}:${content.q1_other ?? ""}:${(content.q2 ?? []).join("+")}`,
        },
      });
      reply(pendingPromptId, {
        stopReason: "end_turn",
        usage: { inputTokens: 10, outputTokens: 5, totalTokens: 15 },
      });
    } else {
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-q1",
        status: "failed",
        rawOutput: "question declined",
      });
      reply(pendingPromptId, { stopReason: "end_turn" });
    }
    return;
  }

  if (msg.id !== undefined && msg.id === permissionId) {
    const outcome = msg.result?.outcome;
    const optionId = outcome?.outcome === "selected" ? outcome.optionId : null;
    log({ permission_reply: outcome ?? null });
    if (optionId === "allow") {
      finishNormalPrompt(pendingPromptId);
    } else {
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "call-1",
        status: "failed",
        rawOutput: "user denied permission",
      });
      reply(pendingPromptId, { stopReason: "end_turn" });
    }
  }
});

rl.on("close", () => process.exit(0));
process.on("SIGTERM", () => process.exit(0));
