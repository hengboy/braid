#!/usr/bin/env node
// Dependency-free fake `codex app-server` used by the provider-adapter subprocess harness.
// It speaks the real JSON-RPC 2.0 stdio protocol: one JSON object per line on stdin/stdout.
import { appendFileSync, writeFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

const args = process.argv.slice(2);

// Health probe paths: the adapter invokes the same executable with these argument sets.
if (args.includes("--version")) {
  process.stdout.write("codex-cli 9.9.9-fake\n");
  process.exit(0);
}
if (args.includes("login") && args.includes("status")) {
  process.stdout.write(`${JSON.stringify({ loggedIn: true })}\n`);
  process.exit(0);
}

const env = process.env;
const logPath = env.FAKE_CODEX_LOG;
const inputLogPath = env.FAKE_CODEX_INPUT_LOG;
const THREAD_ID = "thread-fake-1";
const SESSION_ID = "session-fake-1";
const ITEM_ID = "item-1";

// Every received frame is appended as one JSON line so tests can audit the exact wire traffic.
function record(frame) {
  if (!logPath) return;
  try {
    appendFileSync(logPath, `${JSON.stringify(frame)}\n`);
  } catch {
    // Frame logging is best-effort and must never perturb the protocol.
  }
}

function send(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

function reply(id, result) {
  send({ jsonrpc: "2.0", id, result });
}

function notify(method, params) {
  send({ jsonrpc: "2.0", method, params });
}

const MARKDOWN_SHOWCASE = [
  "## Release notes",
  "",
  "This release ships **important changes** to the workbench.",
  "",
  "- Faster startup",
  "- Safer indexing",
  "- Clearer diagnostics",
  "",
  "| Area | Status |",
  "| --- | --- |",
  "| Composer | Ready |",
  "| Timeline | Ready |",
  "",
  "```ts",
  "const answer = 42;",
  "```",
].join("\n");

// A formal Markdown document card reply: the first heading names a formal
// document (`方案`) without an exclusion keyword and the body carries well over
// the 400 non-whitespace characters `parseMarkdownDocument` requires.
const DOCUMENT_CARD = [
  "# 实施方案",
  "",
  "本方案用于验证工作台在真实宿主环境下的文档卡片自动保存与产物交接链路，覆盖主会话回复渲染、会话上下文产物列表、Pin 状态持久化以及任务包交接上下文预选四个环节。",
  "",
  "## 一、背景与目标",
  "",
  "在长对话中，模型输出的正式文档需要被自动识别为可交接的产物，而不是淹没在普通消息气泡里。本方案要求文档卡片在回复完成时立即出现，并且不需要任何手动保存动作。",
  "",
  "目标包括：第一，正式文档在时间线上以卡片形式展示，包含标题、字符数、行数以及预览与原文切换；第二，主会话的文档卡片自动保存为线程产物，来源标记为卡片文档；第三，产物列表只展示卡片文档，历史工作区记录与工作器变更记录不得混入；第四，固定状态可以通过界面切换并持久化到宿主数据库。",
  "",
  "## 二、实现要点",
  "",
  "1. 解析规则：首个标题必须包含文档类关键词且不包含排除类关键词，正文非空白字符不少于四百个。",
  "2. 自动保存：工作区在检测到文档卡片后调用宿主命令保存文档，并将来源写为卡片文档。",
  "3. 列表过滤：会话上下文面板只读取来源为卡片文档的持久化记录，其他来源一律排除。",
  "4. 交接预选：任务包抽屉默认勾选所有已固定的产物，取消固定后不再出现该产物并显示暂无固定产物的提示。",
  "",
  "## 三、验证步骤",
  "",
  "首先在主会话中输入触发文档卡片的提示词，等待回合结束；随后轮询产物接口，确认卡片文档已经持久化且标题与类型正确；接着在界面上展开产物区域，确认行内容、类型徽章与路径正确；然后点击固定按钮并读取接口确认固定状态已保存；最后输入智能体提及并展开任务包抽屉，确认固定产物默认勾选，取消固定后确认复选框消失并显示空状态提示。",
  "",
  "## 四、风险与应对",
  "",
  "如果保存命令失败，界面不会伪造乐观行，下一次内容变化时会重新发送；如果卡片内容没有变化，则不会重复保存。对于自定义或未知的文档标题，类型归类回退为普通文档。",
  "",
  "## 五、验收标准",
  "",
  "文档卡片无需刷新即可出现在时间线与产物列表中；固定与取消固定都通过宿主接口持久化；任务包抽屉的预选行为与固定状态保持一致；整个流程在确定性假提供方下可以重复执行并通过。",
].join("\n");

// The agent message body for the current turn: the deterministic document card
// when the prompt asks for it, the deterministic Markdown showcase when the
// prompt asks for that, otherwise the plain greeting.
let turnText = "hello from fake";

function completeTurn() {
  notify("item/completed", {
    item: { id: ITEM_ID, type: "agentMessage", text: turnText },
  });
  notify("turn/completed", {
    threadId: THREAD_ID,
    usage: { inputTokens: 1, outputTokens: 2 },
  });
}

// Both legacy (`ExecCommandApproval`) and current
// (`Item/commandExecution/requestApproval`) server-request method names are supported.
let pendingApproval = null;
let pendingQuestion = false;
let pendingPermissions = false;
let pendingElicitation = false;

function handleTurnStart(id, params) {
  const prompt = steerText(params).toLowerCase();
  turnText = prompt.includes("document card")
    ? DOCUMENT_CARD
    : prompt.includes("markdown showcase")
      ? MARKDOWN_SHOWCASE
      : "hello from fake";
  notify("turn/started", { threadId: THREAD_ID });
  notify("item/started", { item: { id: ITEM_ID, type: "agentMessage" } });
  if (env.FAKE_CODEX_LONG === "1") {
    // A slow, chunked answer long enough to overflow the conversation and keep
    // growing while the reader scrolls, so the follow behavior is observable.
    const text = Array.from(
      { length: 240 },
      (_, index) => `- streamed line ${index} ${"x".repeat(56)}`,
    ).join("\n");
    turnText = text;
    let offset = 0;
    const timer = setInterval(() => {
      const delta = text.slice(offset, offset + 250);
      offset += 250;
      if (delta) {
        notify("item/agentMessage/delta", {
          threadId: THREAD_ID,
          itemId: ITEM_ID,
          delta,
        });
      }
      if (offset >= text.length) {
        clearInterval(timer);
        completeTurn();
      }
    }, 60);
    return;
  }
  notify("item/agentMessage/delta", {
    threadId: THREAD_ID,
    itemId: ITEM_ID,
    delta: turnText,
  });

  if (env.FAKE_CODEX_AUTH_ERROR === "1") {
    notify("error", { code: "auth_required", message: "login expired" });
    return;
  }

  if (env.FAKE_CODEX_APPROVAL === "1") {
    pendingApproval = env.FAKE_CODEX_APPROVAL_METHOD || "ExecCommandApproval";
    const directMethod =
      pendingApproval === "ExecCommandApproval" ||
      pendingApproval === "ApplyPatchApproval" ||
      pendingApproval === "execCommandApproval" ||
      pendingApproval === "applyPatchApproval";
    const params = directMethod
      ? { threadId: THREAD_ID, callId: "call-1", command: ["ls"], cwd: "/tmp" }
      : {
          threadId: THREAD_ID,
          itemId: ITEM_ID,
          callId: "call-1",
          command: ["ls"],
          cwd: "/tmp",
        };
    send({ jsonrpc: "2.0", id: 900, method: pendingApproval, params });
    return;
  }

  if (env.FAKE_CODEX_QUESTION === "1") {
    pendingQuestion = true;
    send({
      jsonrpc: "2.0",
      id: 901,
      method: "item/tool/requestUserInput",
      params: {
        threadId: THREAD_ID,
        turnId: "turn-1",
        itemId: ITEM_ID,
        isBlocking: true,
        autoResolutionMs: null,
        questions: [
          {
            id: "q0",
            header: "Scope",
            question: "Which scope should this use?",
            isOther: true,
            isSecret: false,
            options: [
              { label: "Both", description: "Run both paths" },
              { label: "One", description: "Run a single path" },
            ],
          },
          {
            id: "q1",
            header: "Name",
            question: "What should it be called?",
            isOther: true,
            isSecret: false,
            options: null,
          },
        ],
      },
    });
    return;
  }

  if (env.FAKE_CODEX_PERMISSIONS === "1") {
    pendingPermissions = true;
    send({
      jsonrpc: "2.0",
      id: 902,
      method: "item/permissions/requestApproval",
      params: {
        threadId: THREAD_ID,
        turnId: "turn-1",
        itemId: ITEM_ID,
        environmentId: null,
        startedAtMs: 0,
        cwd: "/tmp",
        reason: "Run the release script",
        permissions: {
          network: { enabled: true },
          fileSystem: { read: ["/tmp/read"], write: ["/tmp/write"] },
        },
      },
    });
    return;
  }

  if (env.FAKE_CODEX_ELICITATION === "1") {
    pendingElicitation = true;
    send({
      jsonrpc: "2.0",
      id: 903,
      method: "mcpServer/elicitation/request",
      params: {
        threadId: THREAD_ID,
        turnId: "turn-1",
        serverName: "release-tools",
        environmentId: null,
        mode: "form",
        _meta: null,
        message: "Choose how the release should run",
        requestedSchema: {
          type: "object",
          properties: {
            targets: {
              type: "array",
              title: "Targets",
              items: { type: "string", enum: ["staging", "production"] },
            },
            confirm: {
              type: "boolean",
              title: "Confirm the release",
            },
          },
          required: ["targets"],
        },
      },
    });
    return;
  }

  completeTurn();
}
function steerText(params) {
  if (!params) return "";
  const candidates = [
    params.text,
    params.input,
    params.message,
    params.prompt,
    params.input?.text,
    params.userMessage?.text,
  ];
  for (const candidate of candidates) {
    if (typeof candidate === "string" && candidate.length > 0) return candidate;
  }
  const strings = [];
  (function walk(value) {
    if (typeof value === "string") {
      if (value.length > 0) strings.push(value);
    } else if (value && typeof value === "object") {
      for (const key of Object.keys(value)) walk(value[key]);
    }
  })(params);
  return strings.join(" ");
}

// A live grandchild lets the cancellation test prove the whole process tree is reaped.
let child = null;
if (env.FAKE_CODEX_CHILD === "1") {
  child = spawn(process.execPath, ["-e", "setInterval(()=>{},1000)"], { stdio: "ignore" });
  if (env.FAKE_CODEX_CHILD_PID_FILE) {
    writeFileSync(env.FAKE_CODEX_CHILD_PID_FILE, String(child.pid));
  }
  if (env.FAKE_CODEX_APP_SERVER_PID_FILE) {
    writeFileSync(env.FAKE_CODEX_APP_SERVER_PID_FILE, String(process.pid));
  }
}

let shuttingDown = false;
function shutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  if (child && child.pid) {
    try {
      process.kill(child.pid, "SIGKILL");
    } catch {
      // The child may already have exited.
    }
  }
  process.exit(0);
}
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
process.on("exit", shutdown);

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });

lines.on("line", (line) => {
  if (!line.trim()) return;
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  record(frame);

  // A focused view of the wire inputs the tests audit: turn start/steer and rewind. It is
  // additive to the full frame log and keeps assertions off private adapter internals.
  if (inputLogPath && ["turn/start", "turn/steer", "thread/rollback"].includes(frame.method)) {
    try {
      appendFileSync(
        inputLogPath,
        `${JSON.stringify({ method: frame.method, params: frame.params })}\n`,
      );
    } catch {
      // Input logging is best-effort, like frame logging.
    }
  }

  // A response to our pending server request has an id and a result, but no method.
  if (pendingApproval && frame.method === undefined && String(frame.id) === "900") {
    pendingApproval = null;
    completeTurn();
    return;
  }
  if (pendingQuestion && frame.method === undefined && String(frame.id) === "901") {
    pendingQuestion = false;
    completeTurn();
    return;
  }
  if (pendingPermissions && frame.method === undefined && String(frame.id) === "902") {
    pendingPermissions = false;
    completeTurn();
    return;
  }
  if (pendingElicitation && frame.method === undefined && String(frame.id) === "903") {
    pendingElicitation = false;
    completeTurn();
    return;
  }

  switch (frame.method) {
    case "initialize":
      reply(frame.id, { userAgent: "fake-codex" });
      break;
    case "model/list": {
      if (env.FAKE_CODEX_MODEL_LIST_ERROR === "1") {
        send({
          jsonrpc: "2.0",
          id: frame.id,
          error: { code: -32000, message: "model list unavailable" },
        });
        break;
      }
      if (env.FAKE_CODEX_MODEL_PAGE1) {
        const page1 = JSON.parse(env.FAKE_CODEX_MODEL_PAGE1);
        const cursor = frame.params?.cursor;
        if (cursor === undefined || cursor === null) {
          reply(frame.id, page1);
        } else if (env.FAKE_CODEX_MODEL_PAGE2) {
          reply(frame.id, JSON.parse(env.FAKE_CODEX_MODEL_PAGE2));
        } else {
          reply(frame.id, { data: [], nextCursor: null });
        }
        break;
      }
      reply(frame.id, {
        data:
          env.FAKE_CODEX_NO_MODEL_CATALOG === "1"
            ? []
            : [
                {
                  id: "gpt-6-luna",
                  displayName: "GPT-6-Luna",
                  hidden: false,
                  defaultReasoningEffort: "medium",
                  supportedReasoningEfforts: [
                    { reasoningEffort: "low" },
                    { reasoningEffort: "medium" },
                    { reasoningEffort: "high" },
                  ],
                },
                {
                  id: "gpt-6-codex-max-preview",
                  displayName:
                    "GPT-6 Codex Max Preview (2026-11-15, long-context agentic reasoning build)",
                  hidden: false,
                  defaultReasoningEffort: "medium",
                  supportedReasoningEfforts: [
                    { reasoningEffort: "low" },
                    { reasoningEffort: "medium" },
                    { reasoningEffort: "high" },
                  ],
                },
                {
                  id: "gpt-hidden",
                  displayName: "Hidden",
                  hidden: true,
                  defaultReasoningEffort: "low",
                  supportedReasoningEfforts: [{ reasoningEffort: "low" }],
                },
              ],
        nextCursor: null,
      });
      break;
    }
    case "account/rateLimits/read": {
      const nowSec = Math.floor(Date.now() / 1000);
      const rateLimits = {
        limitId: "codex",
        planType: "plus",
        primary: {
          usedPercent: 16,
          windowDurationMins: 300,
          resetsAt: nowSec + 3600,
        },
        secondary: {
          usedPercent: 22,
          windowDurationMins: 10080,
          resetsAt: nowSec + 3 * 86400,
        },
        credits: { hasCredits: true, unlimited: false, balance: "12.50" },
      };
      reply(frame.id, {
        rateLimits,
        rateLimitsByLimitId: { codex: rateLimits },
      });
      break;
    }
    case "config/read": {
      if (env.FAKE_CODEX_CONFIG_READ_ERROR === "1") {
        send({
          jsonrpc: "2.0",
          id: frame.id,
          error: { code: -32000, message: "config read unavailable" },
        });
        break;
      }
      if (env.FAKE_CODEX_CONFIG_READ_RESULT) {
        reply(frame.id, JSON.parse(env.FAKE_CODEX_CONFIG_READ_RESULT));
        break;
      }
      send({
        jsonrpc: "2.0",
        id: frame.id,
        error: { code: -32601, message: "Method not found" },
      });
      break;
    }
    case "thread/start":
    case "thread/resume":
      reply(frame.id, {
        thread: { id: THREAD_ID, sessionId: SESSION_ID },
      });
      break;
    case "thread/fork":
      reply(frame.id, {
        thread: { id: "thread-forked-2", sessionId: "session-forked-2" },
      });
      break;
    case "thread/rollback":
      if (env.FAKE_CODEX_REWIND_ERROR === "1") {
        send({
          jsonrpc: "2.0",
          id: frame.id,
          error: { code: -32000, message: "rewind rejected by fake" },
        });
      } else {
        reply(frame.id, { rolledBack: true });
      }
      break;
    case "turn/start":
      handleTurnStart(frame.id, frame.params);
      break;
    case "turn/steer":
      reply(frame.id, { accepted: true });
      notify("item/agentMessage/delta", {
        threadId: THREAD_ID,
        itemId: ITEM_ID,
        delta: steerText(frame.params),
      });
      break;
    case "turn/interrupt":
      reply(frame.id, {});
      setImmediate(shutdown);
      break;
    default:
      if (frame.id !== undefined && frame.jsonrpc === "2.0") {
        reply(frame.id, {});
      }
  }
});

lines.on("close", shutdown);
