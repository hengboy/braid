#!/usr/bin/env node
// Long-lived supervisor for one verify-braid run.
//
// It owns the sandbox, the real host / Electron app, the browser page and the
// evidence file, and exposes a tiny authenticated localhost command surface to
// control-braid.mjs. Keeping the supervisor alive is what lets separate CLI
// invocations drive the same page instead of creating a fresh sandbox per step.

import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  appendFileSync,
  chmodSync,
  copyFileSync,
  existsSync,
  readFileSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import process from "node:process";
import { setTimeout as delay } from "node:timers/promises";

import { chromium } from "playwright-core";

import { createSandbox } from "../e2e/env.js";
import { renderHtml } from "../e2e/html-reporter.js";
import { assembleReport, validateReport } from "../e2e/report-schema.js";
import {
  apiJson,
  chooseProject,
  createProjectThroughUi,
  LONG_TIMEOUT,
  openSettings,
  openSettingsCategory,
  pairThroughUi,
  projectByName,
  selectProject,
  startNewThread,
  submitViaForm,
  waitForBodyText,
  waitForThreadIdle,
  waitForWorkbench,
} from "../e2e/helpers.js";
import {
  REPO_ROOT,
  ensureDir,
  truncate,
  writeSession,
} from "./shared.mjs";

const BOOLEAN_OPTIONS = new Set([
  "allow-stale",
  "first-run",
  "headed",
  "keep-env",
  "live",
  "no-video",
  "skip-freshness-check",
]);

const VALUE_OPTIONS = new Set([
  "run-id",
  "evidence-dir",
  "session-file",
  "surface",
  "chrome",
  "project",
  "project-path",
]);

let options = null;
let surface = null;
let sandbox = null;
let host = null;
let browser = null;
let context = null;
let page = null;
let desktopApp = null;
let desktopHarness = null;
let browserSpace = null;
let baseUrl = null;
let cleaned = false;
let server = null;
let runId = null;
let evidenceDir = null;
let token = null;
let startedAt = Date.now();
let desktopArtifacts = null;
let sessionInfo = null;
let video = null;
let videoPath = null;
let gifPath = null;
let reportInfo = null;
let sandboxCleaned = false;
let sandboxKept = false;
let videoRawDir = null;
const consoleLogs = [];
const networkLog = [];
const MAX_DIAGNOSTICS = 600;
let screenshotCounter = 0;
const PROOF_INTERACTION_COMMANDS = new Set([
  "open",
  "reload",
  "click",
  "type",
  "press",
  "send",
  "new-thread",
  "select-project",
  "register-project",
  "open-settings",
]);

function log(message) {
  process.stderr.write(`[verify-braid ${runId ?? "starting"}] ${message}\n`);
}

function parseServerArgs(argv) {
  const parsed = {
    headed: false,
    live: false,
    keepEnv: false,
    allowStale: false,
    skipFreshnessCheck: false,
    firstRun: false,
    noVideo: false,
    chrome: null,
    project: null,
    projectPath: null,
    surface: "browser",
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (!arg.startsWith("--")) throw new Error(`Unexpected argument: ${arg}`);
    const equals = arg.indexOf("=");
    const key = equals >= 0 ? arg.slice(2, equals) : arg.slice(2);
    if (BOOLEAN_OPTIONS.has(key)) {
      parsed[toCamel(key)] = equals >= 0 ? arg.slice(equals + 1) !== "false" : true;
      continue;
    }
    if (!VALUE_OPTIONS.has(key)) throw new Error(`Unknown option: --${key}`);
    const value = equals >= 0 ? arg.slice(equals + 1) : argv[++index];
    if (value === undefined) throw new Error(`--${key} requires a value`);
    parsed[toCamel(key)] = value;
  }
  return parsed;
}

function toCamel(key) {
  if (key === "run-id") return "runId";
  if (key === "evidence-dir") return "evidenceDir";
  if (key === "session-file") return "sessionFile";
  if (key === "project-path") return "projectPath";
  return key.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase());
}

function redactUrl(raw) {
  try {
    const parsed = new URL(raw);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return `${parsed.origin}${parsed.pathname}`;
    }
    return `${parsed.protocol}${parsed.pathname ?? ""}`.slice(0, 160);
  } catch {
    return String(raw).slice(0, 160);
  }
}

function pushDiagnostic(list, entry) {
  list.push(entry);
  if (list.length > MAX_DIAGNOSTICS) list.shift();
}

function attachDiagnostics(targetPage) {
  targetPage.on("console", (message) => {
    pushDiagnostic(consoleLogs, {
      type: message.type(),
      text: truncate(message.text(), 2_000),
      at: new Date().toISOString(),
    });
  });
  targetPage.on("pageerror", (error) => {
    pushDiagnostic(consoleLogs, {
      type: "pageerror",
      text: truncate(String(error?.message ?? error), 2_000),
      at: new Date().toISOString(),
    });
  });
  targetPage.on("request", (request) => {
    pushDiagnostic(networkLog, {
      type: "request",
      method: request.method(),
      url: redactUrl(request.url()),
      at: new Date().toISOString(),
    });
  });
  targetPage.on("response", (response) => {
    pushDiagnostic(networkLog, {
      type: "response",
      method: response.request().method(),
      url: redactUrl(response.url()),
      status: response.status(),
      at: new Date().toISOString(),
    });
  });
  targetPage.on("requestfailed", (request) => {
    pushDiagnostic(networkLog, {
      type: "failed",
      method: request.method(),
      url: redactUrl(request.url()),
      error: request.failure()?.errorText ?? "request failed",
      at: new Date().toISOString(),
    });
  });
}

async function hostJson(targetBaseUrl, targetToken, method, urlPath, body) {
  const response = await fetch(`${targetBaseUrl}${urlPath}`, {
    method,
    headers: {
      accept: "application/json",
      authorization: `Bearer ${targetToken}`,
      ...(body === undefined ? {} : { "content-type": "application/json" }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`${method} ${urlPath} failed: HTTP ${response.status} ${text}`);
  }
  return text ? JSON.parse(text) : null;
}

async function waitForDevToolsActivePort(profileDir, timeout = 30_000) {
  const portFile = path.join(profileDir, "DevToolsActivePort");
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (existsSync(portFile)) {
      const [port, browserPath] = readFileSync(portFile, "utf8")
        .split(/\r?\n/)
        .map((line) => line.trim());
      if (/^\d+$/.test(port ?? "") && (browserPath ?? "").startsWith("/")) {
        return { port: Number(port), browserPath };
      }
    }
    await delay(100);
  }
  throw new Error(`Timed out waiting for ${portFile} from the managed Chromium.`);
}

async function seedOnboarded(targetContext) {
  const seedCodex = !options.live;
  await targetContext.addInitScript(
    ({ seedCodex: selectCodex }) => {
      if (location.protocol !== "http:" && location.protocol !== "https:") return;
      try {
        const key = "braid.preferences";
        const raw = window.localStorage.getItem(key);
        let stored = {};
        try {
          const parsed = raw ? JSON.parse(raw) : null;
          if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
            stored = parsed;
          }
        } catch {
          stored = {};
        }
        if (selectCodex) {
          const currentDefaults =
            stored.composerDefaults &&
            typeof stored.composerDefaults === "object" &&
            !Array.isArray(stored.composerDefaults)
              ? stored.composerDefaults
              : {};
          const sameCodex =
            currentDefaults.providerId === "codex" &&
            currentDefaults.modelId === "gpt-6-luna";
          stored.composerDefaults = {
            ...currentDefaults,
            providerId: "codex",
            modelId: "gpt-6-luna",
            reasoningEffort: sameCodex
              ? (currentDefaults.reasoningEffort ?? null)
              : null,
            permissionMode: currentDefaults.permissionMode ?? "supervised",
          };
        }
        const existing = stored.agentSetup;
        const setupComplete =
          existing &&
          typeof existing === "object" &&
          typeof existing.completedAt === "number" &&
          Number.isFinite(existing.completedAt) &&
          existing.completedAt > 0;
        if (!setupComplete) {
          stored.agentSetup = {
            ...(existing && typeof existing === "object" ? existing : {}),
            completedAt: Date.now(),
          };
        }
        window.localStorage.setItem(key, JSON.stringify(stored));
      } catch {
        // Blocked storage leaves the first-run gate at its default.
      }
    },
    { seedCodex },
  );
}

function resolveProjectPath(name, suppliedPath) {
  if (suppliedPath) return path.resolve(REPO_ROOT, suppliedPath);
  if (name === "e2e-repo") return sandbox.repoRoot;
  if (name === "e2e-plain") {
    if (!sandbox.plainRoot) {
      throw new Error(
        "This surface has no e2e-plain fixture; pass --project-path <dir>.",
      );
    }
    return sandbox.plainRoot;
  }
  throw new Error(
    `No built-in fixture for project "${name}"; pass --project-path <dir>.`,
  );
}

async function registerBrowserProject(name, suppliedPath) {
  if (!name) throw new Error("register-project requires a project name");
  const root = resolveProjectPath(name, suppliedPath);
  const existing = await projectByName(page, name);
  if (existing) {
    return { project: name, created: false, projectId: existing.project_id };
  }
  await createProjectThroughUi(page, name, root);
  const created = await projectByName(page, name);
  return { project: name, created: true, projectId: created?.project_id ?? null };
}

async function desktopApi(method, urlPath, body) {
  return page.evaluate(
    async ({ method: verb, url, payload }) => {
      const endpoint = await window.braidDesktop.getLocalHostEndpoint();
      const response = await fetch(`${endpoint.http_url}${url}`, {
        method: verb,
        headers: {
          authorization: `Bearer ${endpoint.session_token}`,
          ...(payload === undefined
            ? {}
            : { "content-type": "application/json" }),
        },
        body: payload === undefined ? undefined : JSON.stringify(payload),
      });
      const text = await response.text();
      if (!response.ok) {
        throw new Error(`${verb} ${url} HTTP ${response.status}: ${text}`);
      }
      return text ? JSON.parse(text) : null;
    },
    { method, url: urlPath, payload: body },
  );
}

async function desktopProjects() {
  const response = await desktopApi("GET", "/api/projects");
  return Array.isArray(response) ? response : (response.projects ?? []);
}

async function registerDesktopProject(name, suppliedPath) {
  if (!name) throw new Error("register-project requires a project name");
  const root = resolveProjectPath(name, suppliedPath);
  const existing = (await desktopProjects()).find((project) => project.name === name);
  if (existing) {
    return { project: name, created: false, projectId: existing.project_id };
  }
  await page.getByRole("button", { name: "Add project", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Add project" });
  await dialog.waitFor({ state: "visible", timeout: 15_000 });
  const newProject = dialog.getByRole("option", { name: "New project", exact: true });
  if (await newProject.isVisible().catch(() => false)) await newProject.click();
  await dialog
    .getByRole("button", { name: "Add existing project", exact: true })
    .click();
  await dialog.locator("#add-project-path").fill(root);
  await dialog
    .getByRole("button", { name: "Create project", exact: true })
    .click();
  await dialog.waitFor({ state: "hidden", timeout: 15_000 });
  return { project: name, created: true, projectId: null };
}

async function dismissDesktopSetup() {
  const setup = page.locator('[data-testid="agent-setup-page"]');
  await setup.waitFor({ state: "visible", timeout: 2_000 }).catch(() => undefined);
  if (!(await setup.isVisible().catch(() => false))) return;
  const skip = setup.getByRole("button", {
    name: "Start without an agent",
    exact: true,
  });
  if (await skip.isVisible().catch(() => false)) {
    await skip.click();
    await page
      .getByRole("button", { name: "Enter without an agent", exact: true })
      .click();
  } else {
    await setup.locator("footer button").last().click();
  }
  await setup.waitFor({ state: "hidden", timeout: 15_000 });
}

async function setupBrowserSession() {
  const logsDir = ensureDir(path.join(evidenceDir, "logs"));
  sandbox = await createSandbox({
    repoRoot: REPO_ROOT,
    keepEnv: options.keepEnv,
    live: options.live,
    logDir: logsDir,
    skipFreshnessCheck: options.skipFreshnessCheck || options.allowStale,
  });
  const freshnessWarnings = sandbox.freshnessWarnings;
  if (
    freshnessWarnings.length > 0 &&
    !options.allowStale &&
    !options.skipFreshnessCheck
  ) {
    await sandbox.cleanup();
    sandbox = null;
    throw new Error(
      `Stale build artifacts: ${freshnessWarnings.join("; ")}. Run doctor --build or pass --build.`,
    );
  }
  const runnerToken = randomBytes(32).toString("hex");
  const extraEnv = {
    BRAID_AUTH_TOKEN: runnerToken,
    BRAID_BROWSER_LOOPBACK_CDP: "1",
  };
  if (options.chrome) {
    if (!existsSync(options.chrome)) {
      throw new Error(`Chrome not found: ${options.chrome}`);
    }
    extraEnv.BRAID_BROWSER_CHROME_PATH = options.chrome;
  }
  host = await sandbox.startHost({ name: "primary", extraEnv });
  await host.ready();
  baseUrl = host.baseUrl;
  log(`host ready at ${baseUrl} (freshness warnings: ${freshnessWarnings.length})`);

  const spaceResponse = await hostJson(baseUrl, runnerToken, "POST", "/api/browser/spaces", {
    project_id: null,
    name: "Verify Braid Playwright",
    display_mode: options.headed ? "headful" : "headless",
  });
  const space = spaceResponse.space;
  const sessionResponse = await hostJson(baseUrl, runnerToken, "POST", "/api/browser/sessions", {
    space_id: space.space_id,
    thread_id: null,
    url: "about:blank",
  });
  const session = sessionResponse.session;
  const profileDir = path.join(
    sandbox.home,
    ".braid",
    "browser-profiles",
    space.profile_dir_name,
  );
  const { port, browserPath } = await waitForDevToolsActivePort(profileDir);
  const cdpUrl = `ws://127.0.0.1:${port}${browserPath}`;
  browser = await chromium.connectOverCDP(cdpUrl);
  browserSpace = { spaceId: space.space_id, token: runnerToken, sessionId: session.session_id };
  log(`managed Chromium connected over ${cdpUrl}`);

  if (!options.noVideo) {
    videoRawDir = ensureDir(path.join(evidenceDir, "videos", "raw"));
  }
  context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    acceptDownloads: true,
    ...(options.noVideo
      ? {}
      : {
          recordVideo: {
            dir: videoRawDir,
            size: { width: 1280, height: 800 },
          },
        }),
  });
  page = await context.newPage();
  if (!options.noVideo) {
    video = page.video();
    if (!video) log("video recording was requested but the page has no video object");
  }
  attachDiagnostics(page);
  if (!options.firstRun) await seedOnboarded(context);
  await page.goto(baseUrl, { waitUntil: "networkidle" });
  await pairThroughUi(page, host.pairingCode);
  await waitForWorkbench(page);
  if (options.project) {
    await registerBrowserProject(options.project, options.projectPath);
  }
}

async function setupDesktopSession() {
  if (options.live) {
    throw new Error(
      "Desktop verification uses deterministic provider shims; --live is only supported on the browser surface.",
    );
  }
  const harness = await import("../../desktop/e2e/harness.mjs");
  desktopHarness = harness;
  desktopArtifacts = harness.ensureBuild({ build: false });
  sandbox = await harness.createSandbox({ keepEnv: options.keepEnv });
  const launchOptions = {};
  if (!options.noVideo) {
    videoRawDir = ensureDir(path.join(evidenceDir, "videos", "raw"));
    launchOptions.recordVideo = {
      dir: videoRawDir,
      size: { width: 1280, height: 800 },
    };
  }
  const launched = await harness.launchElectron(
    sandbox,
    desktopArtifacts,
    launchOptions,
  );
  desktopApp = launched.app;
  page = launched.page;
  if (!options.noVideo) {
    video = page.video();
    if (!video) log("video recording was requested but the page has no video object");
  }
  attachDiagnostics(page);
  if (!options.firstRun) await dismissDesktopSetup();
  await waitForWorkbench(page);
  if (options.project) {
    await registerDesktopProject(options.project, options.projectPath);
  }
}

async function cleanupAll({ keepEnv = false } = {}) {
  if (cleaned) return;
  cleaned = true;
  try {
    if (surface === "browser") {
      if (context) await context.close().catch((error) => log(`context close: ${error.message}`));
      await finalizeVideo();
      if (browserSpace && baseUrl) {
        await hostJson(
          baseUrl,
          browserSpace.token,
          "DELETE",
          `/api/browser/spaces/${encodeURIComponent(browserSpace.spaceId)}`,
        ).catch((error) => log(`browser space delete skipped: ${error.message}`));
      }
      if (browser) await browser.close().catch(() => undefined);
    } else {
      if (desktopHarness && desktopApp) {
        await desktopHarness.closeElectron(desktopApp).catch(() => undefined);
      }
      await finalizeVideo();
    }
    if (sandbox) {
      if (keepEnv) sandbox.keepEnv = true;
      const result = await sandbox.cleanup();
      sandboxCleaned = Boolean(result?.cleaned ?? !(keepEnv || sandbox.keepEnv));
      sandboxKept = Boolean(result?.kept ?? (keepEnv || sandbox.keepEnv));
    } else {
      sandboxCleaned = true;
    }
  } catch (error) {
    log(`cleanup error: ${error instanceof Error ? error.stack : String(error)}`);
  }
  await convertVideoToGif();
  await writeSessionReport();
}

function nonEmptyFile(file) {
  try {
    return statSync(file).size > 0;
  } catch {
    return false;
  }
}

async function finalizeVideo() {
  if (!video) return;
  const destination = path.join(evidenceDir, "video.webm");
  let failure = null;
  try {
    await video.saveAs(destination);
  } catch (error) {
    failure = error;
  }
  if (!nonEmptyFile(destination)) {
    try {
      const raw = await video.path();
      if (raw && nonEmptyFile(raw)) {
        copyFileSync(raw, destination);
      }
    } catch {
      // The fallback path is best effort.
    }
  }
  if (nonEmptyFile(destination)) {
    videoPath = "video.webm";
  } else {
    try {
      unlinkSync(destination);
    } catch {
      // Nothing to remove.
    }
    log(
      `video finalize failed: ${failure instanceof Error ? failure.message : String(failure ?? "empty recording")}`,
    );
  }
  try {
    rmSync(path.join(evidenceDir, "videos", "raw"), {
      recursive: true,
      force: true,
    });
  } catch {
    // Best effort only.
  }
}

function findFfmpeg() {
  const candidates = [
    process.env.FFMPEG_PATH,
    "ffmpeg",
    "/opt/homebrew/bin/ffmpeg",
    "/usr/local/bin/ffmpeg",
    "/usr/bin/ffmpeg",
  ].filter(Boolean);
  for (const candidate of candidates) {
    const result = spawnSync(candidate, ["-version"], { encoding: "utf8" });
    if (result.status === 0) return candidate;
  }
  return null;
}

async function convertVideoToGif() {
  if (!videoPath) return;
  const input = path.join(evidenceDir, videoPath);
  if (!existsSync(input)) return;
  const ffmpeg = findFfmpeg();
  if (!ffmpeg) {
    log("ffmpeg not found; leaving video.webm without video.gif");
    return;
  }
  const output = path.join(evidenceDir, "video.gif");
  const filter =
    "fps=6,scale=720:-2:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=96[p];[s1][p]paletteuse=dither=bayer";
  const result = spawnSync(
    ffmpeg,
    ["-y", "-i", input, "-t", "60", "-vf", filter, "-loop", "0", output],
    { encoding: "utf8", timeout: 180_000 },
  );
  if (result.status === 0 && existsSync(output)) {
    gifPath = "video.gif";
  } else {
    log(
      `GIF conversion failed (exit ${result.status}): ${String(result.stderr ?? result.error ?? "").slice(-600)}`,
    );
  }
}

function describeAction(record) {
  const args = record.args ?? {};
  const detail = [];
  for (const key of [
    "path",
    "text",
    "selector",
    "role",
    "name",
    "key",
    "project",
    "category",
    "code",
  ]) {
    if (args[key] !== undefined && args[key] !== null && args[key] !== "") {
      detail.push(`${key}=${truncate(String(args[key]), 70)}`);
    }
  }
  return truncate(
    `${record.command}${detail.length > 0 ? ` ${detail.join(" ")}` : ""}`,
    180,
  );
}

function renderMediaSection() {
  if (!videoPath && !gifPath) return "";
  const blocks = [];
  if (videoPath) {
    blocks.push(
      `<figure style="margin:0"><figcaption style="margin-bottom:8px;font-size:14px;opacity:.85">WebM 录屏</figcaption><video controls autoplay muted loop playsinline preload="metadata" src="${videoPath}" style="width:100%;height:auto;border:1px solid rgba(128,128,128,.4);border-radius:8px;background:#000"></video></figure>`,
    );
  }
  if (gifPath) {
    blocks.push(
      `<figure style="margin:0"><figcaption style="margin-bottom:8px;font-size:14px;opacity:.85">GIF 动图</figcaption><img alt="Recorded verification GIF" src="${gifPath}" style="width:100%;height:auto;border:1px solid rgba(128,128,128,.4);border-radius:8px;background:#000" /></figure>`,
    );
  }
  return `      <section class="card" aria-label="验证录屏与动图" style="margin-bottom:16px">
        <div class="card-head">
          <h2>验证录屏与动图</h2>
          <span class="small muted">${videoPath ? videoPath : ""}${videoPath && gifPath ? " · " : ""}${gifPath ? gifPath : ""}</span>
        </div>
        <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:16px;padding:16px">
${blocks.join("\n")}
        </div>
      </section>`;
}

async function writeSessionReport() {
  try {
    const evidenceFile = path.join(evidenceDir, "evidence.jsonl");
    const records = existsSync(evidenceFile)
      ? readFileSync(evidenceFile, "utf8")
          .split(/\r?\n/)
          .filter(Boolean)
          .map((line) => {
            try {
              return JSON.parse(line);
            } catch {
              return null;
            }
          })
          .filter(Boolean)
      : [];
    const screenshots = [];
    const cases = [];
    let currentCase = null;
    let caseIndex = 0;
    let stepIndex = 0;
    let failedMessage = null;
    for (const record of records) {
      if (!currentCase || currentCase.steps.length >= 99) {
        caseIndex += 1;
        stepIndex = 0;
        currentCase = {
          id: `S00-C${String(caseIndex).padStart(2, "0")}`,
          title:
            caseIndex === 1
              ? `Ad-hoc verification actions (${surface})`
              : `Ad-hoc verification actions (${surface}) part ${caseIndex}`,
          tags: ["verify-braid", surface],
          status: "passed",
          startedAt: record.timestamp,
          durationMs: 0,
          steps: [],
          screenshots: [],
          error: null,
        };
        cases.push(currentCase);
      }
      stepIndex += 1;
      const stepId = `${currentCase.id}-S${String(stepIndex).padStart(2, "0")}`;
      const status = record.ok === false ? "failed" : "passed";
      const step = {
        id: stepId,
        title: describeAction(record),
        status,
        startedAt: record.timestamp,
        durationMs: Number(record.durationMs) || 0,
        screenshot: null,
        viewport: { width: 1440, height: 900 },
        assertions: [],
      };
      if (status === "failed") {
        const message = record.error || "command failed";
        step.error = { message, stack: message };
        currentCase.status = "failed";
        failedMessage = failedMessage ?? message;
        if (!currentCase.error) {
          currentCase.error = {
            message,
            stack: message,
            pageErrors: consoleLogs
              .filter((entry) => entry.type === "pageerror")
              .slice(-5)
              .map((entry) => entry.text),
            consoleErrors: consoleLogs
              .filter((entry) => entry.type === "error")
              .slice(-5)
              .map((entry) => entry.text),
            failedRequests: networkLog
              .filter((entry) => entry.type === "failed")
              .slice(-5)
              .map((entry) => `${entry.method} ${entry.url} — ${entry.error}`),
            hostLogTail: host?.logTail ? host.logTail(20) : "",
          };
        }
      }
      if (
        record.command === "screenshot" &&
        typeof record.screenshot === "string" &&
        record.screenshot.length > 0
      ) {
        const candidate = path.resolve(evidenceDir, record.screenshot);
        let reportPath = null;
        if (nonEmptyFile(candidate)) {
          const relative = path.relative(evidenceDir, candidate);
          if (relative.startsWith(`screenshots${path.sep}`)) {
            reportPath = relative.split(path.sep).join("/");
          } else {
            const destination = path.join(
              evidenceDir,
              "screenshots",
              path.basename(candidate),
            );
            ensureDir(path.dirname(destination));
            copyFileSync(candidate, destination);
            reportPath = `screenshots/${path.basename(candidate)}`;
          }
        }
        if (reportPath) {
          step.screenshot = reportPath;
          const shot = {
            id: stepId,
            stepId,
            caseId: currentCase.id,
            suiteId: "S00",
            title: step.title,
            path: reportPath,
            viewport: { width: 1440, height: 900 },
            takenAt: record.timestamp,
            status,
          };
          screenshots.push(shot);
          currentCase.screenshots.push(shot);
        }
      }
      currentCase.steps.push(step);
      currentCase.durationMs += Number(record.durationMs) || 0;
    }
    const interactionCount = records.filter(
      (record) =>
        record.ok !== false && PROOF_INTERACTION_COMMANDS.has(record.command),
    ).length;
    const evidenceProblems = [];
    if (records.length === 0) {
      evidenceProblems.push("no verification actions were recorded");
    }
    if (interactionCount === 0) {
      evidenceProblems.push(
        "no user-path interaction was executed (click/type/press/send/new-thread/reload/open/open-settings)",
      );
    }
    if (screenshots.length === 0) {
      evidenceProblems.push(
        "no screenshot was captured under the run screenshots directory",
      );
    }
    function pushEvidenceFailure(message) {
      if (!currentCase || currentCase.steps.length >= 99) {
        caseIndex += 1;
        currentCase = {
          id: `S00-C${String(caseIndex).padStart(2, "0")}`,
          title: `Evidence checks (${surface})`,
          tags: ["verify-braid", surface, "evidence"],
          status: "failed",
          startedAt: new Date().toISOString(),
          durationMs: 0,
          steps: [],
          screenshots: [],
          error: null,
        };
        cases.push(currentCase);
      }
      const stepId = `${currentCase.id}-S${String(currentCase.steps.length + 1).padStart(2, "0")}`;
      const step = {
        id: stepId,
        title: `Evidence check: ${message}`,
        status: "failed",
        startedAt: new Date().toISOString(),
        durationMs: 0,
        screenshot: null,
        viewport: { width: 1440, height: 900 },
        assertions: [],
        error: { message, stack: message },
      };
      currentCase.steps.push(step);
      currentCase.status = "failed";
      failedMessage = failedMessage ?? message;
      if (!currentCase.error) {
        currentCase.error = {
          message,
          stack: message,
          pageErrors: [],
          consoleErrors: [],
          failedRequests: [],
          hostLogTail: host?.logTail ? host.logTail(20) : "",
        };
      }
    }
    for (const problem of evidenceProblems) pushEvidenceFailure(problem);
    const suite = {
      id: "S00",
      title: `Verify Braid · ${surface} ad-hoc session`,
      description: "Actions recorded by verify-braid in an isolated sandbox.",
      feature: null,
      profile: `verify-braid-${surface}`,
      status: failedMessage ? "failed" : "passed",
      startedAt: new Date(startedAt).toISOString(),
      durationMs: Date.now() - startedAt,
      cases,
      screenshots,
    };
    const environment = {
      repoRoot: REPO_ROOT,
      node: process.version,
      platform: `${process.platform}-${process.arch}`,
      surface,
      browser: surface === "desktop" ? "electron" : "managed-chromium",
      providers: options.live ? "live-cli" : "deterministic-fake",
      sandbox: {
        cleaned: sandboxCleaned,
        kept: sandboxKept,
        root: sandbox?.root ?? null,
      },
      verifyBraid: {
        runId,
        surface,
        evidence: "evidence.jsonl",
        video: videoPath,
        gif: gifPath,
      },
    };
    const report = assembleReport({
      runId: `verify-${runId}`,
      startedAt: new Date(startedAt).toISOString(),
      finishedAt: new Date().toISOString(),
      environment,
      coverage: {
        manifestVersion: 0,
        features: [],
        total: 0,
        mapped: 0,
        missing: [],
      },
      suites: [suite],
      selfContained: false,
    });
    const problems = validateReport(report);
    if (problems.length > 0) log(`report schema warnings: ${problems.join("; ")}`);
    const reportJsonPath = path.join(evidenceDir, "report.json");
    writeFileSync(reportJsonPath, `${JSON.stringify(report, null, 2)}\n`);
    let html = renderHtml(report, {
      reportDir: evidenceDir,
      selfContained: false,
      title: "Verify Braid",
    });
    const media = renderMediaSection();
    if (media) {
      const marker = '      <div class="overview-grid">';
      html = html.includes(marker)
        ? html.replace(marker, `${media}\n${marker}`)
        : html.replace("</body>", `${media}\n</body>`);
    }
    const indexPath = path.join(evidenceDir, "index.html");
    writeFileSync(indexPath, html, "utf8");
    reportInfo = {
      html: indexPath,
      json: reportJsonPath,
      video: videoPath ? path.join(evidenceDir, videoPath) : null,
      gif: gifPath ? path.join(evidenceDir, gifPath) : null,
      status: suite.status,
      actions: records.length,
      screenshots: screenshots.length,
      reasons: evidenceProblems,
      interactionCount,
    };
    log(`HTML report written: ${indexPath}`);
  } catch (error) {
    log(`HTML report failed: ${error instanceof Error ? error.stack : String(error)}`);
  }
}

function assertPage() {
  if (!page) throw new Error("No page is available in this session.");
  return page;
}

function locatorFor(args) {
  const activePage = assertPage();
  const nth = Number.isInteger(args.nth) && args.nth >= 0 ? args.nth : 0;
  if (args.selector) return activePage.locator(args.selector).nth(nth);
  if (args.role) {
    return activePage
      .getByRole(args.role, {
        name: args.name,
        exact: Boolean(args.exact),
      })
      .nth(nth);
  }
  return null;
}

async function screenshotPathFor(requestedPath) {
  const screenshotsDir = path.join(evidenceDir, "screenshots");
  ensureDir(screenshotsDir);
  let target;
  if (!requestedPath) {
    screenshotCounter += 1;
    target = path.join(
      screenshotsDir,
      `${String(screenshotCounter).padStart(3, "0")}.png`,
    );
  } else {
    const raw = String(requestedPath);
    if (raw.startsWith("screenshots/")) {
      target = path.resolve(evidenceDir, raw);
    } else {
      target = path.join(screenshotsDir, path.basename(raw));
    }
    const relative = path.relative(screenshotsDir, target);
    if (relative.startsWith("..") || path.isAbsolute(relative)) {
      target = path.join(screenshotsDir, path.basename(raw));
    }
  }
  ensureDir(path.dirname(target));
  return target;
}

function relativeToEvidence(file) {
  const relative = path.relative(evidenceDir, file);
  return relative.startsWith("..") ? file : relative;
}

async function handleCommand(command, args = {}) {
  const activePage = assertPage();
  switch (command) {
    case "open": {
      if (surface === "desktop") {
        return {
          url: activePage.url(),
          note: "desktop starts on app://braid; use reload or click commands",
        };
      }
      const targetUrl = new URL(args.path ?? "/", baseUrl).toString();
      await activePage.goto(targetUrl, { waitUntil: "networkidle" });
      await waitForWorkbench(activePage);
      return { url: activePage.url(), title: await activePage.title() };
    }
    case "reload": {
      await activePage.reload({ waitUntil: "networkidle" });
      return { url: activePage.url(), title: await activePage.title() };
    }
    case "snapshot": {
      let snapshot;
      try {
        snapshot = await activePage.locator("body").ariaSnapshot({
          timeout: args.timeout ?? 10_000,
        });
      } catch {
        snapshot = await activePage.locator("body").innerText({
          timeout: args.timeout ?? 10_000,
        });
      }
      return { url: activePage.url(), title: await activePage.title(), snapshot };
    }
    case "screenshot": {
      const file = await screenshotPathFor(args.path);
      await activePage.screenshot({ path: file, fullPage: Boolean(args.fullPage) });
      return {
        path: file,
        evidencePath: relativeToEvidence(file),
        url: activePage.url(),
      };
    }
    case "click": {
      const locator = locatorFor(args);
      if (!locator) {
        throw new Error("click requires a selector or --role (optionally --name)");
      }
      await locator.waitFor({
        state: "visible",
        timeout: args.timeout ?? 10_000,
      });
      await locator.click();
      return {
        clicked: true,
        target: args.selector ?? `${args.role}${args.name ? ` "${args.name}"` : ""}`,
        url: activePage.url(),
      };
    }
    case "type": {
      const text = args.text ?? "";
      const locator = locatorFor(args);
      if (locator) {
        await locator.waitFor({
          state: "visible",
          timeout: args.timeout ?? 10_000,
        });
        await locator.fill(text);
      } else {
        await activePage.keyboard.type(text);
      }
      return { typed: text.length, target: locator ? "locator" : "focused element" };
    }
    case "press": {
      if (!args.key) throw new Error("press requires a key chord");
      await activePage.keyboard.press(args.key);
      return { pressed: args.key };
    }
    case "send": {
      if (!args.text) throw new Error("send requires message text");
      await submitViaForm(activePage, args.text, Boolean(args.meta));
      return { sent: true, text: args.text };
    }
    case "wait-settle": {
      const timeout = args.timeout ?? LONG_TIMEOUT;
      await activePage
        .waitForLoadState("networkidle", { timeout: Math.min(timeout, 10_000) })
        .catch(() => undefined);
      let threadIdle = null;
      const hasComposer = await activePage
        .getByRole("textbox", { name: "Message" })
        .isVisible()
        .catch(() => false);
      if (hasComposer) {
        threadIdle = true;
        await waitForThreadIdle(activePage, timeout).catch(() => {
          threadIdle = false;
        });
      }
      return { settled: true, threadIdle, url: activePage.url() };
    }
    case "wait-thread-idle": {
      await waitForThreadIdle(activePage, args.timeout ?? LONG_TIMEOUT);
      return { idle: true, url: activePage.url() };
    }
    case "wait-text": {
      if (!args.text) throw new Error("wait-text requires literal text");
      await waitForBodyText(activePage, args.text, args.timeout ?? LONG_TIMEOUT);
      return { found: true, text: args.text };
    }
    case "eval": {
      if (!args.code) throw new Error("eval requires a JavaScript expression");
      const value = await activePage.evaluate(
        (source) => {
          return (0, eval)(source);
        },
        args.code,
      );
      return { value };
    }
    case "assert": {
      if (!args.code) throw new Error("assert requires a JavaScript expression");
      const value = await activePage.evaluate(
        (source) => {
          return (0, eval)(source);
        },
        args.code,
      );
      if (!value) {
        throw new Error(
          args.message
            ? String(args.message)
            : `assertion failed: ${truncate(String(args.code), 200)}`,
        );
      }
      return { passed: true, value: value === true ? true : value };
    }
    case "api": {
      if (!args.path) throw new Error("api requires an authenticated path");
      if (surface === "desktop") return await desktopApi("GET", args.path);
      return await apiJson(activePage, args.path);
    }
    case "console": {
      const limit = args.limit ?? 100;
      return { entries: consoleLogs.slice(-limit) };
    }
    case "network-log": {
      const limit = args.limit ?? 100;
      return { entries: networkLog.slice(-limit) };
    }
    case "new-thread": {
      const textbox = await startNewThread(activePage, args.project);
      await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
      return { newThread: true, project: args.project ?? null };
    }
    case "select-project": {
      if (!args.project) throw new Error("select-project requires a project name");
      if (surface === "desktop") {
        const trigger = activePage.locator('button[aria-label="Project"]');
        if ((await trigger.count()) > 0) {
          await chooseProject(activePage, args.project);
        } else {
          await startNewThread(activePage, args.project);
        }
      } else {
        await selectProject(activePage, args.project);
      }
      return { selected: true, project: args.project };
    }
    case "register-project": {
      if (!args.name) throw new Error("register-project requires a project name");
      if (surface === "desktop") {
        return await registerDesktopProject(args.name, args.path);
      }
      return await registerBrowserProject(args.name, args.path);
    }
    case "open-settings": {
      if (args.category) await openSettingsCategory(activePage, args.category);
      else await openSettings(activePage);
      return { open: true, category: args.category ?? null };
    }
    default:
      throw new Error(`Unsupported command: ${command}`);
  }
}

function appendEvidence(record) {
  try {
    appendFileSync(
      path.join(evidenceDir, "evidence.jsonl"),
      `${JSON.stringify(record)}\n`,
    );
  } catch (error) {
    log(`evidence write failed: ${error.message}`);
  }
}

async function dispatch(command, args) {
  const started = Date.now();
  try {
    const result = await handleCommand(command, args);
    const record = {
      timestamp: new Date().toISOString(),
      command,
      args,
      ok: true,
      durationMs: Date.now() - started,
      resultSummary: truncate(result, 4_000),
    };
    if (command === "screenshot" && (result?.evidencePath || result?.path)) {
      record.screenshot = result.evidencePath ?? result.path;
    }
    appendEvidence(record);
    return { ok: true, result, evidence: "evidence.jsonl" };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    appendEvidence({
      timestamp: new Date().toISOString(),
      command,
      args,
      ok: false,
      durationMs: Date.now() - started,
      error: message,
    });
    return { ok: false, error: message, evidence: "evidence.jsonl" };
  }
}

function readBody(request) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    request.on("data", (chunk) => {
      size += chunk.length;
      if (size > 1024 * 1024) {
        reject(new Error("request body too large"));
        request.destroy();
        return;
      }
      chunks.push(chunk);
    });
    request.on("end", () => {
      try {
        const text = Buffer.concat(chunks).toString("utf8");
        resolve(text ? JSON.parse(text) : {});
      } catch (error) {
        reject(error);
      }
    });
    request.on("error", reject);
  });
}

function sendJson(response, status, payload) {
  const body = `${JSON.stringify(payload)}\n`;
  response.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(body),
  });
  response.end(body);
}

async function handleRequest(request, response) {
  if (request.headers["x-verify-braid-token"] !== token) {
    sendJson(response, 401, { ok: false, error: "unauthorized" });
    return;
  }
  if (request.method === "GET" && request.url === "/health") {
    sendJson(response, 200, {
      ok: true,
      pid: process.pid,
      runId,
      surface,
      baseUrl,
      uptimeMs: Date.now() - startedAt,
    });
    return;
  }
  if (request.method === "POST" && request.url === "/command") {
    try {
      const body = await readBody(request);
      const payload = await dispatch(body.command, body.args ?? {});
      sendJson(response, 200, payload);
    } catch (error) {
      sendJson(response, 400, {
        ok: false,
        error: String(error?.message ?? error),
      });
    }
    return;
  }
  if (request.method === "POST" && request.url === "/shutdown") {
    let body = {};
    try {
      body = await readBody(request);
    } catch {
      body = {};
    }
    await cleanupAll({ keepEnv: Boolean(body.keepEnv) });
    writeSession({
      ...readSessionPointer(),
      stopped: true,
      stoppedAt: new Date().toISOString(),
    });
    const payload = { ok: true, runId, evidenceDir, report: reportInfo };
    const text = `${JSON.stringify(payload)}\n`;
    response.writeHead(200, {
      "content-type": "application/json",
      "content-length": Buffer.byteLength(text),
      connection: "close",
    });
    response.end(text, () => {
      if (server) server.close();
      setTimeout(() => process.exit(0), 20);
    });
    return;
  }
  sendJson(response, 404, { ok: false, error: "not found" });
}

function readSessionPointer() {
  if (sessionInfo) return sessionInfo;
  try {
    return JSON.parse(readFileSync(options.sessionFile, "utf8"));
  } catch {
    return {
      runId,
      pid: process.pid,
      surface,
      evidenceDir,
      baseUrl,
    };
  }
}

async function main() {
  options = parseServerArgs(process.argv.slice(2));
  if (!options.runId || !options.evidenceDir || !options.sessionFile) {
    throw new Error("run-id, evidence-dir and session-file are required");
  }
  runId = options.runId;
  evidenceDir = ensureDir(path.resolve(options.evidenceDir));
  ensureDir(path.join(evidenceDir, "logs"));
  ensureDir(path.join(evidenceDir, "screenshots"));
  surface = options.surface;
  if (surface !== "browser" && surface !== "desktop") {
    throw new Error(`Unsupported surface: ${surface}`);
  }
  token = randomBytes(24).toString("hex");
  writeFileSync(path.join(evidenceDir, "evidence.jsonl"), "", { flag: "a" });

  if (surface === "browser") await setupBrowserSession();
  else await setupDesktopSession();

  server = createServer((request, response) => {
    handleRequest(request, response).catch((error) => {
      log(`request error: ${error?.stack ?? error}`);
      if (!response.headersSent) {
        sendJson(response, 500, { ok: false, error: String(error?.message ?? error) });
      }
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const port = server.address().port;
  startedAt = Date.now();
  const session = {
    runId,
    pid: process.pid,
    port,
    token,
    surface,
    evidenceDir,
    baseUrl,
    sandboxRoot: sandbox?.root ?? null,
    live: Boolean(options.live),
    headed: Boolean(options.headed),
    firstRun: Boolean(options.firstRun),
    startedAt: new Date().toISOString(),
    stopped: false,
  };
  sessionInfo = session;
  writeSession(session);
  if (existsSync(options.sessionFile)) chmodSync(options.sessionFile, 0o600);
  log(
    `ready: ${surface}${baseUrl ? ` at ${baseUrl}` : ""}; evidence=${evidenceDir}`,
  );
}

main().catch(async (error) => {
  log(`startup failed: ${error instanceof Error ? error.stack : String(error)}`);
  await cleanupAll().catch(() => undefined);
  process.exit(1);
});
