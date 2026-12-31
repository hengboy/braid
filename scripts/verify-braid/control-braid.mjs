#!/usr/bin/env node
// Agent-facing driver for verifying Braid behavior in an isolated sandbox.
//
// The driver has three responsibilities:
//   1. start/stop a long-lived session supervisor that owns the sandbox;
//   2. forward observe/interact commands to that supervisor over localhost;
//   3. keep every run's evidence under target/verify-braid/<run-id>/.

import { spawn, spawnSync } from "node:child_process";
import { closeSync, existsSync, openSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import process from "node:process";

import {
  SESSION_FILE,
  SERVER_ENTRY,
  DRIVER_ROOT,
  REPO_ROOT,
  ensureDir,
  health,
  pidAlive,
  printJson,
  readSession,
  removeSession,
  sendCommand,
  shutdown,
  tailLines,
  writeSession,
} from "./shared.mjs";

const BOOLEAN_FLAGS = new Set([
  "allowStale",
  "aria",
  "build",
  "exact",
  "firstRun",
  "fullPage",
  "headed",
  "help",
  "json",
  "keepEnv",
  "live",
  "meta",
  "noVideo",
  "skipFreshnessCheck",
]);

const COMMANDS = new Set([
  "doctor",
  "start",
  "status",
  "cleanup",
  "suite",
  "open",
  "reload",
  "snapshot",
  "screenshot",
  "click",
  "type",
  "press",
  "send",
  "wait-settle",
  "wait-thread-idle",
  "wait-text",
  "assert",
  "eval",
  "api",
  "console",
  "network-log",
  "new-thread",
  "select-project",
  "register-project",
  "open-settings",
]);

const HELP = `Usage: node scripts/verify-braid/control-braid.mjs <command> [options]

Session:
  doctor [--surface browser|desktop] [--build] [--json]
  start [--surface browser|desktop] [--project <name>] [--first-run] [--headed]
        [--live] [--keep-env] [--allow-stale] [--build] [--chrome <path>]
        [--project-path <dir>] [--no-video] [--json]
  status [--json]
  cleanup [--keep-env] [--json]
  suite [--surface browser|desktop] [-- <runner options>]

Observe:
  open [path]                 Navigate to the workbench (browser surface)
  reload                      Reload the current page
  snapshot                    Read the page accessibility tree
  screenshot [path] [--full-page]
  assert <js> [--message <text>]  Require a truthy JS expression
  eval <js>                   Evaluate JS in the page (inspect after a user path)
  api <same-origin path>      Read an authenticated JSON projection
  console [--limit N]
  network-log [--limit N]

Interact:
  click <selector> | --role <role> [--name <text>] [--exact] [--nth N]
  type <text> [--selector <sel> | --role <role> --name <text>]
  press <key>                 Playwright key chord, e.g. "Meta+K"
  send <text>                 Fill the composer and submit
  wait-settle                 Wait for the thread and network to settle
  wait-thread-idle
  wait-text <text>
  new-thread [--project <name>]
  select-project <name>
  register-project <name> [--path <dir>]
  open-settings [category]

Every interactive command appends a record to <evidence-dir>/evidence.jsonl and
returns its output as human text or JSON (--json). Cleanup finalizes video.webm
when a recording engine is available, converts video.gif when ffmpeg is on PATH,
and writes the original Braid E2E HTML report at <evidence-dir>/index.html
(embedding video.webm/video.gif in the report) alongside report.json. A session
passes only when it records at least one user-path interaction, at least one
screenshot under screenshots/, and no failed action/assertion; cleanup exits
non-zero otherwise. Pass --no-video to skip recording. The --help flag on the
root command is authoritative; runner options after "suite --" go to the
existing E2E runner unchanged.
`;

function camelCase(key) {
  return key.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase());
}

function parseArgv(argv) {
  const positional = [];
  const flags = {};
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--") {
      positional.push(...argv.slice(index + 1));
      break;
    }
    if (!arg.startsWith("--")) {
      positional.push(arg);
      continue;
    }
    const body = arg.slice(2);
    const equals = body.indexOf("=");
    const key = camelCase(equals >= 0 ? body.slice(0, equals) : body);
    if (BOOLEAN_FLAGS.has(key)) {
      flags[key] =
        equals >= 0 ? body.slice(equals + 1) !== "false" : true;
      continue;
    }
    if (equals >= 0) {
      flags[key] = body.slice(equals + 1);
      continue;
    }
    const value = argv[index + 1];
    if (value === undefined || value.startsWith("--")) {
      throw new Error(`--${key} requires a value`);
    }
    flags[key] = value;
    index += 1;
  }
  return { positional, flags };
}

function toNumber(value) {
  if (value === undefined || value === null || value === "") return undefined;
  const parsed = Number(value);
  if (!Number.isFinite(parsed)) throw new Error(`Expected a number, got ${value}`);
  return parsed;
}

function normalizeSurface(value) {
  const surface = value ?? "browser";
  if (surface !== "browser" && surface !== "desktop" && surface !== "all") {
    throw new Error(`Unknown surface "${surface}"; use browser, desktop or all`);
  }
  return surface;
}

function buildForSurface(surface) {
  if (surface === "desktop") {
    return buildDesktop();
  }
  return buildBrowser();
}

async function buildBrowser() {
  const { buildArtifacts } = await import("../e2e/env.js");
  buildArtifacts(REPO_ROOT);
}

async function buildDesktop() {
  const harness = await import("../../desktop/e2e/harness.mjs");
  harness.ensureBuild({ build: true });
}

async function doctorChecks(surface) {
  const checks = [];
  const add = (id, ok, detail) => checks.push({ id, ok: Boolean(ok), detail });

  add(
    "node",
    Number(process.versions.node.split(".")[0]) >= 20,
    `node ${process.version}`,
  );

  const git = spawnSync("git", ["--version"], { encoding: "utf8" });
  add(
    "git",
    git.status === 0,
    git.status === 0 ? git.stdout.trim() : git.stderr.trim() || "git missing",
  );

  const sqlite = spawnSync("sqlite3", ["-version"], { encoding: "utf8" });
  add(
    "sqlite3",
    sqlite.status === 0,
    sqlite.status === 0
      ? sqlite.stdout.trim().split(/\s+/)[0]
      : sqlite.stderr.trim() || "sqlite3 missing",
  );

  const require = createRequire(path.join(REPO_ROOT, "package.json"));
  try {
    const version = require("playwright-core/package.json").version;
    add("playwright-core", true, `playwright-core ${version}`);
  } catch (error) {
    add("playwright-core", false, String(error?.message ?? error));
  }

  const chromeCandidates = [
    process.env.BRAID_BROWSER_CHROME_PATH,
    process.env.BRAID_CHROME_PATH,
    process.platform === "darwin"
      ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
      : null,
    process.platform === "darwin"
      ? "/Applications/Chromium.app/Contents/MacOS/Chromium"
      : null,
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ].filter(Boolean);
  const chrome = chromeCandidates.find((candidate) => existsSync(candidate));
  add(
    "chrome",
    true,
    chrome
      ? `found ${chrome}`
      : "not prechecked; the host-managed Chromium discovery chooses the executable",
  );

  if (surface === "browser" || surface === "all") {
    try {
      const { locateArtifacts, freshnessReport } = await import(
        "../e2e/env.js"
      );
      const artifacts = locateArtifacts(REPO_ROOT);
      add("artifacts", true, artifacts.binary);
      const warnings = freshnessReport(REPO_ROOT, artifacts);
      add(
        "freshness",
        warnings.length === 0,
        warnings.length === 0 ? "fresh build artifacts" : warnings.join("; "),
      );
    } catch (error) {
      add("artifacts", false, String(error?.message ?? error));
      add("freshness", false, "artifacts unavailable, so freshness cannot be checked");
    }
  }

  if (surface === "desktop" || surface === "all") {
    try {
      const harness = await import("../../desktop/e2e/harness.mjs");
      const artifacts = harness.ensureBuild({ build: false });
      add("desktop-artifacts", true, artifacts.sidecar);
      const warnings = desktopFreshness(harness);
      add(
        "desktop-freshness",
        warnings.length === 0,
        warnings.length === 0 ? "fresh Electron artifacts" : warnings.join("; "),
      );
    } catch (error) {
      add("desktop-artifacts", false, String(error?.message ?? error));
      add("desktop-freshness", false, "desktop artifacts unavailable");
    }
  }

  const session = readSession();
  if (!session || session.stopped) {
    add("session", true, "no active session");
  } else if (!pidAlive(session.pid)) {
    add(
      "session",
      false,
      `stale session pid ${session.pid} (${session.runId}); run cleanup`,
    );
  } else {
    const live = await health(session, 2_000).catch((error) => ({
      ok: false,
      error: String(error?.message ?? error),
    }));
    add(
      "session",
      live.ok === true,
      live.ok === true
        ? `running ${session.runId}`
        : `stale session ${session.runId}; run cleanup (${live.error})`,
    );
  }

  return checks;
}

function desktopFreshness(harness) {
  const warnings = [];
  const dist = path.join(REPO_ROOT, "dist", "index.html");
  if (existsSync(dist)) {
    const webNewest = harness.newestMtime(path.join(REPO_ROOT, "src"), [
      ".ts",
      ".tsx",
      ".css",
    ]);
    const webBuilt = harness.newestMtime(path.join(REPO_ROOT, "dist"), [
      ".html",
      ".js",
      ".css",
    ]);
    if (webNewest > webBuilt) {
      warnings.push("dist/ is older than src/; rebuild before verifying");
    }
  }
  return warnings;
}

async function runDoctor(argv) {
  const { flags } = parseArgv(argv);
  const surface = normalizeSurface(flags.surface);
  if (flags.build) await buildForSurface(surface);
  const checks = await doctorChecks(surface);
  const ok = checks.every((check) => check.ok);
  const session = readSession();
  const sessionSummary = session
    ? {
        runId: session.runId,
        surface: session.surface,
        stopped: Boolean(session.stopped),
        evidenceDir: session.evidenceDir,
        pid: session.pid,
      }
    : null;
  if (flags.json) {
    printJson({ ok, surface, checks, session: sessionSummary });
  } else {
    for (const check of checks) {
      process.stdout.write(
        `${check.ok ? "PASS" : "FAIL"} ${check.id}: ${check.detail}\n`,
      );
    }
    process.stdout.write(`doctor: ${ok ? "OK" : "FAILED"} (${surface})\n`);
  }
  return ok ? 0 : 1;
}

function newRunId() {
  const stamp = new Date()
    .toISOString()
    .replace(/[-:]/g, "")
    .replace("T", "-")
    .replace(/\..*/, "");
  const random = Math.floor(Math.random() * 0xffff)
    .toString(16)
    .padStart(4, "0");
  return `${stamp}-${random}`;
}

async function waitForSession(child, logFile, timeoutMs = 150_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!pidAlive(child.pid)) {
      throw new Error(
        `session server exited before becoming ready.\n${tailLines(logFile, 60)}`,
      );
    }
    const session = readSession();
    if (
      session &&
      session.pid === child.pid &&
      !session.stopped &&
      session.port
    ) {
      const live = await health(session, 1_500).catch(() => ({ ok: false }));
      if (live.ok === true) return session;
    }
    await new Promise((resolve) => setTimeout(resolve, 120));
  }
  throw new Error(
    `timed out waiting for session server (${timeoutMs}ms).\n${tailLines(logFile, 60)}`,
  );
}

async function runStart(argv) {
  const { flags } = parseArgv(argv);
  const surface = normalizeSurface(flags.surface);
  if (surface === "all") throw new Error("start requires --surface browser or desktop");
  if (flags.build) await buildForSurface(surface);

  const current = readSession();
  if (current && !current.stopped && pidAlive(current.pid)) {
    const live = await health(current, 1_500).catch(() => ({ ok: false }));
    if (live.ok === true) {
      throw new Error(
        `session ${current.runId} is already running; run cleanup before starting another`,
      );
    }
  }
  if (current) removeSession();

  const runId = newRunId();
  const evidenceDir = flags.reportDir
    ? path.resolve(REPO_ROOT, flags.reportDir)
    : path.join(DRIVER_ROOT, runId);
  ensureDir(evidenceDir);
  const logFile = path.join(evidenceDir, "session.log");
  const logFd = openSync(logFile, "a");

  const args = [
    SERVER_ENTRY,
    "--run-id",
    runId,
    "--evidence-dir",
    evidenceDir,
    "--session-file",
    SESSION_FILE,
    "--surface",
    surface,
  ];
  const passThrough = [
    ["--headed", flags.headed],
    ["--live", flags.live],
    ["--keep-env", flags.keepEnv],
    ["--allow-stale", flags.allowStale],
    ["--skip-freshness-check", flags.skipFreshnessCheck || flags.allowStale],
    ["--first-run", flags.firstRun],
    ["--chrome", flags.chrome],
    ["--no-video", flags.noVideo],
    ["--project", flags.project],
    ["--project-path", flags.projectPath],
  ];
  for (const [flag, value] of passThrough) {
    if (value === undefined || value === false) continue;
    args.push(flag);
    if (value !== true) args.push(String(value));
  }

  const child = spawn(process.execPath, args, {
    cwd: REPO_ROOT,
    detached: true,
    stdio: ["ignore", logFd, logFd],
    env: { ...process.env },
  });
  closeSync(logFd);
  child.unref();

  try {
    const session = await waitForSession(child, logFile);
    const result = {
      ok: true,
      runId: session.runId,
      surface: session.surface,
      baseUrl: session.baseUrl ?? null,
      evidenceDir: session.evidenceDir,
      sessionFile: SESSION_FILE,
      logFile,
    };
    if (flags.json) printJson(result);
    else {
      process.stdout.write(`Session ready: ${result.runId}\n`);
      process.stdout.write(`  surface: ${result.surface}\n`);
      if (result.baseUrl) process.stdout.write(`  url: ${result.baseUrl}\n`);
      process.stdout.write(`  evidence: ${result.evidenceDir}\n`);
      process.stdout.write(`  log: ${result.logFile}\n`);
    }
    return 0;
  } catch (error) {
    try {
      process.kill(child.pid, "SIGTERM");
    } catch {
      // The child may already be gone.
    }
    throw error;
  }
}

async function runStatus(argv) {
  const { flags } = parseArgv(argv);
  const session = readSession();
  if (!session) {
    if (flags.json) printJson({ ok: true, running: false });
    else process.stdout.write("No verify-braid session.\n");
    return 0;
  }
  let running = false;
  let live = null;
  if (!session.stopped && pidAlive(session.pid)) {
    live = await health(session, 2_000).catch((error) => ({
      ok: false,
      error: String(error?.message ?? error),
    }));
    running = live.ok === true;
  }
  const payload = {
    ok: running,
    running,
    stopped: Boolean(session.stopped),
    stale: !running && !session.stopped,
    runId: session.runId,
    surface: session.surface,
    baseUrl: session.baseUrl ?? null,
    evidenceDir: session.evidenceDir,
    pid: session.pid,
    health: live,
  };
  if (flags.json) printJson(payload);
  else {
    process.stdout.write(
      `Session ${session.runId} (${session.surface}): ${
        running ? "running" : session.stopped ? "stopped" : "stale"
      }\n`,
    );
    process.stdout.write(`  evidence: ${session.evidenceDir}\n`);
    if (live && live.ok !== true) process.stdout.write(`  health: ${live.error}\n`);
  }
  return 0;
}

async function runCleanup(argv) {
  const { flags } = parseArgv(argv);
  const session = readSession();
  if (!session) {
    if (flags.json) printJson({ ok: true, cleaned: false, detail: "no session" });
    else process.stdout.write("No verify-braid session to clean up.\n");
    return 0;
  }
  if (session.stopped) {
    if (flags.json)
      printJson({ ok: true, cleaned: false, detail: "already stopped", session });
    else process.stdout.write(`Session ${session.runId} is already stopped.\n`);
    return 0;
  }
  if (!pidAlive(session.pid)) {
    writeSession({ ...session, stopped: true, stoppedAt: new Date().toISOString() });
    if (flags.json) printJson({ ok: true, cleaned: false, stale: true, session });
    else process.stdout.write(`Stale session ${session.runId} marked stopped.\n`);
    return 0;
  }

  let response = null;
  try {
    response = await shutdown(session, {
      keepEnv: Boolean(flags.keepEnv),
      timeoutMs: 60_000,
    });
  } catch (error) {
    response = { ok: false, error: String(error?.message ?? error) };
  }
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline && pidAlive(session.pid)) {
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  if (pidAlive(session.pid)) {
    try {
      process.kill(session.pid, "SIGTERM");
    } catch {
      // Best effort; the process may exit between the check and the signal.
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
    if (pidAlive(session.pid)) {
      try {
        process.kill(session.pid, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
  }
  const updated = { ...session, stopped: true, stoppedAt: new Date().toISOString() };
  writeSession(updated);
  const report = response?.report ?? null;
  const reportFailed = report?.status === "failed";
  const ok = response?.ok !== false && !reportFailed;
  const payload = {
    ok,
    cleaned: true,
    evidenceDir: session.evidenceDir,
    server: response,
  };
  if (flags.json) printJson(payload);
  else {
    process.stdout.write(
      `Session ${session.runId} cleaned up${response?.ok === false ? ` (server reported: ${response.error})` : ""}.\n`,
    );
    process.stdout.write(`Evidence preserved at ${session.evidenceDir}\n`);
    if (report?.html) process.stdout.write(`HTML report: ${report.html}\n`);
    if (report?.video) process.stdout.write(`Video: ${report.video}\n`);
    if (report?.gif) process.stdout.write(`GIF: ${report.gif}\n`);
    if (report) {
      process.stdout.write(
        `Verification: ${reportFailed ? "FAILED" : "PASSED"} (${report.actions} actions, ${report.screenshots} screenshots)\n`,
      );
      if (reportFailed && Array.isArray(report.reasons)) {
        for (const reason of report.reasons) process.stdout.write(`  - ${reason}\n`);
      }
    }
  }
  return ok ? 0 : 1;
}

function runSuite(argv) {
  let surface = "browser";
  const forwarded = [];
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--surface") {
      surface = normalizeSurface(argv[index + 1]);
      index += 1;
      continue;
    }
    if (arg.startsWith("--surface=")) {
      surface = normalizeSurface(arg.slice("--surface=".length));
      continue;
    }
    forwarded.push(arg);
  }
  const script =
    surface === "desktop"
      ? path.join(REPO_ROOT, "desktop", "e2e", "runner.mjs")
      : path.join(REPO_ROOT, "scripts", "e2e", "runner.js");
  const result = spawnSync(process.execPath, [script, ...forwarded], {
    cwd: REPO_ROOT,
    stdio: "inherit",
    env: process.env,
  });
  if (result.error) throw result.error;
  return result.status ?? 1;
}

function commandArgs(command, positional, flags) {
  const args = { ...flags };
  delete args.json;
  delete args.surface;
  delete args.build;
  delete args.reportDir;
  switch (command) {
    case "open":
      args.path = positional[0] ?? flags.path ?? "/";
      break;
    case "screenshot":
      args.path = positional[0] ?? flags.path;
      args.fullPage = Boolean(flags.fullPage);
      break;
    case "click":
      args.selector = positional[0] ?? flags.selector;
      args.nth = toNumber(flags.nth);
      break;
    case "type":
      args.text = positional.join(" ");
      args.nth = toNumber(flags.nth);
      break;
    case "press":
      args.key = positional[0] ?? flags.key;
      break;
    case "send":
      args.text = positional.join(" ");
      break;
    case "wait-text":
      args.text = positional.join(" ");
      break;
    case "assert":
      args.code = positional.join(" ");
      args.message = flags.message;
      break;
    case "eval":
      args.code = positional.join(" ");
      break;
    case "api":
      args.path = positional[0] ?? flags.path;
      break;
    case "console":
    case "network-log":
      args.limit = toNumber(flags.limit);
      break;
    case "wait-settle":
    case "wait-thread-idle":
      args.timeout = toNumber(flags.timeout);
      break;
    case "new-thread":
      args.project = positional[0] ?? flags.project;
      break;
    case "select-project":
      args.project = positional[0] ?? flags.project;
      break;
    case "register-project":
      args.name = positional[0] ?? flags.name;
      args.path = flags.path;
      break;
    case "open-settings":
      args.category = positional[0] ?? flags.category;
      break;
    default:
      break;
  }
  return args;
}

function humanSummary(command, payload) {
  const result = payload.result;
  if (command === "snapshot") {
    return result?.snapshot ?? "";
  }
  if (command === "screenshot") {
    return `${result?.path ?? ""}\n`;
  }
  if (command === "eval" || command === "api") {
    return `${JSON.stringify(result, null, 2)}\n`;
  }
  if (command === "console" || command === "network-log") {
    return `${JSON.stringify(result, null, 2)}\n`;
  }
  if (result && typeof result === "object" && "message" in result) {
    return `${result.message}\n`;
  }
  return `${JSON.stringify(result, null, 2)}\n`;
}

async function runRemote(command, argv) {
  const { positional, flags } = parseArgv(argv);
  if (flags.help) {
    process.stdout.write(HELP);
    return 0;
  }
  const session = readSession();
  if (!session || session.stopped) {
    throw new Error("No active verify-braid session. Run start first.");
  }
  if (!pidAlive(session.pid)) {
    throw new Error(
      `Session ${session.runId} is stale. Run cleanup and start a new session.`,
    );
  }
  const args = commandArgs(command, positional, flags);
  const payload = await sendCommand(session, command, args);
  if (flags.json) {
    printJson({ command, ...payload });
  } else if (payload.ok) {
    process.stdout.write(humanSummary(command, payload));
    if (command !== "screenshot" && payload.result?.evidence) {
      process.stdout.write(`evidence: ${payload.result.evidence}\n`);
    }
  }
  if (!payload.ok && !flags.json) {
    process.stderr.write(`FAILED ${command}: ${payload.error}\n`);
  }
  return payload.ok ? 0 : 1;
}

async function main() {
  const argv = process.argv.slice(2);
  if (argv.length === 0 || argv[0] === "--help" || argv[0] === "-h") {
    process.stdout.write(HELP);
    return 0;
  }
  const command = argv[0];
  const rest = argv.slice(1);
  if (!COMMANDS.has(command)) {
    throw new Error(`Unknown command "${command}". Run --help for the command list.`);
  }
  if (rest.includes("--help") || rest.includes("-h")) {
    process.stdout.write(HELP);
    return 0;
  }
  switch (command) {
    case "doctor":
      return runDoctor(rest);
    case "start":
      return runStart(rest);
    case "status":
      return runStatus(rest);
    case "cleanup":
      return runCleanup(rest);
    case "suite":
      return runSuite(rest);
    default:
      return runRemote(command, rest);
  }
}

main()
  .then((code) => {
    process.exitCode = code;
  })
  .catch((error) => {
    process.stderr.write(
      `control-braid: ${error instanceof Error ? error.message : String(error)}\n`,
    );
    process.exitCode = 2;
  });
