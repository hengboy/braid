#!/usr/bin/env node
// Live natural-language acceptance runner for the Braid built-in browser.
//
// Unlike the deterministic fake-provider suites under scripts/e2e, this runner
// executes real user prompts through a real provider and real managed Chromium.
// The test never calls browser MCP tools to drive the agent: the agent must
// decide to open the browser and request a human handoff itself. Playwright only
// performs the human actions (complete/cancel/extend, typing, switching threads,
// closing/opening tabs) and asserts host + UI state.

import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { homedir } from "node:os";
import path from "node:path";
import process from "node:process";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

import { chromium } from "playwright-core";

import { createSandbox } from "./e2e/env.js";
import {
  acceptedCommandData,
  DEFAULT_TIMEOUT,
  ensureProject,
  LONG_TIMEOUT,
  pairThroughUi,
  selectProject,
  submitViaForm,
  waitForThreadIdle,
  waitForWorkbench,
} from "./e2e/helpers.js";

const repoRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);
const PROJECT = "e2e-repo";
const ALL_BROWSER_SCENARIOS = [
  "handoff",
  "cancel",
  "timeout",
  "focus_input",
  "close_tab",
  "follow_toggle",
  "cross_thread_hint",
  "background_navigation",
];

function parseArgs(argv) {
  const options = {
    build: false,
    headed: false,
    keepEnv: false,
    keepOnFail: false,
    skipFreshnessCheck: false,
    provider: process.env.BRAID_LIVE_PROVIDER ?? "opencode",
    model: process.env.BRAID_LIVE_MODEL ?? "",
    permissionMode: process.env.BRAID_LIVE_PERMISSION_MODE ?? "full_access",
    scenario: process.env.BRAID_LIVE_SCENARIO ?? "all",
    reportDir:
      process.env.BRAID_LIVE_REPORT_DIR ??
      path.join(repoRoot, "target", "live-browser-acceptance"),
    chromePath: process.env.BRAID_CHROME_PATH ?? null,
    timeoutMs: Number(process.env.BRAID_LIVE_TIMEOUT_MS ?? 240_000),
    help: false,
  };
  for (let index = 2; index < argv.length; index += 1) {
    const arg = argv[index];
    const value = argv[index + 1];
    const take = () => {
      index += 1;
      return value ?? "";
    };
    switch (arg) {
      case "--":
        break;
      case "--build":
        options.build = true;
        break;
      case "--headed":
        options.headed = true;
        break;
      case "--keep-env":
        options.keepEnv = true;
        break;
      case "--keep-on-fail":
        options.keepOnFail = true;
        break;
      case "--skip-freshness-check":
        options.skipFreshnessCheck = true;
        break;
      case "--provider":
        options.provider = take();
        break;
      case "--provider=":
        options.provider = arg.slice("--provider=".length);
        break;
      case "--model":
        options.model = take();
        break;
      case "--permission-mode":
        options.permissionMode = take();
        break;
      case "--scenario":
        options.scenario = take();
        break;
      case "--report-dir":
        options.reportDir = take();
        break;
      case "--chrome":
        options.chromePath = take();
        break;
      case "--timeout-ms":
        options.timeoutMs = Number(take());
        break;
      case "--help":
      case "-h":
        options.help = true;
        break;
      default:
        if (arg.startsWith("--model=")) {
          options.model = arg.slice("--model=".length);
        } else if (arg.startsWith("--permission-mode=")) {
          options.permissionMode = arg.slice("--permission-mode=".length);
        } else if (arg.startsWith("--scenario=")) {
          options.scenario = arg.slice("--scenario=".length);
        } else if (arg.startsWith("--report-dir=")) {
          options.reportDir = arg.slice("--report-dir=".length);
        } else {
          throw new Error(`Unknown argument: ${arg}`);
        }
    }
  }
  return options;
}

function printHelp() {
  console.log(`Usage: node scripts/verify-agent-browser-live.mjs [flags]

  --provider <id>       Real provider id (default: opencode)
  --model <id>          Optional model id for new threads
  --permission-mode <m> Thread permission mode (default: full_access)
                        (full_access avoids unrelated tool approvals during
                        browser acceptance; supervised/auto_accept_edits also work)
  --scenario <ids>      Comma-separated scenario ids or "all"
                        (${ALL_BROWSER_SCENARIOS.join(", ")})
  --build               Rebuild web bundle and embedded braid binary first
  --headed              Run managed Chromium with a visible window
  --keep-env            Keep the sandbox directory after the run
  --keep-on-fail        Keep the sandbox directory when a scenario fails
  --skip-freshness-check
  --report-dir <dir>    Report root (default: target/live-browser-acceptance)
  --timeout-ms <ms>     Per-scenario timeout (default: 240000)
`);
}

function nowIso() {
  return new Date().toISOString();
}

function mkdirp(dir) {
  mkdirSync(dir, { recursive: true });
}

/** Seeds real provider config/auth into the isolated HOME used by the host. */
function seedLiveProviderHome(home, provider) {
  const realHome = homedir();
  const copyIfPresent = (source, target) => {
    if (!existsSync(source)) return false;
    mkdirp(path.dirname(target));
    cpSync(source, target, { recursive: true, force: true });
    return true;
  };
  if (provider === "opencode") {
    copyIfPresent(
      path.join(realHome, ".config", "opencode"),
      path.join(home, ".config", "opencode"),
    );
    copyIfPresent(
      path.join(realHome, ".local", "share", "opencode", "auth.json"),
      path.join(home, ".local", "share", "opencode", "auth.json"),
    );
  }
  // Optional other real providers: copy only small config/auth surfaces.
  copyIfPresent(
    path.join(realHome, ".codex", "auth.json"),
    path.join(home, ".codex", "auth.json"),
  );
  copyIfPresent(
    path.join(realHome, ".codex", "config.toml"),
    path.join(home, ".codex", "config.toml"),
  );
  copyIfPresent(
    path.join(realHome, ".claude", ".credentials.json"),
    path.join(home, ".claude", ".credentials.json"),
  );
  copyIfPresent(
    path.join(realHome, ".claude.json"),
    path.join(home, ".claude.json"),
  );
}

function startFixtureServer() {
  const hits = [];
  const sendHtml = (response, title, body) => {
    response.writeHead(200, {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
    });
    response.end(`<!doctype html>
<html>
<head><meta charset="utf-8"><title>${title}</title></head>
<body>
${body}
</body>
</html>`);
  };
  const server = createServer((request, response) => {
    const url = new URL(request.url ?? "/", "http://127.0.0.1");
    hits.push(url.pathname);
    switch (url.pathname) {
      case "/":
      case "/home":
        sendHtml(
          response,
          "Live Fixture Home",
          `<h1 id="home-heading">Live Fixture Home</h1>
<p>Natural-language browser acceptance fixture.</p>
<a href="/page2">Page Two</a>
<a href="/news">News</a>
<a href="/login">Login</a>`,
        );
        return;
      case "/login":
        sendHtml(
          response,
          "Live Fixture Login",
          `<h1>Sign in</h1>
<form id="login-form">
  <label>Username <input id="username" name="username" autocomplete="username"></label>
  <label>Password <input id="password" name="password" type="password" autocomplete="current-password"></label>
  <button id="login-button" type="submit">Sign in</button>
</form>
<script>
document.getElementById('login-form').addEventListener('submit', (event) => {
  event.preventDefault();
  window.location.href = '/products';
});
</script>`,
        );
        return;
      case "/products":
        sendHtml(
          response,
          "Live Fixture Products",
          `<h1 id="products-heading">Products</h1>
<p id="signed-in">Signed in successfully</p>`,
        );
        return;
      case "/page2":
        sendHtml(
          response,
          "Live Fixture Page Two",
          `<h1>Live Fixture Page Two</h1>
<a href="/home">Home</a>`,
        );
        return;
      case "/news":
        sendHtml(
          response,
          "Live Fixture News",
          `<h1>Live Fixture News</h1>
<ol>
  <li><a href="/article/1">Article One</a></li>
  <li><a href="/article/2">Article Two</a></li>
  <li><a href="/article/3">Article Three</a></li>
</ol>`,
        );
        return;
      case "/article/1":
        sendHtml(
          response,
          "Live Fixture Article One",
          `<h1>Article One</h1><p>First fixture article.</p><a href="/news">Back to news</a>`,
        );
        return;
      case "/article/2":
        sendHtml(
          response,
          "Live Fixture Article Two",
          `<h1>Article Two</h1><p>Second fixture article.</p><a href="/news">Back to news</a>`,
        );
        return;
      case "/article/3":
        sendHtml(
          response,
          "Live Fixture Article Three",
          `<h1>Article Three</h1><p>Third fixture article.</p><a href="/news">Back to news</a>`,
        );
        return;
      default:
        response.writeHead(404, { "content-type": "text/plain" });
        response.end("not found");
    }
  });
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      resolve({
        origin: `http://127.0.0.1:${port}`,
        port,
        hits,
        async close() {
          server.closeAllConnections?.();
          await new Promise((done) => server.close(() => done()));
        },
      });
    });
  });
}

function waitForDevToolsActivePort(profileDir, timeout = 30_000) {
  const portFile = path.join(profileDir, "DevToolsActivePort");
  return (async () => {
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
    throw new Error(`Timed out waiting for ${portFile}`);
  })();
}

function buildArtifacts() {
  console.log("Live E2E build: pnpm build");
  const web = spawnSync("pnpm", ["build"], {
    cwd: repoRoot,
    stdio: "inherit",
  });
  if (web.status !== 0) throw new Error("pnpm build failed");
  console.log("Live E2E build: cargo build -p braid-cli --locked");
  const cli = spawnSync("cargo", ["build", "-p", "braid-cli", "--locked"], {
    cwd: repoRoot,
    stdio: "inherit",
    env: { ...process.env, BRAID_REQUIRE_EMBEDDED_WEB_DIST: "1" },
  });
  if (cli.status !== 0) throw new Error("cargo build -p braid-cli failed");
}

const ACTIVE_PANEL =
  '[data-browser-tab-slot][data-browser-tab-active="true"] [data-browser-panel]';
const ATTENTION_PATTERN =
  /Agent is working in the browser|Agent 正在浏览器中工作/;

async function hostApi(host, token, method, urlPath, body) {
  const headers = {
    accept: "application/json",
    authorization: `Bearer ${token}`,
  };
  if (body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(`${host.baseUrl}${urlPath}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = null;
    }
  }
  if (!response.ok) {
    throw new Error(
      `${method} ${urlPath} failed: HTTP ${response.status} ${text}`,
    );
  }
  return data;
}

async function currentSelectedThreadId(page) {
  return page.evaluate(
    () =>
      document
        .querySelector('[data-thread-card][aria-current="true"]')
        ?.getAttribute("data-thread-id") ?? null,
  );
}

async function currentActiveBrowserSessionId(page) {
  return page.evaluate(
    (selector) =>
      document.querySelector(selector)?.getAttribute("data-browser-session-id") ??
      "",
    ACTIVE_PANEL,
  );
}

async function waitForActiveBrowserPanel(page, timeout = LONG_TIMEOUT) {
  const panel = page.locator(ACTIVE_PANEL);
  await panel.waitFor({ state: "visible", timeout });
  await page.waitForFunction(
    (selector) => {
      const element = document.querySelector(selector);
      return Boolean(
        element?.getAttribute("data-browser-session-id") &&
          element.querySelector('input[aria-label="Address bar"]'),
      );
    },
    ACTIVE_PANEL,
    { timeout },
  );
  return panel;
}

async function waitForCondition(predicate, message, timeout = LONG_TIMEOUT) {
  const deadline = Date.now() + timeout;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      const value = await predicate();
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    await delay(150);
  }
  const suffix = lastError ? ` (${lastError.message})` : "";
  throw new Error(`${message}${suffix}`);
}

async function openBrowserPanelManually(page) {
  const panel = page.locator(ACTIVE_PANEL);
  if (await panel.isVisible().catch(() => false)) return panel;
  const shortcut = page.locator(
    '[data-testid="session-context-shortcut-browser"]',
  );
  if (await shortcut.isVisible().catch(() => false)) {
    await shortcut.click();
    await waitForActiveBrowserPanel(page);
    return page.locator(ACTIVE_PANEL);
  }
  await page.keyboard.press("Control+k");
  const dialog = page.getByRole("dialog", { name: "Command palette" });
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  const search = dialog.getByRole("combobox", { name: "Search commands" });
  await search.fill("Open Browser");
  const option = dialog
    .getByRole("option")
    .filter({ hasText: "Open Browser" })
    .first();
  await option.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await option.click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  await panel.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return panel;
}

async function findManagedPage(browserInstance, predicate, timeout = 45_000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    for (const context of browserInstance.contexts()) {
      for (const managedPage of context.pages()) {
        try {
          if (predicate(managedPage.url())) return managedPage;
        } catch {
          // Navigating/detached target; retry.
        }
      }
    }
    await delay(150);
  }
  return null;
}

async function closeProjectSessions(host, token, spaceId) {
  if (!spaceId) return;
  const data = await hostApi(
    host,
    token,
    "GET",
    `/api/browser/sessions?space_id=${encodeURIComponent(spaceId)}`,
  ).catch(() => null);
  for (const session of data?.sessions ?? []) {
    if (session.status === "closed") continue;
    await hostApi(
      host,
      token,
      "DELETE",
      `/api/browser/sessions/${encodeURIComponent(session.session_id)}`,
    ).catch(() => {});
  }
}

async function main() {
  const options = parseArgs(process.argv);
  if (options.help) {
    printHelp();
    process.exit(0);
  }
  const selectedIds =
    options.scenario === "all"
      ? ALL_BROWSER_SCENARIOS
      : options.scenario
          .split(",")
          .map((item) => item.trim())
          .filter(Boolean);
  for (const id of selectedIds) {
    if (!ALL_BROWSER_SCENARIOS.includes(id)) {
      throw new Error(
        `Unknown scenario "${id}". Available: ${ALL_BROWSER_SCENARIOS.join(", ")}`,
      );
    }
  }
  // Never inherit the outer Braid workspace's project/thread/token/plugin
  // environment into the isolated live-acceptance host or its provider child.
  for (const key of Object.keys(process.env)) {
    if (key.startsWith("BRAID_")) {
      delete process.env[key];
    }
  }
  if (options.build) buildArtifacts();

  const runId = new Date()
    .toISOString()
    .replace(/[-:]/g, "")
    .replace(/\..*/, "");
  const reportDir = path.join(options.reportDir, runId);
  const shotsDir = path.join(reportDir, "screenshots");
  mkdirp(shotsDir);

  const sandbox = await createSandbox({
    repoRoot,
    skipFreshnessCheck: options.skipFreshnessCheck,
    keepEnv: options.keepEnv,
    keepOnFail: options.keepOnFail,
    live: true,
  });
  let host = null;
  let browserInstance = null;
  let local = null;
  const report = {
    schema: "braid-live-browser-acceptance.v1",
    runId,
    startedAt: nowIso(),
    provider: options.provider,
    model: options.model || null,
    headed: options.headed,
    scenarios: [],
    status: "running",
  };
  let exitCode = 0;
  try {
    seedLiveProviderHome(sandbox.home, options.provider);
    const runnerToken = randomBytes(32).toString("hex");
    const hostEnv = {
      BRAID_AUTH_TOKEN: runnerToken,
      BRAID_BROWSER_LOOPBACK_CDP: "1",
      // The runner may be launched from inside Braid itself, whose installed
      // plugins directory can lag the source tree; keep the host on this repo.
      BRAID_PLUGINS_DIR: path.join(repoRoot, "plugins"),
    };
    if (options.chromePath) {
      if (!existsSync(options.chromePath)) {
        throw new Error(`Chrome not found: ${options.chromePath}`);
      }
      hostEnv.BRAID_BROWSER_CHROME_PATH = options.chromePath;
    }
    host = await sandbox.startHost({
      name: "primary",
      extraEnv: hostEnv,
    });
    await host.ready();
    sandbox.primaryHost = host;
    console.log(`Live host: ${host.baseUrl}`);
    const api = (method, urlPath, body) =>
      hostApi(host, runnerToken, method, urlPath, body);

    // Separate Playwright-attached managed Chromium space/session.
    const runnerSpace = (
      await api("POST", "/api/browser/spaces", {
        project_id: null,
        name: "Live Playwright Driver",
        display_mode: options.headed ? "headful" : "headless",
      })
    ).space;
    await api("POST", "/api/browser/sessions", {
      space_id: runnerSpace.space_id,
      thread_id: null,
      url: "about:blank",
    });
    const runnerProfile = path.join(
      sandbox.home,
      ".braid",
      "browser-profiles",
      runnerSpace.profile_dir_name,
    );
    const { port, browserPath } =
      await waitForDevToolsActivePort(runnerProfile);
    const cdpUrl = `ws://127.0.0.1:${port}${browserPath}`;
    browserInstance = await chromium.connectOverCDP(cdpUrl);
    console.log(`Live browser: ${cdpUrl}`);

    local = await startFixtureServer();
    console.log(`Fixture server: ${local.origin}`);

    // Pair once and reuse the cookie in isolated contexts per scenario.
    const bootstrapContext = await browserInstance.newContext({
      viewport: { width: 1440, height: 900 },
      acceptDownloads: true,
    });
    await bootstrapContext.addInitScript(() => {
      try {
        const key = "braid.preferences";
        const raw = localStorage.getItem(key);
        const stored = raw ? JSON.parse(raw) : {};
        stored.agentSetup = {
          ...(stored.agentSetup ?? {}),
          completedAt: Date.now(),
        };
        localStorage.setItem(key, JSON.stringify(stored));
      } catch {
        // Ignore storage failures.
      }
    });
    const bootstrapPage = await bootstrapContext.newPage();
    await bootstrapPage.goto(host.baseUrl, { waitUntil: "networkidle" });
    await pairThroughUi(bootstrapPage, host.pairingCode);
    await waitForWorkbench(bootstrapPage);
    const bootstrapState = {
      projects: new Map(),
      tokens: new Map(),
    };
    const repo = await ensureProject(
      { state: bootstrapState, sandbox },
      bootstrapPage,
      { name: PROJECT, root: sandbox.repoRoot },
    );
    await selectProject(bootstrapPage, PROJECT);
    const storageState = await bootstrapContext.storageState();
    await bootstrapContext.close();

    let projectSpace = (
      await api(
        "GET",
        `/api/browser/spaces?project_id=${encodeURIComponent(repo.project_id)}`,
      )
    ).spaces?.[0];
    if (!projectSpace) {
      projectSpace = (
        await api("POST", "/api/browser/spaces", {
          project_id: repo.project_id,
          name: PROJECT,
          display_mode: options.headed ? "headful" : "headless",
        })
      ).space;
    }
    const freshSpace = (
      await api(
        "GET",
        `/api/browser/spaces/${encodeURIComponent(projectSpace.space_id)}`,
      )
    ).space;
    await api(
      "PATCH",
      `/api/browser/spaces/${encodeURIComponent(projectSpace.space_id)}/policy`,
      {
        policy: {
          ...freshSpace.policy,
          allowed_localhost_ports: [local.port],
        },
      },
    );
    const spaceId = projectSpace.space_id;

    async function listProjectSessions() {
      const data = await api(
        "GET",
        `/api/browser/sessions?space_id=${encodeURIComponent(spaceId)}`,
      );
      return data?.sessions ?? [];
    }

    async function beginSessionWatch() {
      return new Set(
        (await listProjectSessions()).map((session) => session.session_id),
      );
    }

    async function waitForNewSession(
      knownIds,
      predicate = () => true,
      timeout = options.timeoutMs,
    ) {
      return waitForCondition(
        async () => {
          const sessions = (await listProjectSessions())
            .filter(
              (session) =>
                !knownIds.has(session.session_id) &&
                session.status !== "closed",
            )
            .sort((a, b) => b.created_at - a.created_at);
          return sessions.find((session) => predicate(session)) ?? null;
        },
        "No new browser session was created for the prompt",
        timeout,
      );
    }

    async function waitForHandoffForSession(sessionId, predicate, timeout) {
      return waitForCondition(
        async () => {
          const response = await api(
            "GET",
            `/api/browser/sessions/${encodeURIComponent(sessionId)}/handoff`,
          ).catch(() => null);
          if (
            response?.handoff &&
            predicate(response.handoff, response, response.session)
          ) {
            return response;
          }
          return null;
        },
        `No handoff matched for session ${sessionId}`,
        timeout,
      );
    }

    async function createThread(title) {
      const page = await newScenarioPage();
      try {
        const data = await acceptedCommandData(page, "thread_create", {
          project_id: repo.project_id,
          title,
          provider: options.provider,
          model: options.model,
          reasoning_effort: null,
          permission_mode: options.permissionMode,
          interaction_mode: "normal",
        });
        const record = data !== null && typeof data === "object" ? data : {};
        const thread =
          typeof record.thread_id === "string" ? record : record.thread;
        if (!thread?.thread_id) {
          throw new Error(
            `thread_create("${title}") returned no thread id: ${JSON.stringify(data)}`,
          );
        }
        return thread.thread_id;
      } finally {
        await page.context().close();
      }
    }

    async function newScenarioPage() {
      const context = await browserInstance.newContext({
        viewport: { width: 1440, height: 900 },
        acceptDownloads: true,
        storageState,
      });
      await context.addInitScript(() => {
        try {
          const key = "braid.preferences";
          const raw = localStorage.getItem(key);
          const stored = raw ? JSON.parse(raw) : {};
          stored.agentSetup = {
            ...(stored.agentSetup ?? {}),
            completedAt: Date.now(),
          };
          localStorage.setItem(key, JSON.stringify(stored));
        } catch {
          // Ignore storage failures.
        }
      });
      const page = await context.newPage();
      await page.goto(host.baseUrl, { waitUntil: "networkidle" });
      await waitForWorkbench(page);
      await selectProject(page, PROJECT);
      return page;
    }

    async function openThread(page, threadId) {
      await page.reload({ waitUntil: "networkidle" });
      await waitForWorkbench(page);
      await selectProject(page, PROJECT);
      const card = page.locator(
        `[data-thread-card][data-thread-id="${threadId}"] > button`,
      );
      await card.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
      await card.click();
      await page.waitForFunction(
        (id) =>
          document
            .querySelector(`[data-thread-card][data-thread-id="${id}"]`)
            ?.getAttribute("aria-current") === "true",
        threadId,
        { timeout: LONG_TIMEOUT },
      );
      await page
        .getByRole("textbox", { name: "Message" })
        .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    }

    async function sendPrompt(page, prompt) {
      await submitViaForm(page, prompt);
    }

    async function browserNoticeCounts(page) {
      return {
        legacy: await page.getByText(ATTENTION_PATTERN).count(),
        inline: await page.getByTestId("browser-inline-notice").count(),
      };
    }

    const prompts = {
      handoff: `请用内置浏览器打开 ${local.origin}/login ，这个页面的登录必须由我本人完成，你不要输入任何账号密码或验证码。看到登录页后停下来叫我，登录完成后你再继续查看商品页。最多等我 2 分钟，如果我没完成就停下来告诉我。`,
      cancel: `请用内置浏览器打开 ${local.origin}/login ，登录必须由我本人完成，你不要替我输入。看到登录页后停下来叫我，最多等我 2 分钟。`,
      timeout: `请用内置浏览器打开 ${local.origin}/login ，登录必须由我本人完成，你不要替我输入。打开登录页后停下来叫我，最多等我 30 秒；30 秒内我没完成就结束等待并告诉我，不要继续操作。`,
      delayed: `先等 15 秒，然后用内置浏览器打开 ${local.origin}/home 并告诉我页面标题。`,
      closeTab: `请用内置浏览器打开 ${local.origin}/news ，依次点开前三条新闻，每篇停留 8 秒，最后把三条标题告诉我。中间不要关闭浏览器。`,
      home: `请用内置浏览器打开 ${local.origin}/home ，看看页面标题后告诉我。`,
      page2: `请新开一个浏览器标签页打开 ${local.origin}/page2 ，看看页面标题后告诉我。`,
      background: `请用内置浏览器打开 ${local.origin}/home ，然后再打开 ${local.origin}/page2 和 ${local.origin}/news ，最后告诉我三个页面的标题。`,
      backgroundNews: `请用内置浏览器打开 ${local.origin}/news ，依次点开前三条新闻，看完标题后回到列表，最后把三条标题告诉我。每打开一篇新闻停留 5 秒再继续。`,
    };

    let activeShotDir = shotsDir;
    const scenarioDefs = [
      {
        id: "handoff",
        title: "人工登录后一次点击交还 Agent",
        async run({ page, step, check }) {
          const threadId = await createThread("Live Handoff");
          await step("创建并打开会话", async () => {
            await openThread(page, threadId);
          });
          const knownSessions = await beginSessionWatch();
          await step("发送自然语言人工交接提示词", async () => {
            await sendPrompt(page, prompts.handoff);
          });
          const response = await step(
            "等待交接进入 waiting 且没有创建审批",
            async () => {
              const opened = await waitForNewSession(
                knownSessions,
                () => true,
                options.timeoutMs,
              );
              const waiting = await waitForHandoffForSession(
                opened.session_id,
                (handoff) => handoff.status === "waiting",
                options.timeoutMs,
              );
              const session = waiting.session;
              const approvals = await api("GET", "/api/browser/approvals");
              const forSession = (approvals?.approvals ?? []).filter(
                (approval) => approval.session_id === session.session_id,
              );
              check(
                forSession.length === 0,
                "request_human created a BrowserApproval card unexpectedly",
              );
              return waiting;
            },
          );
          const sessionId = response.session.session_id;
          await step("会话详情显示交接卡片与原因", async () => {
            const card = page.getByTestId("browser-handoff-card");
            await card.waitFor({ state: "visible", timeout: options.timeoutMs });
            const text = ((await card.textContent()) ?? "").trim();
            check(text.length > 0, "Handoff card has no reason/next-step text");
            const reason = String(response.handoff.reason ?? "").trim();
            if (reason) {
              check(
                text.includes(reason),
                `Handoff card does not show reason "${reason}": ${text}`,
              );
            }
          });
          await step("点击延长等待并验证截止时间增加", async () => {
            const before = response.handoff.expires_at;
            await page.getByRole("button", { name: "延长等待" }).click();
            await waitForCondition(
              async () => {
                const current = await api(
                  "GET",
                  `/api/browser/sessions/${encodeURIComponent(sessionId)}/handoff`,
                );
                return current?.handoff?.expires_at > before ? current : null;
              },
              "Extending handoff did not move expires_at",
            );
          });
          await step("人工完成登录页操作", async () => {
            const loginPage = await findManagedPage(
              browserInstance,
              (url) => url === `${local.origin}/login`,
            );
            if (!loginPage) {
              throw new Error(
                "Managed Chromium did not expose the fixture login page target",
              );
            }
            await loginPage.locator("#username").fill("demo-user");
            await loginPage.locator("#password").fill("demo-password");
            await loginPage.locator("#login-button").click();
            await loginPage.waitForURL(`${local.origin}/products`, {
              timeout: 15_000,
            });
          });
          await step("一次点击已完成并交还 Agent 继续", async () => {
            await page
              .getByRole("button", { name: "已完成，交还 Agent 继续" })
              .first()
              .click();
            const completed = await waitForHandoffForSession(
              sessionId,
              (handoff) => handoff.status === "completed",
              options.timeoutMs,
            );
            check(
              completed.lease?.status === "active" &&
                completed.lease?.owner_kind === "agent",
              "Completing handoff did not restore an active agent lease",
            );
            await page
              .getByTestId("browser-handoff-card")
              .waitFor({ state: "hidden", timeout: options.timeoutMs });
            await waitForThreadIdle(page, options.timeoutMs);
            const sessions = await api(
              "GET",
              `/api/browser/sessions?space_id=${encodeURIComponent(spaceId)}`,
            );
            const after = (sessions?.sessions ?? []).find(
              (item) => item.session_id === sessionId,
            );
            check(
              after?.url === `${local.origin}/products` ||
                local.hits.includes("/products"),
              "Agent did not continue to the products page after handoff",
            );
          });
        },
      },
      {
        id: "cancel",
        title: "取消人工交接",
        async run({ page, step, check }) {
          const threadId = await createThread("Live Cancel");
          await openThread(page, threadId);
          const knownSessions = await beginSessionWatch();
          await sendPrompt(page, prompts.cancel);
          const cancelSession = await waitForNewSession(
            knownSessions,
            () => true,
            options.timeoutMs,
          );
          const waiting = await waitForHandoffForSession(
            cancelSession.session_id,
            (handoff) => handoff.status === "waiting",
            options.timeoutMs,
          );
          const sessionId = waiting.session.session_id;
          await page
            .getByTestId("browser-handoff-card")
            .waitFor({ state: "visible", timeout: options.timeoutMs });
          await step("点击取消交接", async () => {
            await page.getByRole("button", { name: "取消交接" }).click();
            await waitForHandoffForSession(
              sessionId,
              (handoff) => handoff.status === "cancelled",
              options.timeoutMs,
            );
          });
          await step("确认无 active agent lease 且卡片消失", async () => {
            const lease = await api(
              "GET",
              `/api/browser/sessions/${encodeURIComponent(sessionId)}/lease`,
            );
            const active =
              lease?.lease?.status === "active" &&
              lease?.lease?.owner_kind === "agent";
            check(!active, "Cancel left an active agent lease behind");
            await page
              .getByTestId("browser-handoff-card")
              .waitFor({ state: "hidden", timeout: options.timeoutMs });
            await waitForThreadIdle(page, options.timeoutMs);
          });
        },
      },
      {
        id: "timeout",
        title: "等待人工超时",
        async run({ page, step, check }) {
          const threadId = await createThread("Live Timeout");
          await openThread(page, threadId);
          const knownSessions = await beginSessionWatch();
          await sendPrompt(page, prompts.timeout);
          const timeoutSession = await waitForNewSession(
            knownSessions,
            () => true,
            options.timeoutMs,
          );
          const waiting = await waitForHandoffForSession(
            timeoutSession.session_id,
            (handoff) => handoff.status === "waiting",
            options.timeoutMs,
          );
          const sessionId = waiting.session.session_id;
          await page
            .getByTestId("browser-handoff-card")
            .waitFor({ state: "visible", timeout: options.timeoutMs });
          await step("等待交接过期", async () => {
            await waitForHandoffForSession(
              sessionId,
              (handoff) => handoff.status === "expired",
              90_000,
            );
          });
          await step("确认超时后无 active lease 且卡片消失", async () => {
            const lease = await api(
              "GET",
              `/api/browser/sessions/${encodeURIComponent(sessionId)}/lease`,
            );
            const active =
              lease?.lease?.status === "active" &&
              lease?.lease?.owner_kind === "agent";
            check(!active, "Expired handoff still left an active agent lease");
            await page
              .getByTestId("browser-handoff-card")
              .waitFor({ state: "hidden", timeout: options.timeoutMs });
            await waitForThreadIdle(page, options.timeoutMs);
          });
        },
      },
      {
        id: "focus_input",
        title: "用户正在输入时不抢焦点",
        async run({ page, step, check }) {
          const threadId = await createThread("Live Focus Guard");
          await openThread(page, threadId);
          const textbox = page.getByRole("textbox", { name: "Message" });
          const knownSessions = await beginSessionWatch();
          await sendPrompt(page, prompts.delayed);
          await delay(150);
          await textbox.fill("我正在输入，不要抢走焦点");
          await step("等待 Agent 创建浏览器会话但不抢焦点且不出现提示", async () => {
            const session = await waitForNewSession(
              knownSessions,
              () => true,
              45_000,
            );
            check(
              Boolean(session.session_id),
              "Agent did not create a browser session",
            );
            await delay(1200);
            const counts = await browserNoticeCounts(page);
            check(
              counts.legacy === 0 && counts.inline === 0,
              "A browser notice appeared while the user was typing",
            );
            const activePanelCount = await page.locator(ACTIVE_PANEL).count();
            check(
              activePanelCount === 0,
              "Browser panel auto-opened while the composer had draft text",
            );
            check(
              ((await textbox.textContent()) ?? "").includes(
                "我正在输入，不要抢走焦点",
              ),
              "Composer draft text was lost while agent browser opened",
            );
            await page.screenshot({
              path: path.join(activeShotDir, "focus-input-clean.png"),
            });
          });
        },
      },
      {
        id: "close_tab",
        title: "关闭活跃 Agent 标签页不中断任务",
        async run({ page, step, check }) {
          const threadId = await createThread("Live Close Tab");
          await openThread(page, threadId);
          const knownSessions = await beginSessionWatch();
          await sendPrompt(page, prompts.closeTab);
          const session = await waitForNewSession(
            knownSessions,
            (item) => item.url === `${local.origin}/news` || item.title.includes("News"),
            options.timeoutMs,
          );
          const sessionId = session.session_id;
          await waitForActiveBrowserPanel(page);
          await waitForCondition(
            async () =>
              (await currentActiveBrowserSessionId(page)) === sessionId,
            "Agent's Browser tab was not focused in the current thread",
          );
          await step("关闭活跃 Agent 标签页", async () => {
            const titlePage = page
              .locator('[data-workbench-tab-kind="browser"] [role="tab"]')
              .filter({ hasText: /News|Fixture/i })
              .first();
            const tabSlot = titlePage.locator("..");
            const closeButton =
              tabSlot.locator('button[aria-label^="Close "]').last();
            if ((await closeButton.count()) > 0) {
              await closeButton.click();
            } else {
              const title = (await session.title) || "Live Fixture News";
              await page
                .getByRole("button", { name: `Close ${title}`, exact: true })
                .click();
            }
          });
          await step("确认宿主会话仍存活且不产生旧提示", async () => {
            await waitForCondition(async () => {
              const current = await api(
                "GET",
                `/api/browser/sessions?space_id=${encodeURIComponent(spaceId)}`,
              );
              return (current?.sessions ?? []).some(
                (item) =>
                  item.session_id === sessionId && item.status !== "closed",
              );
            }, "Closing the UI tab closed the host browser session");
            await delay(800);
            const counts = await browserNoticeCounts(page);
            check(
              counts.legacy === 0 && counts.inline === 0,
              "Closing the active agent tab created a browser notice",
            );
            check(
              (await page.locator(ACTIVE_PANEL).count()) === 0,
              "Closing the active agent tab reopened the browser without a notice",
            );
          });
          await step("Agent 继续完成且标签页保持关闭", async () => {
            await waitForThreadIdle(page, options.timeoutMs);
            check(
              (await page.locator(ACTIVE_PANEL).count()) === 0,
              "The detached agent tab reopened itself after the task finished",
            );
            const counts = await browserNoticeCounts(page);
            check(
              counts.legacy === 0 && counts.inline === 0,
              "A browser notice appeared after the detached task finished",
            );
          });
        },
      },
      {
        id: "follow_toggle",
        title: "Follow Agent 开关",
        async run({ page, step, check }) {
          const threadOne = await createThread("Live Follow Setup");
          await openThread(page, threadOne);
          await openBrowserPanelManually(page);
          const toggle = page.getByTestId("browser-follow-agent-toggle");
          await toggle.waitFor({ state: "visible", timeout: options.timeoutMs });
          await step("关闭 Follow Agent 后新会话不自动打开也不出现提示", async () => {
            if ((await toggle.getAttribute("aria-pressed")) !== "false") {
              await toggle.click();
            }
            check(
              (await page.evaluate(() =>
                localStorage.getItem("braid.browser.followAgent"),
              )) === "false",
              "Follow Agent preference was not persisted as false",
            );
            const threadTwo = await createThread("Live Follow Off");
            await openThread(page, threadTwo);
            const knownSessions = await beginSessionWatch();
            await sendPrompt(page, prompts.home);
            const session = await waitForNewSession(
              knownSessions,
              () => true,
              45_000,
            );
            check(
              Boolean(session.session_id),
              "Agent did not create a browser session with Follow off",
            );
            await delay(1200);
            const counts = await browserNoticeCounts(page);
            check(
              counts.legacy === 0 && counts.inline === 0,
              "Follow off created a browser notice in the new thread",
            );
            check(
              (await page.locator(ACTIVE_PANEL).count()) === 0,
              "Follow off still auto-opened/focused the browser",
            );
            await page.screenshot({
              path: path.join(activeShotDir, "follow-off-clean.png"),
            });
          });
          await step("重新开启 Follow Agent 后新会话自动打开一次", async () => {
            const threadTwo = await createThread("Live Follow Re-enable");
            await openThread(page, threadTwo);
            await openBrowserPanelManually(page);
            const enable = page.getByTestId("browser-follow-agent-toggle");
            await enable.waitFor({ state: "visible", timeout: options.timeoutMs });
            if ((await enable.getAttribute("aria-pressed")) !== "true") {
              await enable.click();
            }
            check(
              (await page.evaluate(() =>
                localStorage.getItem("braid.browser.followAgent"),
              )) === "true",
              "Follow Agent preference was not persisted as true",
            );
            const threadThree = await createThread("Live Follow On");
            await openThread(page, threadThree);
            const knownSessions = await beginSessionWatch();
            await sendPrompt(page, prompts.page2);
            const session = await waitForNewSession(
              knownSessions,
              () => true,
              45_000,
            );
            await waitForActiveBrowserPanel(page, options.timeoutMs);
            await waitForCondition(
              async () =>
                (await currentActiveBrowserSessionId(page)) ===
                session.session_id,
              "Follow on did not auto-open the new thread's browser session",
            );
          });
        },
      },
      makeTwoThreadScenario(
        "cross_thread_hint",
        "跨对话 Agent 活动不提示、不抢焦点",
        prompts.background,
      ),
      makeTwoThreadScenario(
        "background_navigation",
        "后台导航不切换当前对话",
        prompts.backgroundNews,
      ),
    ];

    function makeTwoThreadScenario(id, title, prompt) {
      return {
        id,
        title,
        async run({ page, step, check }) {
          const threadA = await createThread(`Live A ${id}`);
          const threadB = await createThread(`Live B ${id}`);
          await openThread(page, threadB);
          const knownSessions = await beginSessionWatch();
          await sendPrompt(page, prompt);
          await step("发送后立刻切回对话 A", async () => {
            const cardA = page.locator(
              `[data-thread-card][data-thread-id="${threadA}"] > button`,
            );
            await cardA.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await cardA.click();
            await page.waitForFunction(
              (wanted) =>
                document
                  .querySelector('[data-thread-card][aria-current="true"]')
                  ?.getAttribute("data-thread-id") === wanted,
              threadA,
              { timeout: LONG_TIMEOUT },
            );
          });
          const session = await step(
            "等待对话 B 的 Agent 创建浏览器会话",
            async () => {
              const created = await waitForNewSession(
                knownSessions,
                () => true,
                60_000,
              );
              check(
                Boolean(created.session_id),
                "Thread B agent did not create a browser session",
              );
              return created;
            },
          );
          await step("对话 A 始终保持选中且不出现任何浏览器提示", async () => {
            await delay(2500);
            check(
              (await currentSelectedThreadId(page)) === threadA,
              "Agent browser activity switched the selected conversation",
            );
            const counts = await browserNoticeCounts(page);
            check(
              counts.legacy === 0 && counts.inline === 0,
              "Thread B browser activity leaked a notice into thread A",
            );
            check(
              (await page.locator(ACTIVE_PANEL).count()) === 0,
              "Thread B browser activity auto-opened a panel in thread A",
            );
            await page.screenshot({
              path: path.join(activeShotDir, `${id}-clean.png`),
            });
          });
          await step("手动进入对话 B 后自动打开并绑定其准确会话", async () => {
            const cardB = page.locator(
              `[data-thread-card][data-thread-id="${threadB}"] > button`,
            );
            await cardB.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await cardB.click();
            await waitForCondition(
              async () =>
                (await currentSelectedThreadId(page)) === threadB,
              "Selecting thread B did not switch to it",
            );
            await waitForActiveBrowserPanel(page, options.timeoutMs);
            await waitForCondition(
              async () =>
                (await currentActiveBrowserSessionId(page)) ===
                session.session_id,
              "Entering thread B did not open its queued browser session",
            );
            await waitForThreadIdle(page, options.timeoutMs);
          });
        },
      };
    }

    for (const scenario of scenarioDefs) {
      if (!selectedIds.includes(scenario.id)) continue;
      const scenarioDir = path.join(shotsDir, scenario.id);
      mkdirp(scenarioDir);
      const record = {
        id: scenario.id,
        title: scenario.title,
        status: "running",
        startedAt: nowIso(),
        steps: [],
        screenshots: [],
      };
      report.scenarios.push(record);
      const page = await newScenarioPage();
      const shotDir = scenarioDir;
      activeShotDir = scenarioDir;
      const step = async (name, fn) => {
        const entry = { name, status: "running", startedAt: nowIso() };
        record.steps.push(entry);
        try {
          const result = await fn();
          entry.status = "passed";
          entry.finishedAt = nowIso();
          return result;
        } catch (error) {
          entry.status = "failed";
          entry.finishedAt = nowIso();
          entry.error = String(error?.message ?? error);
          await page
            .screenshot({ path: path.join(shotDir, "failed.png") })
            .then(() => record.screenshots.push(`${scenario.id}/failed.png`))
            .catch(() => {});
          throw error;
        }
      };
      const check = (condition, message) => {
        if (!condition) {
          throw new Error(message);
        }
      };
      console.log(`\n[${scenario.id}] ${scenario.title}`);
      let scenarioTimer = null;
      try {
        await Promise.race([
          scenario.run({ page, step, check, api, threadId: null }),
          new Promise((_, reject) => {
            scenarioTimer = setTimeout(
              () => reject(new Error(`Scenario ${scenario.id} exceeded overall timeout`)),
              options.timeoutMs + 30_000,
            );
          }),
        ]);
        record.status = "passed";
      } catch (error) {
        record.status = "failed";
        record.error = {
          message: String(error?.message ?? error),
          stack: String(error?.stack ?? error),
        };
        console.log(`  FAILED: ${record.error.message}`);
        exitCode = 1;
      } finally {
        if (scenarioTimer) clearTimeout(scenarioTimer);
        record.finishedAt = nowIso();
        await page.context().close().catch(() => {});
        await closeProjectSessions(host, runnerToken, spaceId).catch(() => {});
        await delay(250);
      }
      console.log(`  ${record.status.toUpperCase()}`);
    }
    report.status = exitCode === 0 ? "passed" : "failed";
  } catch (error) {
    report.status = "failed";
    report.error = String(error?.stack ?? error);
    console.error(error);
    exitCode = 1;
  } finally {
    report.finishedAt = nowIso();
    await browserInstance?.close().catch(() => {});
    await local?.close().catch(() => {});
    await host?.stop({ force: true }).catch(() => {});
    if (exitCode !== 0) {
      sandbox.failed = true;
      report.hostLogTail = host?.logTail?.(80) ?? null;
    }
    await sandbox.cleanup().catch(() => {});
    mkdirp(reportDir);
    writeFileSync(
      path.join(reportDir, "report.json"),
      `${JSON.stringify(report, null, 2)}\n`,
    );
    writeReportMarkdown(path.join(reportDir, "report.md"), report);
    console.log(`\nReport: ${path.join(reportDir, "report.json")}`);
    console.log(`Markdown: ${path.join(reportDir, "report.md")}`);
    console.log(`Result: ${report.status.toUpperCase()}`);
    if (sandbox.root && options.keepEnv) {
      console.log(`Sandbox kept: ${sandbox.root}`);
    }
  }
  process.exitCode = exitCode;
}

function writeReportMarkdown(filePath, report) {
  const lines = [
    "# Live Agent-Browser Acceptance Report",
    "",
    `- Run: ${report.runId}`,
    `- Status: ${report.status.toUpperCase()}`,
    `- Provider: ${report.provider}${report.model ? ` / ${report.model}` : ""}`,
    `- Started: ${report.startedAt}`,
    `- Finished: ${report.finishedAt ?? ""}`,
    "",
    "| Scenario | Status | Steps | Error |",
    "| --- | --- | --- | --- |",
  ];
  for (const scenario of report.scenarios) {
    const passed = scenario.steps.filter((step) => step.status === "passed").length;
    const error = scenario.error?.message
      ? String(scenario.error.message).replace(/\|/g, "\\|").slice(0, 240)
      : "";
    lines.push(
      `| ${scenario.id} | ${scenario.status.toUpperCase()} | ${passed}/${scenario.steps.length} | ${error} |`,
    );
  }
  lines.push("");
  if (report.error) {
    lines.push("## Runner error", "", "```text", report.error, "```", "");
  }
  for (const scenario of report.scenarios) {
    lines.push(
      `## ${scenario.id} — ${scenario.status.toUpperCase()}`,
      "",
      scenario.title,
      "",
    );
    for (const step of scenario.steps) {
      lines.push(
        `- [${step.status === "passed" ? "x" : " "}] ${step.name}${step.error ? ` — ${step.error}` : ""}`,
      );
    }
    lines.push("");
  }
  writeFileSync(filePath, `${lines.join("\n")}\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
