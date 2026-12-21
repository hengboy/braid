// Deterministic provider shims for the browser E2E suites.
//
// Everything is driven by one JSON control file inside the sandbox:
//
//   { "codexMode": "fast", "claudeMode": "fast", "ghMode": "ok" }
//
// Suites change provider behaviour by calling setState(); no fixture source is
// edited and no process is restarted. The shims wrap the real Rust test
// fixtures in `crates/braid-adapters/tests/fixtures/`.

import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";

const CODEX_MODES = new Set([
  "fast",
  "slow",
  "long",
  "approval",
  "slow-approval",
  "question",
  "permissions",
  "elicitation",
  "auth_error",
  "rewind_error",
]);

const CLAUDE_MODES = new Set([
  "fast",
  "deltas",
  "approval",
  "question",
  "auth_error",
  "reasoning",
  "tool",
]);

/** Writes one executable shim. */
function writeExecutable(file, content) {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, content);
  chmodSync(file, 0o755);
}

/** Builds the JSON-row payloads the forge pages render. */
function ghPayload() {
  return {
    pullRequests: [
      {
        number: 42,
        title: "e2e-repo: harden sandbox cleanup",
        state: "OPEN",
        isDraft: false,
        headRefName: "e2e-repo-cleanup",
        baseRefName: "main",
        url: "https://github.com/braid-e2e/e2e-repo/pull/42",
      },
      {
        number: 41,
        title: "e2e-repo: document provider shims",
        state: "OPEN",
        isDraft: true,
        headRefName: "e2e-repo-docs",
        baseRefName: "main",
        url: "https://github.com/braid-e2e/e2e-repo/pull/41",
      },
    ],
    issues: [
      {
        number: 7,
        title: "e2e-repo: flaky watcher coverage",
        labels: [{ name: "e2e" }, { name: "bug" }],
        url: "https://github.com/braid-e2e/e2e-repo/issues/7",
      },
      {
        number: 3,
        title: "e2e-repo: add search coverage",
        labels: ["e2e"],
        url: "https://github.com/braid-e2e/e2e-repo/issues/3",
      },
    ],
  };
}

/**
 * Creates the shim directory and control file.
 *
 * `live` keeps the operator's PATH untouched, which is the explicit opt-out
 * from deterministic providers.
 */
export function createFakeProviders({
  repoRoot,
  binDir,
  controlDir,
  logDir,
  live = false,
}) {
  // Everything a provider shim reads (state and fixtures) lives under the shim
  // directory so the shim references stay self-contained.
  const providersDir = path.join(binDir, "fake-providers");
  mkdirSync(providersDir, { recursive: true });
  const stateFile = path.join(providersDir, "provider-state.json");
  const ghCallsFile = path.join(logDir, "gh-calls.log");
  const defaultState = {
    codexMode: "fast",
    claudeMode: "fast",
    ghMode: "ok",
  };
  writeFileSync(stateFile, `${JSON.stringify(defaultState, null, 2)}\n`);
  writeFileSync(ghCallsFile, "");

  if (live) {
    return {
      live: true,
      childPath: process.env.PATH ?? "",
      stateFile,
      ghCallsFile,
      getState: () => ({ ...defaultState, live: true }),
      setState: () => {
        throw new Error("provider state cannot be changed in live mode");
      },
      setCodexMode: () => {
        throw new Error("provider state cannot be changed in live mode");
      },
      setClaudeMode: () => {
        throw new Error("provider state cannot be changed in live mode");
      },
      setGhMode: () => {
        throw new Error("provider state cannot be changed in live mode");
      },
      async cleanup() {},
    };
  }

  const codexFixtureSource = path.join(
    repoRoot,
    "crates",
    "braid-adapters",
    "tests",
    "fixtures",
    "fake_codex_app_server.mjs",
  );
  const claudeFixtureSource = path.join(
    repoRoot,
    "crates",
    "braid-adapters",
    "tests",
    "fixtures",
    "fake_claude_cli.mjs",
  );
  for (const [file, name] of [
    [codexFixtureSource, "fake_codex_app_server.mjs"],
    [claudeFixtureSource, "fake_claude_cli.mjs"],
  ]) {
    if (!existsSync(file)) throw new Error(`Missing ${name} at ${file}`);
  }

  const codexFixture = path.join(providersDir, "fake_codex_app_server.mjs");
  const claudeFixture = path.join(providersDir, "fake_claude_cli.mjs");
  copyFileSync(codexFixtureSource, codexFixture);
  copyFileSync(claudeFixtureSource, claudeFixture);

  // A delayed copy of the codex fixture is derived inside the sandbox so the
  // approval card stays visible long enough to interact with. The fixture in
  // the repository is never rewritten.
  const originalSource = readFileSync(codexFixtureSource, "utf8");
  const asyncStart = originalSource.replace(
    "function handleTurnStart(id, params) {",
    "async function handleTurnStart(id, params) {\n  await new Promise((resolve) => setTimeout(resolve, 900));",
  );
  if (asyncStart === originalSource) {
    throw new Error("fake codex fixture no longer exposes handleTurnStart");
  }
  const delayedFixture = path.join(providersDir, "fake_codex_delayed.mjs");
  writeFileSync(delayedFixture, asyncStart);

  // Extensionless shims are CommonJS, so they require builtins instead of
  // using ESM imports. The shebang names the concrete Node executable so the
  // shim runs that runtime directly without a PATH lookup through a symlinked
  // version-manager directory.
  const nodeShebang = `#!${process.execPath}`;
  writeExecutable(
    path.join(binDir, "codex"),
    [
      nodeShebang,
      'const { readFileSync } = require("node:fs");',
      'const { spawn } = require("node:child_process");',
      `const stateFile = ${JSON.stringify(stateFile)};`,
      `const fastFixture = ${JSON.stringify(codexFixture)};`,
      `const delayedFixture = ${JSON.stringify(delayedFixture)};`,
      "function readState() {",
      '  try { return JSON.parse(readFileSync(stateFile, "utf8")); } catch { return {}; }',
      "}",
      'const mode = readState().codexMode ?? "fast";',
      "const args = process.argv.slice(2);",
      "const env = { ...process.env };",
      'const passthrough = args.includes("--version") || args[0] === "login";',
      "let fixture = fastFixture;",
      "switch (mode) {",
      '  case "long": env.FAKE_CODEX_LONG = "1"; break;',
      '  case "approval": env.FAKE_CODEX_APPROVAL = "1"; break;',
      '  case "slow-approval": env.FAKE_CODEX_APPROVAL = "1"; fixture = delayedFixture; break;',
      '  case "question": env.FAKE_CODEX_QUESTION = "1"; break;',
      '  case "permissions": env.FAKE_CODEX_PERMISSIONS = "1"; break;',
      '  case "elicitation": env.FAKE_CODEX_ELICITATION = "1"; break;',
      '  case "auth_error": env.FAKE_CODEX_AUTH_ERROR = "1"; break;',
      '  case "rewind_error": env.FAKE_CODEX_REWIND_ERROR = "1"; break;',
      "  default: break;",
      "}",
      "async function main() {",
      '  if (!passthrough && (mode === "slow" || mode === "slow-approval")) {',
      "    await new Promise((resolve) => setTimeout(resolve, 500));",
      "  }",
      '  const child = spawn(process.execPath, [fixture, ...args], { stdio: "inherit", env });',
      '  for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"]) {',
      "    process.on(signal, () => child.kill(signal));",
      "  }",
      '  child.on("exit", (code, signal) => {',
      "    if (signal) process.kill(process.pid, signal);",
      "    else process.exit(code ?? 1);",
      "  });",
      "}",
      "void main();",
      "",
    ].join("\n"),
  );

  writeExecutable(
    path.join(binDir, "claude"),
    [
      nodeShebang,
      'const { readFileSync } = require("node:fs");',
      'const { spawn } = require("node:child_process");',
      `const stateFile = ${JSON.stringify(stateFile)};`,
      `const fixture = ${JSON.stringify(claudeFixture)};`,
      "function readState() {",
      '  try { return JSON.parse(readFileSync(stateFile, "utf8")); } catch { return {}; }',
      "}",
      'const mode = readState().claudeMode ?? "fast";',
      "const args = process.argv.slice(2);",
      'const usageRequest = args.includes("-p") && args.some((arg) => arg.trim() === "/usage");',
      "if (usageRequest) {",
      "  const result = [",
      '    "Current session",',
      '    "41% used",',
      '    "Resets 5pm (UTC)",',
      '    "",',
      '    "Current week (all models)",',
      '    "62% used",',
      '    "Resets Dec 28 at 12am (UTC)",',
      '  ].join("\\n");',
      '  process.stdout.write(JSON.stringify({ type: "result", subtype: "success", local_command: "usage", is_error: false, num_turns: 0, duration_api_ms: 0, result }) + "\\n");',
      "  process.exit(0);",
      "}",
      "const env = { ...process.env };",
      "switch (mode) {",
      '  case "deltas": env.FAKE_CLAUDE_DELTAS = "1"; break;',
      '  case "approval": env.FAKE_CLAUDE_APPROVAL = "1"; break;',
      '  case "question": env.FAKE_CLAUDE_QUESTION = "1"; break;',
      '  case "auth_error": env.FAKE_CLAUDE_AUTH_ERROR = "1"; break;',
      '  case "reasoning": env.FAKE_CLAUDE_STAGE = "reasoning"; break;',
      '  case "tool": env.FAKE_CLAUDE_STAGE = "tool"; break;',
      "  default: break;",
      "}",
      'const child = spawn(process.execPath, [fixture, ...args], { stdio: "inherit", env });',
      'for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"]) {',
      "  process.on(signal, () => child.kill(signal));",
      "}",
      'child.on("exit", (code, signal) => {',
      "  if (signal) process.kill(process.pid, signal);",
      "  else process.exit(code ?? 1);",
      "});",
      "",
    ].join("\n"),
  );

  // Antigravity `agy` shim: answers the health probes the adapter uses
  // (`--version`, `models`) and the deterministic `usage --json` quota read.
  writeExecutable(
    path.join(binDir, "agy"),
    [
      nodeShebang,
      "const args = process.argv.slice(2);",
      "function writeUsage() {",
      "  const now = Date.now();",
      "  const sessionReset = new Date(now + 2 * 60 * 60 * 1000).toISOString();",
      "  const weeklyReset = new Date(now + 5 * 24 * 60 * 60 * 1000).toISOString();",
      "  const groups = [",
      "    {",
      '      name: "Gemini Models",',
      '      description: "Models within this group: Gemini Neon, Gemini Carbon, Gemini Helium, Gemini Hydrogen, Orchestrator (Neon), Orchestrator (Carbon)",',
      "      buckets: [",
      '        { id: "gemini-weekly", name: "Weekly Limit Remaining", window: "weekly", remaining_fraction: 0.86, reset_time: weeklyReset },',
      '        { id: "gemini-5h", name: "Five Hour Limit Remaining", window: "5h", remaining_fraction: 0.64, reset_time: sessionReset },',
      "      ],",
      "    },",
      "    {",
      '      name: "Claude and GPT models",',
      '      description: "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5",',
      "      buckets: [",
      '        { id: "3p-weekly", name: "Weekly Limit Remaining", window: "weekly", remaining_fraction: 0.97, reset_time: weeklyReset },',
      '        { id: "3p-5h", name: "Five Hour Limit Remaining", window: "5h", remaining_fraction: 1, reset_time: sessionReset },',
      "      ],",
      "    },",
      "  ];",
      "  const response = [",
      '    "Gemini Models\\tWeekly Limit Remaining\\t86%\\t" + weeklyReset,',
      '    "Gemini Models\\tFive Hour Limit Remaining\\t64%\\t" + sessionReset,',
      '    "Claude and GPT models\\tWeekly Limit Remaining\\t97%\\t" + weeklyReset,',
      '    "Claude and GPT models\\tFive Hour Limit Remaining\\t100%\\t" + sessionReset,',
      '  ].join("\\n") + "\\n";',
      "  const payload = {",
      '    conversation_id: "",',
      '    status: "SUCCESS",',
      "    response,",
      "    duration_seconds: 0,",
      "    num_turns: 0,",
      "    usage: { input_tokens: 0, output_tokens: 0, thinking_tokens: 0, cache_read_tokens: 0, total_tokens: 0 },",
      "    command: {",
      '      name: "usage",',
      "      data: {",
      '        description: "Within each group, models share a weekly limit and a 5-hour limit. Quota is consumed proportionally to the cost of the tokens.",',
      "        groups,",
      "      },",
      "    },",
      "  };",
      '  process.stdout.write(JSON.stringify(payload) + "\\n");',
      "}",
      'if (args.includes("--version")) {',
      '  process.stdout.write("1.6.1\\n");',
      "  process.exit(0);",
      "}",
      'if (args.includes("models")) {',
      "  process.stdout.write([",
      '    "gemini-4-neon-high\\tGemini 4 Neon (High)",',
      '    "gemini-4-neon-medium\\tGemini 4 Neon (Medium)",',
      '    "gemini-4-neon-low\\tGemini 4 Neon (Low)",',
      '    "gemini-4-carbon-high\\tGemini 4 Carbon (High)",',
      '    "gemini-4-carbon-medium\\tGemini 4 Carbon (Medium)",',
      '    "gemini-pro-orchestrator-neon\\tOrchestrator (Neon)",',
      '    "claude-opus-5-5-high\\tClaude Opus 5.5 (High)",',
      '    "claude-opus-5-5-medium\\tClaude Opus 5.5 (Medium)",',
      '    "claude-opus-5-5-low\\tClaude Opus 5.5 (Low)",',
      '  ].join("\\n") + "\\n");',
      "  process.exit(0);",
      "}",
      'if (args.includes("usage")) {',
      "  writeUsage();",
      "  process.exit(0);",
      "}",
      'console.error("braid e2e: unsupported agy invocation: " + args.join(" "));',
      "process.exit(1);",
      "",
    ].join("\n"),
  );

  const payload = ghPayload();
  writeExecutable(
    path.join(binDir, "gh"),
    [
      nodeShebang,
      'const { appendFileSync, readFileSync } = require("node:fs");',
      `const stateFile = ${JSON.stringify(stateFile)};`,
      `const callsFile = ${JSON.stringify(ghCallsFile)};`,
      "const payload = " + JSON.stringify(payload) + ";",
      "const args = process.argv.slice(2);",
      'appendFileSync(callsFile, process.cwd() + "\\t" + args.join(" ") + "\\n");',
      "function readState() {",
      '  try { return JSON.parse(readFileSync(stateFile, "utf8")); } catch { return {}; }',
      "}",
      "const state = readState();",
      'const mode = state.ghMode ?? "ok";',
      'if (mode === "fail") {',
      '  console.error("braid e2e: forge access unavailable");',
      "  process.exit(1);",
      "}",
      "const rewrite = (rows) => {",
      '  const base = typeof state.ghBaseUrl === "string" ? state.ghBaseUrl : "";',
      "  if (!base) return rows;",
      "  return rows.map((row) => ({",
      "    ...row,",
      '    url: base.replace(/\\/+$/, "") + new URL(row.url).pathname,',
      "  }));",
      "};",
      "const has = (needle) => args.includes(needle);",
      'if (has("pr") && has("list")) {',
      '  const rows = mode === "empty" ? [] : rewrite(payload.pullRequests);',
      '  process.stdout.write(JSON.stringify(rows) + "\\n");',
      "  process.exit(0);",
      "}",
      'if (has("issue") && has("list")) {',
      '  const rows = mode === "empty" ? [] : rewrite(payload.issues);',
      '  process.stdout.write(JSON.stringify(rows) + "\\n");',
      "  process.exit(0);",
      "}",
      'console.error("braid e2e: unsupported gh invocation: " + args.join(" "));',
      "process.exit(1);",
      "",
    ].join("\n"),
  );

  const readState = () => {
    try {
      return {
        ...defaultState,
        ...JSON.parse(readFileSync(stateFile, "utf8")),
      };
    } catch {
      return { ...defaultState };
    }
  };

  const writeState = (state) => {
    writeFileSync(stateFile, `${JSON.stringify(state, null, 2)}\n`);
  };

  const setState = (patch) => {
    const next = { ...readState(), ...patch };
    if (patch.codexMode && !CODEX_MODES.has(patch.codexMode)) {
      throw new Error(`unknown codexMode: ${patch.codexMode}`);
    }
    if (patch.claudeMode && !CLAUDE_MODES.has(patch.claudeMode)) {
      throw new Error(`unknown claudeMode: ${patch.claudeMode}`);
    }
    if (patch.ghMode && !["ok", "fail", "empty"].includes(patch.ghMode)) {
      throw new Error(`unknown ghMode: ${patch.ghMode}`);
    }
    writeState(next);
    return next;
  };

  return {
    live: false,
    childPath: `${binDir}:${process.env.PATH ?? ""}`,
    stateFile,
    ghCallsFile,
    getState: readState,
    setState,
    setCodexMode(mode) {
      return setState({ codexMode: mode });
    },
    setClaudeMode(mode) {
      return setState({ claudeMode: mode });
    },
    setGhMode(mode) {
      return setState({ ghMode: mode });
    },
    reset() {
      writeState(defaultState);
    },
    ghCalls() {
      try {
        return readFileSync(ghCallsFile, "utf8")
          .split("\n")
          .filter((line) => line.trim().length > 0);
      } catch {
        return [];
      }
    },
    async ready() {},
    async cleanup() {},
  };
}
