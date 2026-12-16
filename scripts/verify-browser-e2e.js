#!/usr/bin/env node
// Real browser E2E verification: pairs against a live braid serve (built dist), exercises
// every core workbench workflow with local Chrome via playwright-core, and captures screenshots.
// The host is a real Git/PTY host; provider turns are deterministic fake wrappers.

import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { chromium } from "playwright-core";

/** Whether new legacy threads must switch to the fake Codex model. */
let useDeterministicCodex = false;

const DEFAULT_TIMEOUT = 30_000;
const LONG_TIMEOUT = 90_000;

function fail(message) {
  throw new Error(message);
}

function check(condition, message) {
  if (!condition) fail(message);
}

function parseArgs(argv) {
  let screenshotDir = process.env.BRAID_E2E_SCREENSHOT_DIR ?? null;
  let legacy = process.env.BRAID_E2E_LEGACY === "1";
  for (let i = 2; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--screenshot-dir") {
      screenshotDir = argv[i + 1] ?? null;
      i += 1;
    } else if (arg.startsWith("--screenshot-dir=")) {
      screenshotDir = arg.slice("--screenshot-dir=".length);
    } else if (arg === "--legacy") {
      legacy = true;
    }
  }
  if (!screenshotDir) {
    screenshotDir = path.join(process.cwd(), "screenshots");
  }
  return { screenshotDir, legacy };
}

function findChromeExecutable() {
  if (process.env.BRAID_CHROME_PATH) {
    if (!existsSync(process.env.BRAID_CHROME_PATH)) {
      fail(
        `BRAID_CHROME_PATH does not exist: ${process.env.BRAID_CHROME_PATH}`,
      );
    }
    return process.env.BRAID_CHROME_PATH;
  }
  const candidates = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
    "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate)) return candidate;
  }
  fail(
    "No local Chrome/Chromium executable found. Set BRAID_CHROME_PATH to a local Chrome binary.",
  );
}

function ensureBuiltArtifacts(repoRoot) {
  const distIndex = path.join(repoRoot, "dist", "index.html");
  if (!existsSync(distIndex)) {
    fail(`Missing built web bundle: ${distIndex}. Run 'pnpm build' first.`);
  }
  const debugBin = path.join(repoRoot, "target", "debug", "braid");
  const releaseBin = path.join(repoRoot, "target", "release", "braid");
  if (existsSync(debugBin)) return debugBin;
  if (existsSync(releaseBin)) return releaseBin;
  fail(
    `Missing built braid binary (expected ${debugBin} or ${releaseBin}). Run 'cargo build -p braid-cli --locked' first.`,
  );
}

function parseServeBanner(lines) {
  let address = null;
  let code = null;
  for (const line of lines) {
    const trimmed = line.trim();
    const listeningPrefix = "braid listening on http://";
    if (trimmed.startsWith(listeningPrefix)) {
      address = trimmed.slice(listeningPrefix.length).trim();
    }
    const pairingPrefix = "pairing code: ";
    if (trimmed.startsWith(pairingPrefix)) {
      code = trimmed.slice(pairingPrefix.length).trim();
    }
  }
  return { address, code };
}

async function waitForServeReady(proc, bannerLines, timeoutMs) {
  const startedAt = Date.now();
  while (Date.now() - startedAt < timeoutMs) {
    const parsed = parseServeBanner(bannerLines);
    if (parsed.address && parsed.code) return parsed;
    if (proc.exitCode !== null) {
      fail(
        `braid serve exited early with code ${proc.exitCode}.\nCaptured output:\n${bannerLines.join("\n")}`,
      );
    }
    await delay(100);
  }
  fail(
    `Timed out waiting for braid serve banner (address/pairing code). Captured output:\n${bannerLines.join("\n")}`,
  );
}

function isOpaqueColor(value) {
  if (!value) return false;
  const lower = String(value).trim().toLowerCase();
  if (lower === "transparent") return false;
  const rgbaMatch = lower.match(/^rgba\(([^)]+)\)$/);
  if (rgbaMatch) {
    const parts = rgbaMatch[1].split(",").map((part) => part.trim());
    if (parts.length === 4) {
      const alpha = Number(parts[3]);
      if (!Number.isFinite(alpha) || alpha <= 0) return false;
    }
  }
  const hslaMatch = lower.match(/^hsla\(([^)]+)\)$/);
  if (hslaMatch) {
    const parts = hslaMatch[1].split(",").map((part) => part.trim());
    if (parts.length === 4) {
      const alpha = Number(parts[3]);
      if (!Number.isFinite(alpha) || alpha <= 0) return false;
    }
  }
  const oklchMatch = lower.match(/^oklch\(([^)]+)\)$/);
  if (oklchMatch) {
    const parts = oklchMatch[1]
      .split(/[\s/]+/)
      .map((part) => part.trim())
      .filter(Boolean);
    if (parts.length === 4) {
      const alphaToken = parts[3];
      let alpha = 1;
      if (alphaToken.endsWith("%"))
        alpha = Number(alphaToken.slice(0, -1)) / 100;
      else alpha = Number(alphaToken);
      if (!Number.isFinite(alpha) || alpha <= 0) return false;
    }
  }
  if (lower.startsWith("rgb(")) return true;
  if (lower.startsWith("hsl(")) return true;
  if (lower.startsWith("oklch(")) return true;
  if (/^#[0-9a-f]{3,8}$/i.test(lower)) {
    if (lower.length === 5) {
      const alphaHex = lower.slice(4, 5);
      const alpha = parseInt(alphaHex + alphaHex, 16) / 255;
      return alpha > 0;
    }
    if (lower.length === 9) {
      const alpha = parseInt(lower.slice(7, 9), 16) / 255;
      return alpha > 0;
    }
    return true;
  }
  return false;
}

function runGit(args, cwd) {
  const result = spawnSync("git", args, { cwd, encoding: "utf8" });
  if (result.status !== 0) {
    fail(
      `git ${args.join(" ")} failed in ${cwd}: ${result.stderr || result.stdout}`,
    );
  }
  return result.stdout.trim();
}

/** A throwaway Git repository whose many files force a second diff page. */
function createE2eGitRepo(name = "repo", parentRoot = tmpdir()) {
  const parent = mkdtempSync(path.join(parentRoot, "braid-e2e-git-"));
  const root = path.join(parent, name);
  mkdirSync(root);
  runGit(["init", "-b", "main"], root);
  runGit(["config", "user.email", "e2e@example.test"], root);
  runGit(["config", "user.name", "Braid E2E"], root);
  writeFileSync(path.join(root, "README.md"), "baseline\n");
  for (let i = 0; i < 30; i += 1) {
    writeFileSync(path.join(root, `page-${i}.txt`), `line ${i}\n`);
  }
  runGit(["add", "."], root);
  runGit(["commit", "-m", "baseline"], root);
  return root;
}

function createE2ePlainDir() {
  const root = mkdtempSync(path.join(tmpdir(), "braid-e2e-plain-"));
  writeFileSync(path.join(root, "notes.txt"), "plain directory\n");
  return root;
}

/**
 * Builds the deterministic provider shim shared by every profile. A per-run
 * control file switches the fake codex mode, including the delayed approval
 * variant the live-status and cross-host scenarios observe.
 */
function createFakeCliEnvironment(repoRoot, useLiveCli) {
  if (useLiveCli) {
    return {
      childPath: process.env.PATH ?? "",
      codexModeFile: null,
      ghCallsFile: null,
      setCodexMode: () => {},
    };
  }
  const fakeCodexScript = path.join(
    repoRoot,
    "crates",
    "braid-adapters",
    "tests",
    "fixtures",
    "fake_codex_app_server.mjs",
  );
  if (!existsSync(fakeCodexScript)) {
    fail(`Missing fake codex app-server fixture: ${fakeCodexScript}`);
  }
  const binDir = mkdtempSync(path.join(tmpdir(), "braid-e2e-bin-"));
  const controlDir = mkdtempSync(path.join(tmpdir(), "braid-e2e-control-"));
  const codexModeFile = path.join(controlDir, "codex-mode");
  writeFileSync(codexModeFile, "fast");
  // The forge pages must degrade to a per-project unavailable state on this
  // host instead of reading the operator's real GitHub account. The shim
  // fails every invocation and records the arguments it received.
  const ghCallsFile = path.join(controlDir, "gh-calls");
  writeFileSync(
    path.join(binDir, "gh"),
    [
      "#!/bin/sh",
      `printf '%s\\n' "$*" >> ${JSON.stringify(ghCallsFile)}`,
      "echo 'braid e2e: forge access is disabled' >&2",
      "exit 1",
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  const codex = JSON.stringify(fakeCodexScript);
  // A delayed copy of the fixture widens the Working window so the live
  // status badge can be observed deterministically; it is never written into
  // the worktree.
  const delayedCodex = path.join(binDir, "fake_codex_delayed.mjs");
  const delayedSource = readFileSync(fakeCodexScript, "utf8")
    .replace(
      "function handleTurnStart(id, params) {",
      "async function handleTurnStart(id, params) {",
    )
    .replace(
      '  if (env.FAKE_CODEX_APPROVAL === "1") {',
      '  if (env.FAKE_CODEX_APPROVAL === "1") {\n    await new Promise((resolve) => setTimeout(resolve, 700));',
    );
  writeFileSync(delayedCodex, delayedSource);
  const delayed = JSON.stringify(delayedCodex);
  const mode = JSON.stringify(codexModeFile);
  const shimLines = [
    "#!/bin/sh",
    `MODE=$(cat ${mode} 2>/dev/null || echo fast)`,
    'case " $*" in',
    `  *"--version"*|*"login"*) exec node ${codex} "$@" ;;`,
    "esac",
    'case "$MODE" in',
    `  approval) export FAKE_CODEX_APPROVAL=1; exec node ${delayed} "$@" ;;`,
    `  slow-approval) sleep 0.4; export FAKE_CODEX_APPROVAL=1; exec node ${delayed} "$@" ;;`,
    `  slow) sleep 0.4; exec node ${codex} "$@" ;;`,
    `  auth) export FAKE_CODEX_AUTH_ERROR=1; exec node ${codex} "$@" ;;`,
    `  long) export FAKE_CODEX_LONG=1; exec node ${codex} "$@" ;;`,
    `  *) exec node ${codex} "$@" ;;`,
    "esac",
  ];
  writeFileSync(path.join(binDir, "codex"), `${shimLines.join("\n")}\n`, {
    mode: 0o755,
  });
  const fakeClaudeScript = path.join(
    repoRoot,
    "crates",
    "braid-adapters",
    "tests",
    "fixtures",
    "fake_claude_cli.mjs",
  );
  if (existsSync(fakeClaudeScript)) {
    writeFileSync(
      path.join(binDir, "claude"),
      `#!/bin/sh\nexec node ${JSON.stringify(fakeClaudeScript)} "$@"\n`,
      { mode: 0o755 },
    );
  }
  return {
    childPath: `${binDir}:${process.env.PATH ?? ""}`,
    codexModeFile,
    ghCallsFile,
    setCodexMode: (value) => writeFileSync(codexModeFile, value),
  };
}
/** Isolated `~/.braid` data directory for one host of any profile. */
function createIsolatedHome(name, configText) {
  const home = mkdtempSync(path.join(tmpdir(), `braid-e2e-${name}-`));
  const dataDir = path.join(home, ".braid");
  mkdirSync(dataDir, { recursive: true });
  if (configText !== undefined) {
    writeFileSync(path.join(dataDir, "config.toml"), configText);
  }
  return home;
}

/**
 * Copies the compiled CLI into a directory without `dist/`, so the embedded web
 * client is the only SPA the host can serve.
 */
function stageBinary(binary, name) {
  const stageDir = mkdtempSync(path.join(tmpdir(), `braid-e2e-${name}-stage-`));
  const staged = path.join(stageDir, "braid");
  copyFileSync(binary, staged);
  chmodSync(staged, 0o755);
  return { stageDir, staged };
}

/** Starts a `braid serve` child and exposes its banner once both lines arrive. */
function startServe(binary, args, options) {
  const lines = [];
  const proc = spawn(binary, args, {
    cwd: options.cwd,
    env: options.env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const record = (chunk, prefix) => {
    const text = String(chunk);
    for (const line of text.split(/\r?\n/)) {
      if (line.length > 0) lines.push(prefix ? `[${prefix}] ${line}` : line);
    }
    process.stdout.write(`${prefix ? `[braid serve ${prefix}] ` : ""}${text}`);
  };
  proc.stdout.on("data", (chunk) => record(chunk));
  proc.stderr.on("data", (chunk) => record(chunk, "stderr"));
  let exitCode = null;
  proc.on("exit", (code) => {
    exitCode = code;
  });
  const ready = (timeout = DEFAULT_TIMEOUT) =>
    waitForServeReady(proc, lines, timeout);
  return {
    proc,
    lines,
    ready,
    get exitCode() {
      return exitCode;
    },
    async stop({ force = false } = {}) {
      if (proc.exitCode === null && proc.signalCode === null) {
        proc.kill(force ? "SIGKILL" : "SIGTERM");
        if (!force) {
          const deadline = Date.now() + 10_000;
          while (proc.exitCode === null && Date.now() < deadline) {
            await delay(100);
          }
        }
        if (proc.exitCode === null && proc.signalCode === null) {
          proc.kill("SIGKILL");
          await delay(200);
        } else if (force) {
          await delay(200);
        }
      }
    },
  };
}

/** Mints one pairing code through `braid pair` for the host's data directory. */
function mintPairingCode(binary, home) {
  const result = spawnSync(binary, ["pair"], {
    env: { ...process.env, HOME: home },
    encoding: "utf8",
    timeout: 20_000,
  });
  if (result.status !== 0) {
    fail(
      `braid pair failed with code ${result.status}: ${result.stderr || result.stdout}`,
    );
  }
  const match = /pairing code: (\S+)/.exec(result.stdout);
  if (!match) {
    fail(`braid pair did not print a pairing code: ${result.stdout}`);
  }
  return match[1];
}

/** Redeems a one-time pairing code for a device token held by the harness. */
async function redeemPairingCode(baseUrl, pairingCode, deviceName) {
  const response = await fetch(`${baseUrl}/api/auth/pair`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      pairing_code: pairingCode,
      device_name: deviceName,
    }),
  });
  if (!response.ok) {
    fail(`pairing redemption failed: HTTP ${response.status}`);
  }
  return response.json();
}

/** One authenticated JSON call issued by the harness itself, not the browser. */
async function harnessJson(baseUrl, token, method, urlPath, body) {
  const headers = { "content-type": "application/json" };
  if (token) headers.authorization = `Bearer ${token}`;
  const response = await fetch(`${baseUrl}${urlPath}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    fail(`${method} ${urlPath} failed: HTTP ${response.status}`);
  }
  return response.status === 204 ? null : response.json();
}

/** Picks a still-free loopback port so a host can be restarted on the same URL. */
async function freeLoopbackPort() {
  const { createServer } = await import("node:net");
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => {
        if (port === 0) reject(new Error("no free loopback port"));
        else resolve(port);
      });
    });
  });
}

/**
 * Sends one authenticated RPC over a fresh socket and resolves its result.
 * Used by the harness for actions no open page can perform (a host that is not
 * the active one).
 */
function harnessRpc(wsUrl, token, method, params, timeout = 20_000) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(wsUrl, ["braid.v1", `auth.${token}`]);
    const timer = setTimeout(() => {
      socket.close();
      reject(new Error(`harness RPC ${method} timed out`));
    }, timeout);
    socket.onopen = () => {
      socket.send(
        JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method: "session.hello",
          params: {
            client_name: "e2e-harness",
            protocol_version: 1,
            min_compatible_protocol: 1,
          },
        }),
      );
    };
    socket.onmessage = (event) => {
      const frame = JSON.parse(String(event.data));
      if (frame.id === 1 && frame.result) {
        socket.send(JSON.stringify({ jsonrpc: "2.0", id: 2, method, params }));
      } else if (frame.id === 2) {
        clearTimeout(timer);
        socket.close();
        if (frame.error) reject(new Error(frame.error.message));
        else resolve(frame.result);
      }
    };
    socket.onerror = () => {
      clearTimeout(timer);
      reject(new Error(`harness RPC ${method} socket error`));
    };
  });
}

/** Pairs the visible browser context through the pairing dialog. */
async function pairThroughUi(page, pairingCode) {
  const pairingInput = page.locator("#pairing-code");
  await pairingInput.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await pairingInput.fill(pairingCode);
  await page.getByRole("button", { name: "Pair" }).click();
  await page.waitForFunction(() => !document.querySelector("#pairing-code"), {
    timeout: DEFAULT_TIMEOUT,
  });
}

/** Asserts neither web storage area holds a token-like value. */
async function assertNoBrowserToken(page) {
  const storageSnapshot = await page.evaluate(() => {
    const result = { localStorage: {}, sessionStorage: {} };
    for (const [store, target] of [
      [window.localStorage, result.localStorage],
      [window.sessionStorage, result.sessionStorage],
    ]) {
      for (let index = 0; index < store.length; index += 1) {
        const key = store.key(index);
        if (key !== null) target[key] = store.getItem(key);
      }
    }
    return result;
  });
  const tokenLikePattern = /[A-Za-z0-9_-]{64,}/;
  const hex64Pattern = /^[0-9a-fA-F]{64}$/;
  for (const [storeName, store] of [
    ["localStorage", storageSnapshot.localStorage],
    ["sessionStorage", storageSnapshot.sessionStorage],
  ]) {
    for (const [key, value] of Object.entries(store)) {
      const strVal = String(value ?? "");
      check(
        !hex64Pattern.test(strVal) && !tokenLikePattern.test(strVal),
        `${storeName} contains token-like value under "${key}".`,
      );
    }
  }
}

/** Switches the desktop multi-host switcher to the row carrying `name`. */
async function selectHost(page, name) {
  const switcher = page.locator('section[data-testid="host-switcher"]');
  if (!(await switcher.isVisible())) {
    const trigger = page.locator('[aria-label^="Switch host:"]');
    if ((await trigger.count()) === 0 || !(await trigger.first().isVisible())) {
      // Thread detail hides the composer context bar; return to the No Project draft.
      await page
        .getByTestId("sidebar-toolbar")
        .getByRole("button", { name: "New Thread", exact: true })
        .click();
      const picker = page.getByRole("dialog", { name: "Choose project" });
      if (
        await picker
          .waitFor({ state: "visible", timeout: 3_000 })
          .then(() => true)
          .catch(() => false)
      ) {
        await picker
          .getByRole("option")
          .filter({ hasText: "No Project" })
          .first()
          .click();
        await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
      }
    }
    await page.locator('[aria-label^="Switch host:"]').first().click();
  }
  await switcher.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  const row = switcher.locator("li").filter({ hasText: name }).first();
  await row.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await row.locator("button").first().click();
  await switcher
    .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT })
    .catch(() => undefined);
  // Host name/readiness may be shown in composer status (no longer header capsule).
  await page.waitForFunction(
    (wanted) =>
      Array.from(
        document.querySelectorAll(
          '[aria-label^="Switch host:"], [data-testid="host-readiness-dot"]',
        ),
      ).some((el) =>
        (
          el.getAttribute("aria-label") ??
          el.parentElement?.textContent ??
          ""
        ).includes(wanted),
      ) || document.body.textContent?.includes(wanted) === true,
    name,
    { timeout: DEFAULT_TIMEOUT },
  );
}

/** Waits for one host row of the switcher to report `status`. */
async function waitForHostStatus(
  page,
  name,
  status,
  timeout = DEFAULT_TIMEOUT,
) {
  await page.waitForFunction(
    ({ hostName, wanted }) =>
      Array.from(
        document.querySelectorAll('section[data-testid="host-switcher"] li'),
      ).some(
        (row) =>
          row.textContent?.includes(hostName) === true &&
          row.textContent?.includes(wanted) === true,
      ),
    { hostName: name, wanted: status },
    { timeout },
  );
}

/** Reads the latest tray badge value the injected Tauri bridge recorded. */
async function trayBadge(page) {
  return page.evaluate(() => {
    const calls = window.__trayCalls ?? [];
    return calls.length === 0 ? undefined : calls[calls.length - 1];
  });
}

async function waitForTrayBadge(page, predicate, description, timeout) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const badge = await trayBadge(page);
    if (predicate(badge)) return badge;
    await delay(100);
  }
  fail(`Timed out waiting for tray badge: ${description}`);
}

/** Reads the last tray menu model the injected Tauri bridge recorded. */
async function trayMenu(page) {
  return page.evaluate(() => {
    const calls = window.__trayMenuCalls ?? [];
    return calls.length === 0 ? undefined : calls[calls.length - 1];
  });
}

async function waitForTrayMenu(page, predicate, description, timeout) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const model = await trayMenu(page);
    if (predicate(model)) return model;
    await delay(100);
  }
  fail(`Timed out waiting for tray menu: ${description}`);
}

/**
 * Measures one `approval_respond` round trip at the raw WebSocket frame
 * boundary of the page's own origin.
 */
async function measuredApprovalRoundTrip(page, timeout = 20_000) {
  return page.evaluate(
    (limit) =>
      new Promise((resolve, reject) => {
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("approval_respond round trip timed out"));
        }, limit);
        let startedAt = 0;
        let answered = false;
        const answer = (approval) => {
          if (answered) return;
          answered = true;
          startedAt = performance.now();
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 3,
              method: "approval_respond",
              params: {
                thread_id: approval.thread_id,
                approval_id: approval.approval_id,
                decision: {
                  outcome: "approved",
                  modified_input: null,
                  answer: null,
                },
              },
            }),
          );
        };
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e-mobile-timing",
                protocol_version: 1,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: "global_subscribe",
                params: {},
              }),
            );
          } else if (frame.id === 2 && frame.result) {
            const pending = (frame.result.pending_approvals ?? []).filter(
              (approval) => approval.status === "pending",
            );
            if (pending.length > 0) answer(pending[0]);
          } else if (
            frame.method === "braid.event" &&
            frame.event?.type === "approval_requested"
          ) {
            answer(frame.event.approval);
          } else if (frame.id === 3) {
            clearTimeout(timer);
            socket.close();
            if (frame.error) {
              reject(new Error(frame.error.message));
            } else {
              resolve({
                ms: performance.now() - startedAt,
                result: frame.result,
              });
            }
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("approval timing socket error"));
        };
      }),
    timeout,
  );
}

/**
 * Counts pending approvals from a fresh raw global snapshot on the page origin.
 */
async function rawPendingApprovalCount(page, timeout = 20_000) {
  return page.evaluate(
    (limit) =>
      new Promise((resolve, reject) => {
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("global snapshot timed out"));
        }, limit);
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e-snapshot",
                protocol_version: 1,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: "global_subscribe",
                params: {},
              }),
            );
          } else if (frame.id === 2) {
            clearTimeout(timer);
            socket.close();
            if (frame.error) reject(new Error(frame.error.message));
            else {
              resolve(
                (frame.result.pending_approvals ?? []).filter(
                  (approval) => approval.status === "pending",
                ).length,
              );
            }
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("global snapshot socket error"));
        };
      }),
    timeout,
  );
}

/** Opens Host settings and lists the paired devices through the UI. */
async function openDeviceSettings(page) {
  await page.getByRole("button", { name: "Settings" }).click();
  const dialog = page.getByRole("dialog", { name: "Settings" });
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/** Sets one project's auto-worktree policy through the Settings dialog. */
async function setAutoWorktree(page, projectName, enabled) {
  const dialog = await openDeviceSettings(page);
  const label = `Auto worktree for ${projectName}`;
  const checkbox = dialog.getByRole("checkbox", { name: label, exact: true });
  await checkbox.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  if ((await checkbox.isChecked()) !== enabled) {
    await checkbox.click();
  }
  await page.waitForFunction(
    ({ label, wanted }) => {
      const input = Array.from(
        document.querySelectorAll('input[type="checkbox"]'),
      ).find((candidate) => candidate.getAttribute("aria-label") === label);
      return input !== undefined && input.checked === wanted;
    },
    { label, wanted: enabled },
    { timeout: DEFAULT_TIMEOUT },
  );
  await dialog.getByRole("button", { name: "Done" }).click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
}

/** Waits until one directory listing shows the named entry. */
async function navigateRemoteDirectory(page, name) {
  const entry = page
    .locator('section[aria-label="Remote directories"] li button')
    .filter({ hasText: name })
    .first();
  await entry.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await entry.click();
}

/** Creates a project through the remote directory browser under an allowed root. */
async function createProjectViaRemoteBrowser(page, home, rootPath) {
  const dialog = await openExistingProjectDialog(page);
  await dialog.getByRole("button", { name: "Browse" }).click();
  const browserSection = page.locator(
    'section[aria-label="Remote directories"]',
  );
  await browserSection.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  // With one configured root the sandbox lists that root directly; with several
  // it lists a virtual root whose entries are the roots themselves.
  const rootEntry = page
    .locator('section[aria-label="Remote directories"] li button')
    .filter({ hasText: path.basename(home) })
    .first();
  if ((await rootEntry.count()) > 0) {
    await rootEntry.click();
  }
  for (const segment of path
    .relative(home, rootPath)
    .split(path.sep)
    .filter(Boolean)) {
    await navigateRemoteDirectory(page, segment);
  }
  await page.getByRole("button", { name: "Select this folder" }).click();
  const selected = await page.locator("#add-project-path").inputValue();
  check(
    selected === realpathSync(rootPath),
    `Directory browser selected the wrong path: ${selected}`,
  );
  return dialog;
}

/** Full path of the most recently written diagnostics download. */
async function readDownload(download) {
  const failure = await download.failure();
  check(failure === null, `Download failed: ${failure}`);
  const filePath = await download.path();
  check(filePath !== null, "Download produced no local file.");
  return readFileSync(filePath, "utf8");
}

/**
 * Pure-browser profile: one same-origin remote-headless host serving the
 * embedded client from a copied binary, paired through the UI. No desktop
 * bridge and no federated registry participate.
 */
async function runPureBrowserProfile({
  repoRoot,
  screenshotDir,
  chromeExecutable,
  braidBin,
}) {
  console.log("E2E profile: pure-browser (embedded single binary)");
  const { childPath, setCodexMode, ghCallsFile } = createFakeCliEnvironment(
    repoRoot,
    false,
  );
  const home = createIsolatedHome("browser-home");
  const workRoot = path.join(home, "projects", "Browser Project");
  mkdirSync(workRoot, { recursive: true });
  writeFileSync(path.join(workRoot, "notes.txt"), "browser profile\n");

  const { stageDir, staged } = stageBinary(braidBin, "browser");
  const serve = startServe(
    staged,
    ["serve", "--bind", "127.0.0.1:0", "--pair"],
    {
      cwd: stageDir,
      env: { ...process.env, HOME: home, PATH: childPath },
    },
  );
  let browser = null;
  try {
    const { address, code } = await serve.ready();
    const baseUrl = `http://${address}`;
    browser = await chromium.launch({
      executablePath: chromeExecutable,
      headless: true,
      args: ["--no-sandbox", "--disable-setuid-sandbox"],
    });
    const context = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      acceptDownloads: true,
    });
    const page = await context.newPage();
    const pageErrors = [];
    const registryCalls = [];
    const pairResponses = [];
    page.on("pageerror", (error) => {
      pageErrors.push(String(error?.message ? error.message : error));
    });
    page.on("request", (request) => {
      const pathname = new URL(request.url()).pathname;
      if (pathname.startsWith("/api/hosts")) registryCalls.push(pathname);
    });
    page.on("response", async (response) => {
      if (
        response.request().method() === "POST" &&
        new URL(response.url()).pathname === "/api/auth/pair"
      ) {
        try {
          pairResponses.push(await response.json());
        } catch {
          // A navigation race leaves the body unavailable; the UI assertion covers pairing.
        }
      }
    });

    // ---------------------------------------------------------- embedded SPA
    await page.goto(baseUrl, { waitUntil: "networkidle" });
    const entry = await page.request.get(baseUrl);
    check(entry.status() === 200, "Embedded entry must answer 200.");
    check(
      (entry.headers()["content-type"] ?? "").startsWith("text/html"),
      "Embedded entry must be text/html.",
    );
    const fallback = await page.request.get(`${baseUrl}/projects/demo`);
    check(fallback.status() === 200, "SPA fallback must answer 200.");
    check(
      (fallback.headers()["content-type"] ?? "").startsWith("text/html"),
      "SPA fallback must be text/html.",
    );
    check(!existsSync(path.join(stageDir, "dist")), "Stage has a dist/.");
    await page.locator("#root").waitFor({ state: "visible" });
    await page.locator("#pairing-code").waitFor({ state: "visible" });
    await screenshot(page, screenshotDir, "p1-pairing");

    // ---------------------------------------------------------- same-origin pair
    await pairThroughUi(page, code);
    const cookies = await context.cookies();
    const sessionCookie = cookies.find(
      (cookie) => cookie.name === "braid_session",
    );
    check(sessionCookie, "Expected a braid_session cookie after pairing.");
    check(sessionCookie.httpOnly === true, "Session cookie must be HttpOnly.");
    await assertNoBrowserToken(page);
    check(
      (await page.locator('[data-testid="host-switcher"]').count()) === 0,
      "A same-origin browser must not render the multi-host switcher.",
    );
    await page
      .getByRole("button", { name: "Search threads", exact: true })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await page.getByTestId("host-readiness-dot").count()) === 1,
      "The paired browser host must render its readiness dot in the composer.",
    );
    check(
      registryCalls.length === 0,
      `Browser mode called the federation registry: ${registryCalls.join(", ")}`,
    );
    console.log("PASS pure-browser-embedded-spa-single-host-no-token-storage");

    // ---------------------------------------------------------- remote directory
    await createProjectViaRemoteBrowser(page, home, workRoot);
    await page
      .getByRole("button", { name: "Create project", exact: true })
      .click();
    await page
      .locator('[data-folder-header][aria-label="Browser Project"]')
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await page
        .getByRole("button", { name: "View options", exact: true })
        .count()) === 0,
      "The single project-grouped sidebar must not render View options.",
    );
    const projects = await apiJson(page, "/api/projects");
    const list = Array.isArray(projects) ? projects : projects.projects;
    const created = list.find((project) => project.name === "Browser Project");
    check(created, "The remotely browsed project was not persisted.");
    check(
      created.root_path === realpathSync(workRoot),
      `Project root ${created.root_path} differs from the browsed ${realpathSync(workRoot)}.`,
    );
    await screenshot(page, screenshotDir, "p2-remote-directory-browser");
    console.log("PASS pure-browser-remote-directory-project");

    // ---------------------------------------------------------- device revocation
    const browserToken = pairResponses[0]?.token;
    check(browserToken, "The UI pairing response carried no token.");
    const secondCode = mintPairingCode(staged, home);
    const second = await redeemPairingCode(
      baseUrl,
      secondCode,
      "second-device",
    );
    check(
      second.token && second.token !== browserToken,
      "Second device failed.",
    );
    const dialog = await openDeviceSettings(page);
    await dialog
      .getByRole("listitem")
      .filter({ hasText: "second-device" })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await dialog.getByRole("button", { name: "Revoke second-device" }).click();
    const deadline = Date.now() + DEFAULT_TIMEOUT;
    let revoked = null;
    while (Date.now() < deadline) {
      const tokens = await apiJson(page, "/api/auth/tokens");
      const rows = Array.isArray(tokens) ? tokens : tokens.tokens;
      revoked = rows.find((row) => row.token_id === second.token_id);
      if (revoked?.revoked_at) break;
      await delay(200);
    }
    check(
      revoked?.revoked_at,
      "Settings revocation did not reach /api/auth/tokens.",
    );
    await dialog
      .getByRole("listitem")
      .filter({ hasText: "second-device" })
      .filter({ hasText: "Revoked" })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p3-device-revocation");

    // ---------------------------------------------------------- diagnostics
    const [download] = await Promise.all([
      page.waitForEvent("download", { timeout: DEFAULT_TIMEOUT }),
      dialog.getByRole("button", { name: "Export diagnostics" }).click(),
    ]);
    check(
      download.suggestedFilename() === "braid-diagnostics.json",
      `Unexpected diagnostics filename: ${download.suggestedFilename()}`,
    );
    const diagnosticsText = await readDownload(download);
    const bundle = JSON.parse(diagnosticsText);
    check(
      typeof bundle.generated_at === "number" &&
        typeof bundle.config_toml === "string" &&
        typeof bundle.log_tail === "string" &&
        typeof bundle.runtime?.thread_count === "number",
      "Diagnostics bundle is missing its redacted sections.",
    );
    for (const secret of [browserToken, second.token, sessionCookie.value]) {
      check(
        !diagnosticsText.includes(secret),
        "Diagnostics leaked a live credential.",
      );
    }
    await dialog.getByRole("button", { name: "Done" }).click();
    await screenshot(page, screenshotDir, "p4-redacted-diagnostics");
    console.log("PASS pure-browser-revocation-and-redacted-diagnostics");

    // ---------------------------------------------------------- mobile approval
    const mobileContext = await browser.newContext({
      viewport: { width: 390, height: 844 },
      acceptDownloads: true,
    });
    const mobile = await mobileContext.newPage();
    const mobileErrors = [];
    mobile.on("pageerror", (error) => {
      mobileErrors.push(String(error?.message ? error.message : error));
    });
    const mobileCode = mintPairingCode(staged, home);
    await mobile.goto(baseUrl, { waitUntil: "networkidle" });
    await pairThroughUi(mobile, mobileCode);
    const mobileRoot = path.join(home, "projects", "Mobile Project");
    mkdirSync(mobileRoot, { recursive: true });
    await createProjectThroughUi(mobile, "Mobile Project", mobileRoot);
    await createThreadThroughUi(mobile, "main");
    // The narrow layout overlays the sidebar, so hide it before typing and
    // prove the toggle restores it.
    const hideSidebar = mobile.getByRole("button", { name: "Hide sidebar" });
    if ((await hideSidebar.count()) > 0) {
      await hideSidebar.click();
      const showSidebar = mobile.getByRole("button", { name: "Show sidebar" });
      await showSidebar.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
      await showSidebar.click();
      await hideSidebar.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
      await hideSidebar.click();
    }
    // The host advertises OpenCode first; the deterministic approval turn runs
    // against the fake codex shim instead.
    await mobile.locator("#composer-model").click();
    await mobile
      .getByRole("listbox", { name: "Agents" })
      .getByRole("option", { name: "Codex", exact: true })
      .click();
    await mobile
      .getByRole("listbox", { name: "Models" })
      .getByRole("option", { name: "GPT-6-Luna", exact: true })
      .click();
    setCodexMode("approval");
    await submitViaForm(mobile, "mobile approval round trip");
    await screenshot(mobile, screenshotDir, "p5-mobile-working");
    const measured = await measuredApprovalRoundTrip(mobile);
    check(
      typeof measured.ms === "number" && measured.ms < 200,
      `approval_respond round trip took ${measured.ms} ms (limit 200 ms).`,
    );
    check(
      (await rawPendingApprovalCount(mobile)) === 0,
      "The mobile approval was not resolved by approval_respond.",
    );
    await screenshot(mobile, screenshotDir, "p5-mobile-approval-resolved");
    setCodexMode("fast");
    check(
      mobileErrors.length === 0,
      `Mobile page errors: ${mobileErrors.join("\n")}`,
    );
    await mobileContext.close();
    console.log(
      `PASS pure-browser-mobile-390x844-pair-and-approval-round-trip-${Math.round(measured.ms)}ms`,
    );

    // ------------------------------------------------ desktop cascade stability
    // The model cascade keeps one panel height while the pointer crosses the
    // agent, model and effort columns, and a long model name stays fully
    // readable and selectable instead of clipping.
    await page.reload({ waitUntil: "networkidle" });
    await waitForBodyText(page, "Projects");
    await selectProject(page, "Mobile Project");
    await selectThread(page, 0);
    const cascadeTrigger = page.locator("#composer-model");
    await cascadeTrigger.click();
    const cascadeAgents = page.getByRole("listbox", { name: "Agents" });
    await cascadeAgents.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (page.viewportSize()?.width ?? 0) >= 640,
      "The cascade stability check must run at desktop width.",
    );
    const cascadePanel = cascadeAgents.locator("xpath=../..");
    const cascadeHeight = async () => {
      const box = await cascadePanel.boundingBox();
      check(box, "The cascade panel has no bounding box.");
      return Math.round(box.height);
    };
    const heightAtOpen = await cascadeHeight();
    await cascadeAgents.getByRole("option", { name: /favorites/i }).hover();
    const heightOverFavorites = await cascadeHeight();
    await cascadeAgents
      .getByRole("option", { name: "Codex", exact: true })
      .hover();
    const heightOverAgent = await cascadeHeight();
    check(
      heightAtOpen === heightOverFavorites &&
        heightOverFavorites === heightOverAgent,
      `Cascade panel height changed across hovers: ${heightAtOpen} / ${heightOverFavorites} / ${heightOverAgent}.`,
    );
    const longModelLabel =
      "GPT-6 Codex Max Preview (2026-11-15, long-context agentic reasoning build)";
    const longModel = page
      .getByRole("listbox", { name: "Models" })
      .getByRole("option", { name: longModelLabel, exact: true });
    await longModel.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      ((await longModel.textContent()) ?? "").includes(longModelLabel),
      "The long model row does not render its full visible label.",
    );
    check(
      (await longModel.getAttribute("title")) === longModelLabel,
      "The long model row does not expose its full label through title.",
    );
    await screenshot(page, screenshotDir, "p6-model-cascade-stable");
    await longModel.click();
    check(
      ((await cascadeTrigger.textContent()) ?? "").includes(longModelLabel),
      "Selecting the long model did not reach the composer trigger.",
    );
    // The merged trigger names the active effort and there is no standalone
    // thinking-effort control left beside it.
    check(
      ((await cascadeTrigger.textContent()) ?? "").includes("Medium"),
      "The merged model trigger does not show the active effort label.",
    );
    check(
      (await page.locator("#composer-reasoning").count()) === 0,
      "The standalone thinking-effort control is still rendered.",
    );
    console.log("PASS pure-browser-model-cascade-stable-height-and-long-label");

    // ---------------------------------------------------------- markdown output
    // Assistant replies render Markdown as semantic elements instead of literal
    // text: one GFM document with a heading, list, table and fenced code block.
    await createThreadThroughUi(page, "main");
    await selectCodexModel(page);
    await submitViaForm(page, "markdown showcase");
    const markdownHeading = page.getByRole("heading", {
      name: "Release notes",
      exact: true,
    });
    await markdownHeading.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    await page.waitForFunction(
      () =>
        !document.querySelector('button[aria-label="Stop"]') &&
        Boolean(document.querySelector('button[aria-label="Send"]')),
      undefined,
      { timeout: LONG_TIMEOUT },
    );
    const assistantMessage = page.locator('[data-message-author="assistant"]');
    check(
      (await assistantMessage.locator("li").count()) === 3,
      "The assistant Markdown reply did not render three list items.",
    );
    const markdownTable = page.getByRole("table");
    check(
      (await markdownTable
        .getByRole("columnheader", { name: "Area", exact: true })
        .count()) === 1,
      "The assistant Markdown table is missing the Area header.",
    );
    check(
      (await markdownTable
        .getByRole("columnheader", { name: "Status", exact: true })
        .count()) === 1,
      "The assistant Markdown table is missing the Status header.",
    );
    check(
      (
        (await assistantMessage.locator("pre code").first().textContent()) ?? ""
      ).includes("const answer = 42;"),
      "The assistant Markdown code block lost its content.",
    );
    check(
      !((await assistantMessage.textContent()) ?? "").includes(
        "## Release notes",
      ),
      "A literal Markdown heading survived in the assistant reply.",
    );
    await screenshot(page, screenshotDir, "p7-markdown-output");
    console.log("PASS pure-browser-markdown-semantic-output");

    // ------------------------------------------- composer project registration
    // The composer project control registers a directory as a project without
    // leaving the pane, and the hidden "No Project" space offers a scratch
    // session whose thread hides the review and branch affordances.
    const composerProjectPath = path.join(home, "projects", "composer-project");
    mkdirSync(composerProjectPath, { recursive: true });
    // The registration control lives in the home draft composer; a selected
    // thread detail view hides the whole context strip.
    await page
      .getByTestId("sidebar-toolbar")
      .getByRole("button", { name: "New Thread", exact: true })
      .click();
    const composerPicker = page.getByRole("dialog", {
      name: "Choose project",
    });
    if (
      await composerPicker
        .waitFor({ state: "visible", timeout: 1_500 })
        .then(() => true)
        .catch(() => false)
    ) {
      await composerPicker
        .getByRole("option")
        .filter({ hasText: "No Project" })
        .first()
        .click();
      await composerPicker.waitFor({
        state: "hidden",
        timeout: DEFAULT_TIMEOUT,
      });
    }
    const composerProject = page.getByRole("button", {
      name: "Project",
      exact: true,
    });
    await composerProject.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await composerProject.click();
    await page
      .getByRole("listbox", { name: "Projects" })
      .getByRole("option", { name: "New Project", exact: true })
      .click();
    const newProjectDialog = page.getByRole("dialog", {
      name: "Add project",
    });
    await newProjectDialog.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await newProjectDialog
      .getByRole("option", { name: "Local folder", exact: true })
      .click();
    await newProjectDialog
      .getByLabel(/directory path/i)
      .fill(composerProjectPath);
    await newProjectDialog
      .getByRole("button", { name: "Create project", exact: true })
      .click();
    await newProjectDialog.waitFor({
      state: "hidden",
      timeout: DEFAULT_TIMEOUT,
    });
    await page.waitForFunction(
      () => {
        const trigger = document.querySelector('[aria-label="Project"]');
        return Boolean(trigger?.textContent?.includes("composer-project"));
      },
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await projectIdByName(page, "composer-project");
    await screenshot(page, screenshotDir, "p8-composer-new-project");
    console.log("PASS pure-browser-composer-new-project");

    // --------------------------------------------------- hidden No Project space
    await composerProject.click();
    await page
      .getByRole("listbox", { name: "Projects" })
      .getByRole("option")
      .filter({ hasText: "No Project" })
      .first()
      .click();
    await page.waitForFunction(
      () => {
        const trigger = document.querySelector('[aria-label="Project"]');
        return Boolean(trigger?.textContent?.includes("No Project"));
      },
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await page
      .getByTestId("sidebar-toolbar")
      .getByRole("button", { name: "New Thread", exact: true })
      .click();
    const noProjectPicker = page.getByRole("dialog", {
      name: "Choose project",
    });
    if (
      await noProjectPicker
        .waitFor({ state: "visible", timeout: 1_500 })
        .then(() => true)
        .catch(() => false)
    ) {
      await noProjectPicker
        .getByRole("option")
        .filter({ hasText: "No Project" })
        .first()
        .click();
      await noProjectPicker.waitFor({
        state: "hidden",
        timeout: DEFAULT_TIMEOUT,
      });
    }
    const noProjectTextbox = page.getByRole("textbox", { name: "Message" });
    await noProjectTextbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    await selectCodexModel(page);
    await submitViaForm(page, "hello no project");
    await waitForBodyText(page, "hello from fake");
    // The hidden No Project space renders as its own last project group with the
    // thread nested inside; the row does not repeat the project name.
    const noProjectHeader = page.locator(
      '[data-folder-header][aria-label="No Project"]',
    );
    await noProjectHeader.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const noProjectRows = noProjectHeader
      .locator("xpath=ancestor::li[1]")
      .locator("[data-thread-card]");
    // A finished No Project thread leaves the global Working rail before its
    // project-group row appears, so the projection check waits for the rail.
    await page.waitForFunction(
      () => !document.querySelector('section[data-inbox-section="working"]'),
      undefined,
      { timeout: LONG_TIMEOUT },
    );
    check(
      (await noProjectRows.count()) >= 1,
      "The No Project thread is not listed in its project group.",
    );
    check(
      !((await noProjectRows.first().textContent()) ?? "").includes(
        "No Project",
      ),
      "A project-grouped row must not repeat its project name.",
    );
    check(
      (await page
        .locator("[data-folder-header]")
        .last()
        .getAttribute("aria-label")) === "No Project",
      "No Project must sort after every visible project.",
    );
    check(
      (await page
        .getByRole("button", { name: "Review", exact: true })
        .count()) === 0,
      "The Review control is still present on a No Project thread.",
    );
    check(
      (await page
        .getByRole("button", { name: "Branch", exact: true })
        .count()) === 0,
      "The Branch control is still present on a No Project thread.",
    );
    await screenshot(page, screenshotDir, "p9-no-project-session");
    console.log("PASS pure-browser-no-project-session");

    // ----------------------------------- project group filter, search, defaults
    // The single sidebar groups rows by project. The filter narrows those groups
    // and can hide the hidden No Project space while Archived stays fixed; the
    // search box then replaces the grouped list with keyboard-selectable matches.
    const sidebar = page.locator('aside[aria-label="Projects"]');
    await page
      .getByRole("button", { name: "Project filter", exact: true })
      .click();
    const filterDialog = page.getByRole("dialog", { name: "Project filter" });
    await filterDialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await filterDialog
      .getByRole("option", { name: "Browser Project", exact: true })
      .click();
    // Browser Project owns no thread yet, so the filtered groups must drop the
    // Mobile Project and No Project headers and rows.
    await page.waitForFunction(
      () =>
        !Array.from(document.querySelectorAll("[data-folder-header]")).some(
          (header) =>
            ["Mobile Project", "No Project"].includes(
              header.getAttribute("aria-label") ?? "",
            ),
        ),
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      (await projectGroupCards(page, "Mobile Project").count()) === 0 &&
        (await projectGroupCards(page, "No Project").count()) === 0,
      "The project filter left another project's group in the sidebar.",
    );
    check(
      (await page.locator('section[aria-label="Archived"]').count()) === 1,
      "The Archived header must stay fixed while the project filter is active.",
    );
    await filterDialog
      .getByRole("option", { name: "All projects", exact: true })
      .click();
    await page.waitForFunction(
      () =>
        ["Mobile Project", "No Project"].every((name) =>
          Array.from(document.querySelectorAll("[data-folder-header]")).some(
            (header) => header.getAttribute("aria-label") === name,
          ),
        ),
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await page.keyboard.press("Escape");
    await filterDialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p9a-project-grouped-filter");
    console.log("PASS pure-browser-project-filter-and-no-project-visibility");

    // The default view is project-grouped: one header per project, No Project
    // last, no flat Active/Working sections and no View options control.
    await page.waitForFunction(
      () => document.querySelectorAll("[data-folder-header]").length >= 2,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    const folderHeaders = page.locator("[data-folder-header]");
    check(
      (await folderHeaders.last().getAttribute("aria-label")) === "No Project",
      "The project-grouped sidebar must place No Project last.",
    );
    for (const old of ["Active", "Working"]) {
      check(
        (await page.locator(`section[aria-label="${old}"]`).count()) === 0,
        `The removed ${old} section must not render.`,
      );
    }
    check(
      (await page
        .getByRole("button", { name: "View options", exact: true })
        .count()) === 0,
      "The single sidebar must not expose View options.",
    );
    await screenshot(page, screenshotDir, "p9b-project-grouped-default");
    console.log("PASS pure-browser-default-project-grouped-sidebar");

    // ------------------------------------------- stored sidebar preference
    // A stored `sidebar` group never restores the removed flat list. The next
    // unrelated preference write drops that group while keeping layout intact.
    await page.evaluate(() => {
      const raw = window.localStorage.getItem("braid.preferences") ?? "{}";
      const stored = JSON.parse(raw);
      stored.sidebar = { mode: "inbox", workingShelf: false };
      stored.layout = { ...(stored.layout ?? {}), sidebarPercent: 21 };
      window.localStorage.setItem("braid.preferences", JSON.stringify(stored));
    });
    await page.reload({ waitUntil: "networkidle" });
    await waitForBodyText(page, "Projects");
    await page.waitForFunction(
      () => document.querySelectorAll("[data-folder-header]").length >= 2,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      (await page.locator('section[aria-label="Active"]').count()) === 0 &&
        (await page
          .getByRole("button", { name: "View options", exact: true })
          .count()) === 0,
      "A stored sidebar.mode must not restore the flat list or View options.",
    );
    await page.getByRole("button", { name: "Collapse sidebar" }).click();
    await page.waitForFunction(
      () => {
        const raw = window.localStorage.getItem("braid.preferences") ?? "{}";
        const stored = JSON.parse(raw);
        return (
          stored.sidebar === undefined &&
          stored.layout?.sidebarCollapsed === true &&
          Math.abs(stored.layout?.sidebarPercent - 21) < 1
        );
      },
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await page.getByRole("button", { name: "Show sidebar" }).click();
    await page
      .locator('[data-folder-header][aria-label="Mobile Project"]')
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    console.log("PASS pure-browser-stored-sidebar-preference-ignored");

    // Seed one project through the real UI and its conversations through the
    // host RPC, then reload so the committed projections hydrate the sidebar.
    const inboxRoot = path.join(home, "projects", "Inbox Project");
    mkdirSync(inboxRoot, { recursive: true });
    await createProjectThroughUi(page, "Inbox Project", inboxRoot);
    const forgeRoot = createE2eGitRepo(
      "Forge Project",
      path.join(home, "projects"),
    );
    runGit(
      ["remote", "add", "origin", "https://github.com/braid-e2e/forge.git"],
      forgeRoot,
    );
    await createProjectThroughUi(page, "Forge Project", forgeRoot);
    const inboxProjectId = await projectIdByName(page, "Inbox Project");
    const alphaTitle = "Inbox alpha title";
    const betaTitle = "Inbox beta title";
    const messageTitle = "Inbox message title";
    await createThreadViaRpc(page, inboxProjectId, alphaTitle);
    await createThreadViaRpc(page, inboxProjectId, betaTitle);
    const messageThread = await createThreadViaRpc(
      page,
      inboxProjectId,
      messageTitle,
    );
    // A first turn derives a title unless the row is locked; the explicit
    // rename pins the searchable title this scenario asserts.
    await acceptedCommandData(page, "thread_rename", {
      thread_id: messageThread.thread_id,
      title: messageTitle,
    });
    // 36 archived rows exercise the 10/25 pagination boundaries and the
    // collapse/expand count preservation with distinct updated_at values.
    for (let index = 1; index <= 36; index += 1) {
      const row = await createThreadViaRpc(
        page,
        inboxProjectId,
        `Archived row ${index}`,
      );
      await acceptedCommandData(page, "thread_archive", {
        thread_id: row.thread_id,
      });
    }
    await page.reload({ waitUntil: "networkidle" });
    await waitForBodyText(page, "Inbox Project");
    await cardByTitle(page, alphaTitle).waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const settledSection = page.locator('section[aria-label="Archived"]');
    const archivedHeaderButton = settledSection.locator("xpath=./button");
    if (
      (await archivedHeaderButton.getAttribute("aria-expanded")) === "false"
    ) {
      await archivedHeaderButton.click();
    }
    await settledSection.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await page.waitForFunction(
      () =>
        document
          .querySelector('section[aria-label="Archived"] > button')
          ?.textContent?.includes("36") === true,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      (await settledSection.locator("[data-thread-card]").count()) === 10,
      "Archived must reveal ten rows before Show more.",
    );
    const headerY = async () =>
      settledSection.evaluate((section) =>
        Math.round(
          section.querySelector(":scope > button").getBoundingClientRect().y,
        ),
      );
    const anchoredY = await headerY();
    await settledSection.getByRole("button", { name: "Show more" }).click();
    await page.waitForFunction(
      () =>
        document.querySelectorAll(
          'section[aria-label="Archived"] [data-thread-card]',
        ).length === 35,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      Math.abs((await headerY()) - anchoredY) <= 2,
      "Show more must not move the Archived header.",
    );
    await settledSection.getByRole("button", { name: "Show more" }).click();
    await page.waitForFunction(
      () =>
        document.querySelectorAll(
          'section[aria-label="Archived"] [data-thread-card]',
        ).length === 36,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await archivedHeaderButton.click();
    await page.waitForFunction(
      () =>
        document
          .querySelector('section[aria-label="Archived"] > button')
          ?.getAttribute("aria-expanded") === "false",
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await archivedHeaderButton.click();
    await page.waitForFunction(
      () =>
        document
          .querySelector('section[aria-label="Archived"] > button')
          ?.getAttribute("aria-expanded") === "true" &&
        document.querySelectorAll(
          'section[aria-label="Archived"] [data-thread-card]',
        ).length === 36,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      Math.abs((await headerY()) - anchoredY) <= 2,
      "Collapsing and expanding must not move the Archived header.",
    );
    await screenshot(page, screenshotDir, "p9c-archived-show-more");
    console.log("PASS pure-browser-archived-pagination");

    const titleOrigins = await page.evaluate(() => {
      const x = (element) =>
        element === null ? null : Math.round(element.getBoundingClientRect().x);
      return {
        project: x(
          document.querySelector("[data-folder-header] [data-project-badge]"),
        ),
        projectName: document
          .querySelector("[data-folder-header]")
          ?.getAttribute("aria-label"),
        projectLabel: document
          .querySelector("[data-folder-header]")
          ?.getAttribute("aria-label"),
        archived: x(
          document.querySelector(
            'section[aria-label="Archived"] > button > span',
          ),
        ),
      };
    });
    check(
      titleOrigins.project !== null && titleOrigins.archived !== null,
      `A section title is missing its alignment anchor: ${JSON.stringify(titleOrigins)}`,
    );
    check(
      Math.abs((titleOrigins.project ?? 0) - (titleOrigins.archived ?? -999)) <=
        4,
      `Project and Archived titles do not share one x origin: ${JSON.stringify(titleOrigins)}`,
    );
    check(
      titleOrigins.projectName === titleOrigins.projectLabel,
      `A project header must not carry a trailing thread count: ${JSON.stringify(titleOrigins)}`,
    );

    // The footer is one icon-only action row: a named group of five titled
    // buttons, all on the same visual line.
    const actionRow = await page.evaluate(() => {
      const group = document.querySelector(
        'fieldset[aria-label="Sidebar actions"]',
      );
      if (group === null) return { found: false };
      const buttons = Array.from(group.querySelectorAll("button"));
      return {
        found: true,
        count: buttons.length,
        titles: buttons.map((button) => button.getAttribute("title")),
        rows: buttons.map((button) =>
          Math.round(button.getBoundingClientRect().y),
        ),
      };
    });
    check(
      actionRow.found === true,
      "The sidebar footer is missing the Sidebar actions group.",
    );
    check(
      actionRow.count >= 4,
      `The Sidebar actions group must expose at least the current actions, saw ${actionRow.count}.`,
    );
    check(
      actionRow.titles.every(
        (title) => typeof title === "string" && title.length > 0,
      ),
      `Every Sidebar actions button needs a non-empty title: ${JSON.stringify(actionRow.titles)}`,
    );
    check(
      actionRow.rows.every((row) => row === actionRow.rows[0]),
      `Sidebar actions buttons are not on one row: ${JSON.stringify(actionRow.rows)}`,
    );
    const undoNotice = sidebar.locator('[role="status"]');
    const alphaCard = cardByTitle(page, alphaTitle);
    // Pin lives in the row's overflow menu, not on the hover action row.
    const openThreadActions = async () => {
      await alphaCard.hover();
      await alphaCard
        .getByRole("button", { name: "Thread actions", exact: true })
        .click();
      const menu = page.getByRole("menu");
      await menu.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
      return menu;
    };
    const rowMenu = await openThreadActions();
    await rowMenu.getByRole("menuitem", { name: "Pin", exact: true }).click();
    await page
      .locator(
        `[data-thread-card][aria-label=${JSON.stringify(alphaTitle)}][data-pinned="true"]`,
      )
      .waitFor({ state: "attached", timeout: DEFAULT_TIMEOUT });
    const pinnedSection = page.locator('section[aria-label="Pinned"]');
    check(
      (await pinnedSection.count()) === 1,
      "Pinning a row must create the one Pinned section.",
    );
    check(
      (await pinnedSection
        .locator(`[data-thread-card][aria-label=${JSON.stringify(alphaTitle)}]`)
        .count()) === 1,
      "The pinned row must render inside the Pinned section.",
    );
    await waitForProjectRow(page, alphaTitle, true);
    await undoNotice.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      /pinned 1 thread/i.test((await undoNotice.textContent()) ?? ""),
      "The pin notice did not report the reversed arrangement.",
    );
    await page.keyboard.press("Control+z");
    await page.waitForFunction(
      ({ wanted }) => {
        const card = Array.from(
          document.querySelectorAll("[data-thread-card]"),
        ).find((row) => row.getAttribute("aria-label") === wanted);
        return (
          card !== undefined && card.getAttribute("data-pinned") !== "true"
        );
      },
      { wanted: alphaTitle },
      { timeout: DEFAULT_TIMEOUT },
    );
    await waitForProjectRow(page, alphaTitle, true);
    await page.waitForTimeout(500);
    check(
      (await page.locator('section[aria-label="Pinned"]').count()) === 0,
      "Undoing a pin must remove the empty Pinned section.",
    );
    await undoNotice.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });

    await alphaCard.hover();
    await alphaCard
      .getByRole("button", { name: "Archive thread", exact: true })
      .click();
    await waitForSectionTitle(page, "Archived", alphaTitle, true);
    await undoNotice.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      /archived 1 thread/i.test((await undoNotice.textContent()) ?? ""),
      "The archive notice did not report the reversed arrangement.",
    );
    await page.keyboard.press("Control+z");
    await waitForSectionTitle(page, "Archived", alphaTitle, false);
    await waitForProjectRow(page, alphaTitle, true);
    await undoNotice.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p9d-arrangement-undo");
    console.log("PASS pure-browser-pin-archive-and-undo");

    // The message thread needs one persisted user message for message search.
    await page
      .locator(`[data-thread-card][aria-label=${JSON.stringify(messageTitle)}]`)
      .getByRole("button", { name: messageTitle, exact: true })
      .click();
    await page
      .getByRole("textbox", { name: "Message" })
      .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    await selectCodexModel(page);
    const searchTurnBefore = await helloCount(page);
    await submitViaForm(page, "inbox needle message");
    await waitHello(page, searchTurnBefore + 1);

    // Conversation search is a modal opened from the sidebar header; the
    // sidebar list stays in place while the dialog owns the query and results.
    const openSearchDialog = async () => {
      await page
        .getByRole("button", { name: "Search threads", exact: true })
        .click();
      const dialog = page.getByRole("dialog", { name: "Search threads" });
      await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
      return dialog;
    };
    let searchDialog = await openSearchDialog();
    let searchInput = searchDialog.getByRole("searchbox", {
      name: "Search threads",
    });
    await page.bringToFront();
    await searchInput.fill("Inbox");
    let searchList = searchDialog.getByRole("listbox", {
      name: "Search results",
    });
    const searchDeadline = Date.now() + DEFAULT_TIMEOUT;
    while (!(await searchList.isVisible()) && Date.now() < searchDeadline) {
      if (pageErrors.length > 0) {
        fail(`Browser search failed: ${pageErrors[0]}`);
      }
      await delay(100);
    }
    check(
      await searchList.isVisible(),
      "Search results did not appear after the query.",
    );
    await page.waitForFunction(
      () =>
        document.querySelectorAll(
          '[role="dialog"] [role="listbox"][aria-label="Search results"] [role="option"]',
        ).length >= 3,
      { timeout: DEFAULT_TIMEOUT },
    );
    const selectedOption = searchList.locator(
      '[role="option"][aria-selected="true"]',
    );
    const firstMatch = (
      (await selectedOption.locator("span").first().textContent()) ?? ""
    ).trim();
    await searchInput.press("ArrowDown");
    await page.waitForFunction(
      () => {
        const options = Array.from(
          document.querySelectorAll(
            '[role="dialog"] [role="listbox"][aria-label="Search results"] [role="option"]',
          ),
        );
        return (
          options[1]?.getAttribute("aria-selected") === "true" &&
          options[0]?.getAttribute("aria-selected") === "false"
        );
      },
      { timeout: DEFAULT_TIMEOUT },
    );
    const keyboardTitle = (
      (await selectedOption.locator("span").first().textContent()) ?? ""
    ).trim();
    check(
      keyboardTitle.length > 0 && keyboardTitle !== firstMatch,
      "ArrowDown did not move the search highlight to the second match.",
    );
    await screenshot(page, screenshotDir, "p9e-search-dialog");
    await searchInput.press("Enter");
    await page.waitForFunction(
      (title) =>
        document
          .querySelector('section[aria-label="Thread workspace"] h1')
          ?.textContent?.trim() === title,
      keyboardTitle,
      { timeout: DEFAULT_TIMEOUT },
    );
    await searchList.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p9e-search-title-keyboard");

    searchDialog = await openSearchDialog();
    searchInput = searchDialog.getByRole("searchbox", {
      name: "Search threads",
    });
    await searchInput.fill("needle");
    searchList = searchDialog.getByRole("listbox", {
      name: "Search results",
    });
    await searchList.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    const messageMatch = searchList.locator('[data-match-kind="message"]');
    await page.waitForFunction(
      () =>
        document.querySelectorAll(
          '[role="dialog"] [role="listbox"][aria-label="Search results"] [data-match-kind="message"]',
        ).length === 1,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      (await (
        await messageMatch.first().textContent()
      )?.includes(messageTitle)) === true,
      "The message search did not report the persisted user message.",
    );
    await searchInput.press("Enter");
    await page.waitForFunction(
      (title) =>
        document
          .querySelector('section[aria-label="Thread workspace"] h1')
          ?.textContent?.trim() === title,
      messageTitle,
      { timeout: DEFAULT_TIMEOUT },
    );
    await searchList.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p9f-search-message");
    console.log("PASS pure-browser-title-and-message-search-keyboard");

    // ---------------------------------------------------- usage and forge pages
    // The footer tool pages replace the workspace and return to it on Back. A
    // GitHub-origin project exercises the generated failing `gh` shim, so the
    // forge pages report a per-project unavailable state without network access.
    await sidebar.getByRole("button", { name: "Usage", exact: true }).click();
    const usagePage = page.getByRole("region", { name: "Usage" });
    await usagePage.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await usagePage
        .getByRole("button", { name: "Last 30 days", exact: true })
        .getAttribute("aria-pressed")) === "true",
      "The usage page did not open on the default trailing period.",
    );
    // The usage query resolves after the page mounts, so wait out its loading
    // state before asserting the settled totals or empty state.
    let usageText = "";
    for (let attempt = 0; attempt < 100; attempt += 1) {
      usageText = (await usagePage.textContent()) ?? "";
      if (usageText.length > 0 && !/Loading usage/i.test(usageText)) break;
      await delay(100);
    }
    check(
      /tokens|no usage/i.test(usageText),
      `The usage page rendered neither totals nor its empty state: ${JSON.stringify(usageText.slice(0, 200))}`,
    );
    await screenshot(page, screenshotDir, "p9g-usage-page");
    await usagePage.getByRole("button", { name: "Back", exact: true }).click();
    await usagePage.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });

    await sidebar
      .getByRole("button", { name: "Pull requests", exact: true })
      .click();
    const pullRequestPage = page.getByRole("region", {
      name: "Pull requests",
      exact: true,
    });
    await pullRequestPage.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const forgePullRequests = page.getByRole("region", {
      name: "Forge Project pull requests",
    });
    await forgePullRequests
      .getByText("Pull requests are unavailable for this project.", {
        exact: true,
      })
      .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    await screenshot(page, screenshotDir, "p9h-pull-requests-unavailable");
    await pullRequestPage
      .getByRole("button", { name: "Back", exact: true })
      .click();
    await pullRequestPage.waitFor({
      state: "hidden",
      timeout: DEFAULT_TIMEOUT,
    });

    await sidebar.getByRole("button", { name: "Issues", exact: true }).click();
    const issuesPage = page.getByRole("region", {
      name: "Issues",
      exact: true,
    });
    await issuesPage.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    const forgeIssues = page.getByRole("region", {
      name: "Forge Project issues",
    });
    await forgeIssues
      .getByText("Issues are unavailable for this project.", { exact: true })
      .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    check(ghCallsFile !== null, "The pure-browser profile has no gh log.");
    const ghCalls = existsSync(ghCallsFile)
      ? readFileSync(ghCallsFile, "utf8")
      : "";
    check(
      ghCalls.includes("pr list") && ghCalls.includes("issue list"),
      `The forge pages did not run the failing gh shim: ${JSON.stringify(ghCalls)}`,
    );
    await screenshot(page, screenshotDir, "p9i-issues-unavailable");
    await issuesPage.getByRole("button", { name: "Back", exact: true }).click();
    await issuesPage.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    await page
      .getByRole("textbox", { name: "Message" })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    console.log("PASS pure-browser-usage-and-forge-tool-pages");

    // ------------------------------------------------- thread lifecycle actions
    // Hovering a conversation row reveals its archive and overflow controls. The
    // overflow menu renames the thread, copies its identifying values and deletes
    // it behind a confirmation; the archived row leaves the project listing and
    // appears only in the archived-thread projection.
    const lifecycleRoot = path.join(home, "projects", "Lifecycle Project");
    mkdirSync(lifecycleRoot, { recursive: true });
    await createProjectThroughUi(page, "Lifecycle Project", lifecycleRoot);
    for (let index = 0; index < 4; index += 1) {
      const before = await page.locator("[data-thread-card]").count();
      const textbox = await createThreadThroughUi(page, "main");
      await textbox.fill(`lifecycle thread ${index}`);
      await submitViaForm(page, `lifecycle thread ${index}`);
      await page.waitForFunction(
        (expected) =>
          document.querySelectorAll("[data-thread-card]").length === expected,
        before + 1,
        { timeout: LONG_TIMEOUT },
      );
    }
    // A modal from an earlier step can still hold the sidebar inert after the
    // picker closes its visible dialog; dismiss any transient overlay first.
    for (let index = 0; index < 3; index += 1) {
      await page.keyboard.press("Escape");
      await delay(150);
    }
    await selectProject(page, "Lifecycle Project");
    const lifecycleFolder = projectFolder(page, "Lifecycle Project").locator(
      "xpath=ancestor::li[1]",
    );
    const lifecycleCards = lifecycleFolder.locator("[data-thread-card]");
    const lifecycleCount = await lifecycleCards.count();
    check(
      lifecycleCount === 4,
      `Lifecycle Project should list four threads, saw ${lifecycleCount}.`,
    );
    const lifecycleIds = await lifecycleCards.evaluateAll((cards) =>
      cards.map((card) => card.getAttribute("data-thread-id")),
    );
    check(
      lifecycleIds.every((id) => typeof id === "string" && id.length > 0),
      "Every lifecycle thread card must expose data-thread-id.",
    );
    const [archiveId, copyId, renameId, deleteId] = lifecycleIds;
    const threadCard = (id) =>
      page.locator(`[data-thread-card][data-thread-id="${id}"]`);
    const openActions = async (id) => {
      const card = threadCard(id);
      await card.hover();
      await card.getByRole("button", { name: "Thread actions" }).click();
      await page
        .getByRole("menuitem", { name: "Rename", exact: true })
        .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
      return card;
    };

    const archiveCard = threadCard(archiveId);
    await archiveCard.hover();
    await page.waitForFunction(
      (id) => {
        const card = document.querySelector(
          `[data-thread-card][data-thread-id="${id}"]`,
        );
        const launcher = card?.querySelector('[aria-label="Archive thread"]');
        const container = launcher?.parentElement;
        return (
          container !== null &&
          container !== undefined &&
          getComputedStyle(container).opacity === "1"
        );
      },
      archiveId,
      { timeout: DEFAULT_TIMEOUT },
    );
    const archiveButton = archiveCard.getByRole("button", {
      name: "Archive thread",
      exact: true,
    });
    await archiveButton.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await archiveCard
      .getByRole("button", { name: "Thread actions", exact: true })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p10-thread-actions");
    await archiveButton.click();
    // Archiving removes the row from its project group; the host-wide Archived
    // group may still list it, so the wait is scoped to the selected project.
    await page.waitForFunction(
      (id) => {
        const folder = document
          .querySelector('[data-folder-header][aria-label="Lifecycle Project"]')
          ?.closest("li");
        return (
          folder?.querySelector(
            `[data-thread-card][data-thread-id="${id}"]`,
          ) === null
        );
      },
      archiveId,
      { timeout: DEFAULT_TIMEOUT },
    );
    const archived = await apiJson(page, "/api/archived-threads");
    const archivedThreads = Array.isArray(archived)
      ? archived
      : archived.threads;
    check(
      archivedThreads.some((thread) => thread.thread_id === archiveId),
      `Archived thread ${archiveId} is missing from /api/archived-threads.`,
    );

    await context.grantPermissions(["clipboard-read", "clipboard-write"], {
      origin: baseUrl,
    });
    await page.bringToFront();
    const copyOptions = [
      "Thread name",
      "Thread ID",
      "Project name",
      "Project path",
    ];
    const copyExpectations = [
      ["Thread name", await threadCard(copyId).getAttribute("aria-label")],
      ["Thread ID", copyId],
      ["Project name", "Lifecycle Project"],
      ["Project path", realpathSync(lifecycleRoot)],
    ];
    for (const [index, [label, expected]] of copyExpectations.entries()) {
      await openActions(copyId);
      await page.getByRole("menuitem", { name: "Copy", exact: true }).click();
      if (index === 0) {
        for (const option of copyOptions) {
          await page
            .getByRole("menuitem", { name: option, exact: true })
            .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
        }
        await screenshot(page, screenshotDir, "p11-thread-copy");
      }
      await page.getByRole("menuitem", { name: label, exact: true }).click();
      const clipboardText = await page.evaluate(() =>
        navigator.clipboard.readText(),
      );
      check(
        clipboardText === expected,
        `Copy ${label} put "${clipboardText}" on the clipboard instead of "${expected}".`,
      );
    }

    const renameCard = await openActions(renameId);
    await page.getByRole("menuitem", { name: "Rename", exact: true }).click();
    const inlineTitle = renameCard.getByRole("textbox", {
      name: "Thread title",
    });
    await inlineTitle.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    const renamedTitle = "Lifecycle renamed thread";
    await inlineTitle.fill(renamedTitle);
    await inlineTitle.press("Enter");
    await page.waitForFunction(
      ({ id, title }) =>
        document
          .querySelector(`[data-thread-card][data-thread-id="${id}"]`)
          ?.getAttribute("aria-label") === title,
      { id: renameId, title: renamedTitle },
      { timeout: DEFAULT_TIMEOUT },
    );
    const workspaceHeading = page.locator(
      'section[aria-label="Thread workspace"] h1',
    );
    await workspaceHeading.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const headingText = (await workspaceHeading.textContent())?.trim();
    check(
      headingText === renamedTitle,
      `The thread header shows "${headingText}" after renaming to "${renamedTitle}".`,
    );

    await openActions(deleteId);
    await page.getByRole("menuitem", { name: "Delete", exact: true }).click();
    const deleteDialog = page.getByRole("dialog", { name: "Delete thread" });
    await deleteDialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await deleteDialog
      .getByRole("button", { name: "Delete thread", exact: true })
      .click();
    await page.waitForFunction(
      (id) =>
        document.querySelector(`[data-thread-card][data-thread-id="${id}"]`) ===
        null,
      deleteId,
      { timeout: DEFAULT_TIMEOUT },
    );
    await page.waitForFunction(
      () =>
        document.querySelectorAll('[data-thread-card][aria-current="true"]')
          .length === 1,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await screenshot(page, screenshotDir, "p12-thread-deleted");
    console.log("PASS pure-browser-thread-lifecycle-actions");

    // ------------------------------------------------- project lifecycle actions
    // A project folder header reveals its actions control on hover. The actions
    // menu copies the project name, opens its settings card and deletes the
    // project behind a confirmation; a browser host never renders the
    // desktop-only Reveal in Finder entry.
    const lifecycleProjectId = await projectIdByName(page, "Lifecycle Project");
    const projectRowFor = (projectId) =>
      page
        .locator(`[data-folder-header][data-project-id="${projectId}"]`)
        .locator("xpath=ancestor::li[1]");
    const revealProjectControls = async (projectId) => {
      const row = projectRowFor(projectId);
      await row.locator("[data-folder-header]").hover();
      await page.waitForFunction(
        (id) => {
          const header = document.querySelector(
            `[data-folder-header][data-project-id="${id}"]`,
          );
          const controls = header?.parentElement?.querySelector(
            '[aria-label="Project actions"]',
          )?.parentElement;
          return (
            controls !== null &&
            controls !== undefined &&
            getComputedStyle(controls).opacity === "1"
          );
        },
        projectId,
        { timeout: DEFAULT_TIMEOUT },
      );
      return row;
    };
    const lifecycleRow = await revealProjectControls(lifecycleProjectId);
    await lifecycleRow
      .getByRole("button", { name: "Project actions", exact: true })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p12-project-actions");

    await lifecycleRow
      .getByRole("button", { name: "Project actions", exact: true })
      .click();
    await page
      .getByRole("menuitem", { name: "Copy Project Name", exact: true })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await page
        .getByRole("menuitem", { name: "Reveal in Finder", exact: true })
        .count()) === 0,
      "A browser host must not offer Reveal in Finder.",
    );
    await page
      .getByRole("menuitem", { name: "Copy Project Name", exact: true })
      .click();
    const copiedProjectName = await page.evaluate(() =>
      navigator.clipboard.readText(),
    );
    check(
      copiedProjectName === "Lifecycle Project",
      `Copy Project Name copied "${copiedProjectName}".`,
    );
    console.log("PASS pure-browser-project-copy-and-reveal-visibility");

    await revealProjectControls(lifecycleProjectId);
    await lifecycleRow
      .getByRole("button", { name: "Project actions", exact: true })
      .click();
    await page
      .getByRole("menuitem", { name: "Project Settings", exact: true })
      .click();
    const projectSettings = page.getByRole("dialog", { name: "Settings" });
    await projectSettings.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await page.waitForFunction(
      (projectId) =>
        document.activeElement?.getAttribute("data-project-card") === projectId,
      lifecycleProjectId,
      { timeout: DEFAULT_TIMEOUT },
    );
    await projectSettings.getByRole("button", { name: "Done" }).click();
    await projectSettings.waitFor({
      state: "hidden",
      timeout: DEFAULT_TIMEOUT,
    });
    console.log("PASS pure-browser-project-settings-focus");

    const disposableRoot = path.join(home, "projects", "Disposable Project");
    mkdirSync(disposableRoot, { recursive: true });
    await createProjectThroughUi(page, "Disposable Project", disposableRoot);
    const disposableProjectId = await projectIdByName(
      page,
      "Disposable Project",
    );
    const disposableRow = await revealProjectControls(disposableProjectId);
    await disposableRow
      .getByRole("button", { name: "Project actions", exact: true })
      .click();
    await page
      .getByRole("menuitem", { name: "Delete Project", exact: true })
      .click();
    const deleteProjectDialog = page.getByRole("dialog", {
      name: "Delete project",
    });
    await deleteProjectDialog.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await deleteProjectDialog
      .getByRole("button", { name: "Delete project", exact: true })
      .click();
    await page.waitForFunction(
      () =>
        document.querySelector(
          '[data-folder-header][aria-label="Disposable Project"]',
        ) === null,
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    console.log("PASS pure-browser-project-delete");

    // ------------------------------------------------- archived thread section
    // One host-wide Archived group collects archived rows from every project and
    // the hidden scratch space, sits below the project groups and above the
    // Settings footer, and collapses without losing a row.
    const archivedSection = page.locator('section[aria-label="Archived"]');
    await archivedSection.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const archivedHeader = archivedSection.locator("xpath=./button");
    await archivedHeader.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const folderThreadCard = (groupName, threadId) =>
      page
        .locator(`[data-folder-header][aria-label="${groupName}"]`)
        .locator("xpath=ancestor::li[1]")
        .locator(`[data-thread-card][data-thread-id="${threadId}"]`);
    const archiveFromGroup = async (groupName, threadId) => {
      const inArchive = archivedSection.locator(
        `[data-thread-card][data-thread-id="${threadId}"]`,
      );
      if ((await inArchive.count()) > 0) {
        return;
      }
      const card = folderThreadCard(groupName, threadId);
      await card.hover();
      await card
        .getByRole("button", { name: "Archive thread", exact: true })
        .click();
      await inArchive.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    };

    await archiveFromGroup("Lifecycle Project", copyId);
    const noProjectFolderRow = page
      .locator('[data-folder-header][aria-label="No Project"]')
      .locator("xpath=ancestor::li[1]");
    const noProjectActiveCard = noProjectFolderRow
      .locator("[data-thread-card]")
      .first();
    await noProjectActiveCard.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const noProjectActiveId =
      await noProjectActiveCard.getAttribute("data-thread-id");
    check(
      typeof noProjectActiveId === "string" && noProjectActiveId.length > 0,
      "The No Project group must expose an active thread to archive.",
    );

    // Every project group and No Project stay mounted above the fixed Archived
    // section, which sits immediately above the Settings footer at any length.
    await archivedSection.scrollIntoViewIfNeeded();
    const layout = await page.evaluate(() => {
      const box = (element) => {
        const rect = element.getBoundingClientRect();
        return { top: rect.top, bottom: rect.bottom };
      };
      const archived = document.querySelector('section[aria-label="Archived"]');
      const noProject = document.querySelector(
        '[data-folder-header][aria-label="No Project"]',
      );
      const settings = document.querySelector('button[aria-label="Settings"]');
      return {
        archived: box(archived),
        projects: [...document.querySelectorAll("[data-folder-header]")].map(
          box,
        ),
        noProject: box(noProject),
        settings: box(settings),
      };
    });
    check(
      layout.projects.every((project) => layout.archived.top >= project.bottom),
      "The Archived group does not sit below every project group.",
    );
    check(
      layout.archived.top >= layout.noProject.bottom,
      "The Archived group does not sit below the No Project group.",
    );
    check(
      layout.settings.top >= layout.archived.bottom,
      "The Archived group does not sit above the Settings footer.",
    );
    await archiveFromGroup("No Project", noProjectActiveId);

    const archivedBefore = await archivedSection
      .locator("[data-thread-card]")
      .count();
    check(
      archivedBefore >= 3,
      `The Archived group should list the project and scratch rows, saw ${archivedBefore}.`,
    );
    await archivedHeader.click();
    await page.waitForFunction(
      () =>
        document
          .querySelector('section[aria-label="Archived"] > button')
          ?.getAttribute("aria-expanded") === "false",
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      (await archivedSection.locator("[data-thread-card]").count()) === 0,
      "Collapsing the Archived group left archived rows mounted.",
    );
    await archivedHeader.click();
    await page.waitForFunction(
      () =>
        document
          .querySelector('section[aria-label="Archived"] > button')
          ?.getAttribute("aria-expanded") === "true",
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    const archivedAfter = await archivedSection
      .locator("[data-thread-card]")
      .count();
    check(
      archivedAfter === archivedBefore,
      `Expanding the Archived group restored ${archivedAfter} of ${archivedBefore} rows.`,
    );
    await screenshot(page, screenshotDir, "p13-archived-section");

    const archivedCopyCard = archivedSection.locator(
      `[data-thread-card][data-thread-id="${copyId}"]`,
    );
    await archivedCopyCard.hover();
    await archivedCopyCard
      .getByRole("button", { name: "Unarchive thread", exact: true })
      .click();
    await page.waitForFunction(
      (id) =>
        document.querySelector(
          `section[aria-label="Archived"] [data-thread-card][data-thread-id="${id}"]`,
        ) === null,
      copyId,
      { timeout: DEFAULT_TIMEOUT },
    );
    await folderThreadCard("Lifecycle Project", copyId).waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    console.log("PASS pure-browser-archived-section-unarchive");

    const archivedActionCard = archivedSection.locator(
      `[data-thread-card][data-thread-id="${archiveId}"]`,
    );
    await archivedActionCard.hover();
    await archivedActionCard
      .getByRole("button", { name: "Thread actions", exact: true })
      .click();
    await page.getByRole("menuitem", { name: "Rename", exact: true }).click();
    const archivedTitleInput = archivedActionCard.getByRole("textbox", {
      name: "Thread title",
    });
    await archivedTitleInput.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const archivedRenamedTitle = "Archived lifecycle renamed";
    await archivedTitleInput.fill(archivedRenamedTitle);
    await archivedTitleInput.press("Enter");
    await page.waitForFunction(
      ({ id, title }) =>
        document
          .querySelector(
            `section[aria-label="Archived"] [data-thread-card][data-thread-id="${id}"]`,
          )
          ?.getAttribute("aria-label") === title,
      { id: archiveId, title: archivedRenamedTitle },
      { timeout: DEFAULT_TIMEOUT },
    );

    await archivedActionCard.hover();
    await archivedActionCard
      .getByRole("button", { name: "Thread actions", exact: true })
      .click();
    await page.getByRole("menuitem", { name: "Copy", exact: true }).click();
    await page
      .getByRole("menuitem", { name: "Thread name", exact: true })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await page
      .getByRole("menuitem", { name: "Thread name", exact: true })
      .click();
    const archivedCopiedName = await page.evaluate(() =>
      navigator.clipboard.readText(),
    );
    check(
      archivedCopiedName === archivedRenamedTitle,
      `Copy Thread name from an archived row copied "${archivedCopiedName}".`,
    );

    await archivedActionCard.hover();
    await archivedActionCard
      .getByRole("button", { name: "Thread actions", exact: true })
      .click();
    await page.getByRole("menuitem", { name: "Delete", exact: true }).click();
    const archivedDeleteDialog = page.getByRole("dialog", {
      name: "Delete thread",
    });
    await archivedDeleteDialog.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await archivedDeleteDialog
      .getByRole("button", { name: "Delete thread", exact: true })
      .click();
    await page.waitForFunction(
      (id) =>
        document.querySelector(
          `section[aria-label="Archived"] [data-thread-card][data-thread-id="${id}"]`,
        ) === null,
      archiveId,
      { timeout: DEFAULT_TIMEOUT },
    );
    console.log("PASS pure-browser-archived-section-actions");

    // --------------------------------------------------------- agent brand marks
    // Every provider row carries its brand mark in the Agents column, and the
    // model trigger shows the selected model's name beside its own labeled mark
    // instead of repeating the provider display name.
    const brandTrigger = page.locator("#composer-model");
    await brandTrigger.click();
    const brandAgents = page.getByRole("listbox", { name: "Agents" });
    await brandAgents.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await brandAgents.locator('[data-agent-logo="codex"]').count()) >= 1,
      "The Agents column does not show the Codex brand mark.",
    );
    check(
      (await brandAgents.locator('[data-agent-logo="claude"]').count()) >= 1,
      "The Agents column does not show the Claude brand mark.",
    );
    await brandAgents
      .getByRole("option", { name: "Codex", exact: true })
      .click();
    await page
      .getByRole("listbox", { name: "Models" })
      .getByRole("option", { name: "GPT-6-Luna", exact: true })
      .click();
    const brandTriggerText = ((await brandTrigger.textContent()) ?? "").trim();
    check(
      brandTriggerText.includes("GPT-6-Luna"),
      `The model trigger lost the selected model name: "${brandTriggerText}".`,
    );
    check(
      !brandTriggerText.includes("Codex"),
      `The model trigger still repeats the provider display name: "${brandTriggerText}".`,
    );
    check(
      (await brandTrigger.getByRole("img", { name: "Codex" }).count()) === 1,
      "The model trigger does not expose a labeled Codex brand mark.",
    );
    // Reopen the cascade so the screenshot captures both the brand marks and
    // the model-only trigger they belong to.
    await brandTrigger.click();
    if (!(await brandAgents.isVisible().catch(() => false))) {
      await brandTrigger.click();
    }
    await brandAgents.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "p14-agent-logos");
    await page.keyboard.press("Escape");
    console.log("PASS pure-browser-agent-brand-marks");

    // --------------------------------------------------------- session detail
    // A seeded completed conversation drives the whole session-detail surface: an expanded work
    // log, an on-demand workspace preview, the sticky two-field question and a live child view
    // with its own approval.
    const detailFixture = seedSessionDetailFixtures(home);
    await page.reload({ waitUntil: "networkidle" });
    await selectProject(page, "Session Detail Project");
    await openSeededThread(page, detailFixture.threadId);
    await waitForBodyText(page, "Session detail answer");

    const workLog = page.locator("[data-work-log-summary]");
    await workLog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await workLog.click();
    const readRow = page.locator('[data-tool-call-id="call-read"]');
    await readRow.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await page.locator('[data-tool-call-id="call-command"]').count()) === 1,
      "The work log did not mount the command entry.",
    );
    await readRow.locator("button").first().click();
    await page
      .getByRole("button", { name: "Load preview" })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await page.getByRole("button", { name: "Load preview" }).click();
    await waitForBodyText(page, "E2E PREVIEW CONTENT");
    await screenshot(page, screenshotDir, "sd1-work-log-and-file-preview");

    const questionHeading = page.getByText("The agent has a question");
    await questionHeading.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await page.getByRole("button", { name: "Production", exact: true }).click();
    await screenshot(page, screenshotDir, "sd2-question-panel");
    await page.getByRole("button", { name: "Next", exact: true }).click();
    await page
      .getByRole("textbox", { name: "Explain the rollout rationale" })
      .fill("because it is safe");
    await screenshot(page, screenshotDir, "sd2b-question-step-two");
    await page.getByRole("button", { name: "Submit", exact: true }).click();
    await questionHeading.waitFor({
      state: "hidden",
      timeout: DEFAULT_TIMEOUT,
    });
    await waitForBodyText(page, "because it is safe");

    const childRow = page.locator(
      '[data-session-context-running-run="sa-e2e-detail"]',
    );
    await childRow.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await childRow.click();
    const childView = page.locator('[data-subagent-view="sa-e2e-detail"]');
    await childView.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await childView
      .getByText("Child inspected the workspace")
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await childView
      .getByRole("button", { name: /Approve child-approval-e2e/i })
      .click();
    await childView
      .getByText(/child-approval-e2e\s*·\s*approved/)
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "sd3-subagent-child-view");
    console.log("PASS pure-browser-session-detail");

    // ---------------------------------------------------------------- follow latest
    // A long streamed answer overflows the timeline: wheeling up pauses
    // following, and wheeling back to the bottom resumes it while the answer
    // keeps arriving.
    const followTimelineSelector = '[data-testid="virtual-timeline-scroll"]';
    const readTimelineScroll = () =>
      page.evaluate((selector) => {
        const element = document.querySelector(selector);
        if (!element) return null;
        return {
          top: element.scrollTop,
          max: element.scrollHeight - element.clientHeight,
          distance:
            element.scrollHeight - element.clientHeight - element.scrollTop,
        };
      }, followTimelineSelector);
    setCodexMode("long");
    // The seeded thread can still be settling after its child approval; start
    // the overflow probe on a fresh conversation in the same project so the
    // baseline is empty and the turn is not blocked by the previous run.
    await createThreadThroughUi(page, "main");
    await selectCodexModel(page);
    const overflowBaseline = 0;
    await submitViaForm(page, "long streaming follow probe");
    await page.waitForFunction(
      ({ selector, baseline }) => {
        const element = document.querySelector(selector);
        return (
          element !== null &&
          element.scrollHeight - element.clientHeight > baseline + 600
        );
      },
      { selector: followTimelineSelector, baseline: overflowBaseline },
      { timeout: LONG_TIMEOUT },
    );
    const followBox = await page.locator(followTimelineSelector).boundingBox();
    check(followBox !== null, "Timeline bounding box missing.");
    await page.mouse.move(
      followBox.x + followBox.width / 2,
      followBox.y + followBox.height / 2,
    );
    // Wheel up until the viewport is clearly above the bottom.
    for (let step = 0; step < 20; step += 1) {
      await page.mouse.wheel(0, -1200);
      await delay(40);
      const scroll = await readTimelineScroll();
      check(scroll !== null, "Timeline scroller disappeared.");
      if (scroll.distance > 400) break;
    }
    const pausedBefore = await readTimelineScroll();
    await delay(450);
    const pausedAfter = await readTimelineScroll();
    check(
      pausedAfter.max > pausedBefore.max,
      "The long answer stopped streaming before the pause check.",
    );
    check(
      pausedAfter.distance > 400,
      `Scrolling up did not pause following: ${JSON.stringify(pausedAfter)}.`,
    );
    // Wheel back to the bottom; a bounded loop avoids assuming a wheel scale.
    // Only the virtualizer's own `scrollEndThreshold` (4px) counts as reaching
    // the bottom, so the loop aims inside that band.
    for (let step = 0; step < 40; step += 1) {
      await page.mouse.wheel(0, 4000);
      await delay(40);
      const scroll = await readTimelineScroll();
      check(scroll !== null, "Timeline scroller disappeared.");
      if (scroll.distance <= 4) break;
    }
    const resumedBefore = await readTimelineScroll();
    await delay(500);
    const resumedAfter = await readTimelineScroll();
    check(
      resumedAfter.max > resumedBefore.max,
      "The long answer stopped streaming before the resume check.",
    );
    check(
      resumedAfter.distance <= 80,
      `Returning to the bottom did not resume following: ${JSON.stringify(resumedAfter)}.`,
    );
    check(
      resumedAfter.top >
        resumedBefore.top + (resumedAfter.max - resumedBefore.max) * 0.5,
      `Following resumed but did not keep up: before=${JSON.stringify(resumedBefore)} after=${JSON.stringify(resumedAfter)}.`,
    );
    await screenshot(page, screenshotDir, "sd4-follow-latest-resume");
    setCodexMode("fast");
    console.log("PASS pure-browser-follow-latest-on-scroll");

    // ---------------------------------------------------------------- queue delete
    // Deleting a queued message only removes that future turn. The active turn
    // is still waiting for approval, so the thread must stay in that state
    // instead of reading as a restart-interrupted run.
    const queueDeleteHello = await helloCount(page);
    await createThreadThroughUi(page, "main");
    await selectCodexModel(page);
    setCodexMode("slow-approval");
    await submitViaForm(page, "queue delete anchor");
    await page.getByRole("button", { name: "Approve", exact: true }).waitFor({
      state: "visible",
      timeout: LONG_TIMEOUT,
    });
    // While a turn runs the send control is Stop; Enter queues the follow-up.
    const queueDeleteComposer = page.getByRole("textbox", { name: "Message" });
    await queueDeleteComposer.fill("queue delete alpha");
    await queueDeleteComposer.press("Enter");
    await queueDeleteComposer.fill("queue delete beta");
    await queueDeleteComposer.press("Enter");
    const deleteQueue = page.locator('section[aria-label="Queued turns"]');
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label="Queued turns"] ul li')
          .length === 2,
      { timeout: DEFAULT_TIMEOUT },
    );
    await deleteQueue
      .locator("ul li")
      .nth(0)
      .getByRole("button", { name: "Delete" })
      .click();
    const deleteQueuedDialog = page.getByRole("dialog");
    await deleteQueuedDialog.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await deleteQueuedDialog
      .getByRole("button", { name: "Delete message", exact: true })
      .click();
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label="Queued turns"] ul li')
          .length === 1,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      (await page.getByText("Turn interrupted", { exact: true }).count()) === 0,
      "Deleting a queued message marked the thread as restart-interrupted.",
    );
    check(
      await page
        .getByRole("button", { name: "Approve", exact: true })
        .isVisible(),
      "Deleting a queued message disturbed the active approval-waiting turn.",
    );
    await screenshot(page, screenshotDir, "qd1-queue-delete-preserves-state");
    console.log("PASS pure-browser-queue-delete-preserves-thread-state");
    setCodexMode("fast");
    await page.getByRole("button", { name: "Approve", exact: true }).click();
    await waitHello(page, queueDeleteHello + 2, LONG_TIMEOUT);

    check(pageErrors.length === 0, `Page errors: ${pageErrors.join("\n")}`);
    await context.close();
    await browser.close();
    browser = null;
    console.log("E2E profile PASS: pure-browser");
  } catch (error) {
    if (browser) {
      try {
        await browser.close();
      } catch {
        // ignore
      }
    }
    fail(
      `pure-browser profile failed: ${error?.stack ?? error?.message ?? error}`,
    );
  } finally {
    await serve.stop();
  }
}

/**
 * Desktop-bridge profile: one local embedded host administering two remote
 * headless hosts, driven through the real workbench with an injected Tauri IPC
 * bridge. The local page is the browser origin for every remote connection.
 */
async function runDesktopBridgeProfile({
  repoRoot,
  screenshotDir,
  chromeExecutable,
  braidBin,
}) {
  console.log("E2E profile: desktop-bridge multi-host");
  const { childPath, setCodexMode } = createFakeCliEnvironment(repoRoot, false);
  const localHome = createIsolatedHome(
    "desktop-local",
    'display_name = "Local Workbench"\n',
  );
  const remote1Home = createIsolatedHome("desktop-remote1");
  const remote2Home = createIsolatedHome("desktop-remote2");
  const remote1Port = await freeLoopbackPort();
  const remote2Port = await freeLoopbackPort();

  const baseEnv = { ...process.env, PATH: childPath };
  const localServe = startServe(
    braidBin,
    ["serve", "--bind", "127.0.0.1:0", "--local-embedded", "--pair"],
    { cwd: repoRoot, env: { ...baseEnv, HOME: localHome } },
  );
  let remote1Serve = null;
  let remote2Serve = null;
  let browser = null;
  try {
    const local = await localServe.ready();
    const localBase = `http://${local.address}`;
    const localWww = `ws://${local.address}/ws/rpc`;
    const localToken = (
      await redeemPairingCode(localBase, local.code, "e2e-local-session")
    ).token;
    const health = await harnessJson(localBase, null, "GET", "/api/health");
    check(health.host_id, "The local host reported no identity.");

    const remoteConfig = (name) =>
      `display_name = "${name}"\nallowed_origins = ["${localBase}"]\n`;
    writeFileSync(
      path.join(remote1Home, ".braid", "config.toml"),
      remoteConfig("Remote One"),
    );
    writeFileSync(
      path.join(remote2Home, ".braid", "config.toml"),
      remoteConfig("Remote Two"),
    );
    remote1Serve = startServe(
      braidBin,
      ["serve", "--bind", `127.0.0.1:${remote1Port}`, "--pair"],
      { cwd: repoRoot, env: { ...baseEnv, HOME: remote1Home } },
    );
    remote2Serve = startServe(
      braidBin,
      ["serve", "--bind", `127.0.0.1:${remote2Port}`, "--pair"],
      { cwd: repoRoot, env: { ...baseEnv, HOME: remote2Home } },
    );
    const remote1 = await remote1Serve.ready();
    const remote2 = await remote2Serve.ready();
    const remote1Base = `http://${remote1.address}`;
    const remote2Base = `http://${remote2.address}`;

    const registered1 = await harnessJson(
      localBase,
      localToken,
      "POST",
      "/api/hosts",
      {
        display_name: "Remote One",
        base_url: remote1Base,
        pairing_code: remote1.code,
      },
    );
    const registered2 = await harnessJson(
      localBase,
      localToken,
      "POST",
      "/api/hosts",
      {
        display_name: "Remote Two",
        base_url: remote2Base,
        pairing_code: remote2.code,
      },
    );
    check(
      registered1.host_id !== health.host_id &&
        registered2.host_id !== health.host_id,
      "Registered remote hosts must not reuse the local identity.",
    );
    // A second device token on Remote Two lets the harness drive a turn there
    // while the workbench shows another host.
    const remote2Token = (
      await redeemPairingCode(
        remote2Base,
        mintPairingCode(braidBin, remote2Home),
        "e2e-harness",
      )
    ).token;

    browser = await chromium.launch({
      executablePath: chromeExecutable,
      headless: true,
      args: ["--no-sandbox", "--disable-setuid-sandbox"],
    });
    const context = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      acceptDownloads: true,
    });
    await context.addInitScript(
      ({ endpoint }) => {
        window.__trayCalls = [];
        window.__trayMenuCalls = [];
        window.__revealCalls = [];
        window.__eventCallbacks = new Map();
        window.__eventListeners = new Map();
        let nextCallbackId = 1;
        let nextEventId = 1;
        window.__TAURI_INTERNALS__ = {
          transformCallback: (callback, once) => {
            const id = nextCallbackId;
            nextCallbackId += 1;
            window.__eventCallbacks.set(id, { callback, once });
            return id;
          },
          unregisterCallback: (id) => {
            window.__eventCallbacks.delete(id);
          },
          invoke: async (command, args) => {
            if (command === "get_local_host_endpoint") return endpoint;
            if (command === "update_tray_badge") {
              window.__trayCalls.push(args?.count ?? null);
              return null;
            }
            if (command === "update_tray_menu") {
              window.__trayMenuCalls.push(args?.model);
              return null;
            }
            if (command === "pick_directory") {
              return window.__pickDirectoryQueue?.shift() ?? null;
            }
            if (command === "reveal_in_file_manager") {
              window.__revealCalls.push(args?.path ?? null);
              return null;
            }
            if (
              command === "open_in_external_editor" ||
              command === "window_control"
            ) {
              return null;
            }
            if (command === "plugin:event|listen") {
              const eventId = nextEventId;
              nextEventId += 1;
              window.__eventListeners.set(eventId, {
                event: args?.event,
                handler: args?.handler,
              });
              return eventId;
            }
            if (command === "plugin:event|unlisten") {
              window.__eventListeners.delete(args?.eventId);
              return null;
            }
            throw new Error(`unexpected desktop command: ${command}`);
          },
        };
        window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
          unregisterListener: (_event, eventId) => {
            window.__eventListeners.delete(eventId);
          },
        };
      },
      {
        endpoint: {
          host_id: health.host_id,
          ws_url: localWww,
          http_url: localBase,
          session_token: localToken,
        },
      },
    );
    const page = await context.newPage();
    const pageErrors = [];
    page.on("pageerror", (error) => {
      pageErrors.push(String(error?.message ? error.message : error));
    });

    await page.goto(localBase, { waitUntil: "networkidle" });
    await page
      .locator('section[data-testid="host-switcher"]')
      .waitFor({ state: "attached", timeout: DEFAULT_TIMEOUT });
    // Host trigger is in the composer context bar (fresh draft/home view).
    await page
      .getByTestId("sidebar-toolbar")
      .getByRole("button", { name: "New Thread", exact: true })
      .click();
    const desktopPicker = page.getByRole("dialog", { name: "Choose project" });
    if (
      await desktopPicker
        .waitFor({ state: "visible", timeout: 1_500 })
        .then(() => true)
        .catch(() => false)
    ) {
      await page.keyboard.press("Escape");
      await desktopPicker.waitFor({
        state: "hidden",
        timeout: DEFAULT_TIMEOUT,
      });
    }
    await page.locator('[aria-label^="Switch host:"]').first().click();
    await page
      .locator('section[data-testid="host-switcher"]')
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[data-testid="host-switcher"] li')
          .length === 3,
      { timeout: DEFAULT_TIMEOUT },
    );
    for (const name of ["Local Workbench", "Remote One", "Remote Two"]) {
      await waitForHostStatus(page, name, "Connected", DEFAULT_TIMEOUT);
    }
    await screenshot(page, screenshotDir, "d1-three-hosts-connected");
    await page.keyboard.press("Escape");
    console.log("PASS desktop-switcher-lists-three-connected-hosts");

    // ---------------------------------------------------------- local project
    const localProjectRoot = path.join(localHome, "projects", "Local Project");
    const remote1ProjectRoot = path.join(
      remote1Home,
      "projects",
      "Remote One Project",
    );
    const remote2ProjectRoot = path.join(
      remote2Home,
      "projects",
      "Remote Two Project",
    );
    mkdirSync(localProjectRoot, { recursive: true });
    mkdirSync(remote1ProjectRoot, { recursive: true });
    mkdirSync(remote2ProjectRoot, { recursive: true });
    await createNativeProjectThroughUi(page, "Local Project", localProjectRoot);
    await projectFolder(page, "Local Project").waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    check(
      (await projectFolder(page, "Remote One Project").count()) === 0,
      "A remote project leaked into the local list.",
    );

    // ---------------------------------------------------------- Remote One list
    await selectHost(page, "Remote One");
    await createProjectThroughUi(
      page,
      "Remote One Project",
      remote1ProjectRoot,
    );
    await screenshot(page, screenshotDir, "d2-remote-one-project-list");
    console.log("PASS desktop-switch-and-remote-one-project-list");

    // ---------------------------------------------------------- Remote Two setup
    await selectHost(page, "Remote Two");
    await createProjectThroughUi(
      page,
      "Remote Two Project",
      remote2ProjectRoot,
    );
    await selectProject(page, "Remote Two Project");
    await createThreadThroughUi(page, "main");
    await selectCodexModel(page);
    await submitViaForm(page, "remote two hello");
    await waitForBodyText(page, "hello from fake");
    const remote2Projects = await harnessJson(
      remote2Base,
      remote2Token,
      "GET",
      "/api/projects",
    );
    const remote2Project = (remote2Projects.projects ?? []).find(
      (project) => project.name === "Remote Two Project",
    );
    check(remote2Project, "Remote Two persisted no project.");
    const remote2Threads = await harnessJson(
      remote2Base,
      remote2Token,
      "GET",
      `/api/projects/${remote2Project.project_id}/threads`,
    );
    const remote2Thread = (remote2Threads.threads ?? [])[0];
    check(remote2Thread, "Remote Two persisted no thread.");

    // ---------------------------------------------------------- isolation
    // A reload re-bootstraps the connection pool and refetches each host's
    // project list, so the isolation check reads committed rows rather than a
    // query cache captured before the projects existed.
    await page.reload({ waitUntil: "networkidle" });
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[data-testid="host-switcher"] li')
          .length === 3,
      { timeout: DEFAULT_TIMEOUT },
    );
    for (const name of ["Local Workbench", "Remote One", "Remote Two"]) {
      await waitForHostStatus(page, name, "Connected", DEFAULT_TIMEOUT);
    }
    await projectFolder(page, "Local Project").waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    check(
      (await projectFolder(page, "Remote One Project").count()) === 0 &&
        (await projectFolder(page, "Remote Two Project").count()) === 0,
      "Remote projects leaked into the local project list.",
    );
    await selectHost(page, "Remote One");
    await projectFolder(page, "Remote One Project").waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    console.log("PASS desktop-host-scoped-project-lists");

    // ---------------------------------------------------------- cross-host approval
    // Remote One is active while Remote Two reports the approval, proving the
    // inbox and tray aggregate an inactive host's pending turn.
    setCodexMode("approval");
    await harnessRpc(
      `ws://${remote2.address}/ws/rpc`,
      remote2Token,
      "message_submit",
      {
        thread_id: remote2Thread.thread_id,
        message: { text: "cross host approval", attachments: [] },
        dispatch_mode: "start_immediately",
        delivery_intent: "auto",
        provider: "codex",
        model: "",
        reasoning_effort: null,
        permission_mode: "supervised",
        interaction_mode: "normal",
      },
    );
    const badge = await waitForTrayBadge(
      page,
      (value) => typeof value === "number" && value >= 1,
      "pending approval counted",
      LONG_TIMEOUT,
    );
    const menu = await waitForTrayMenu(
      page,
      (model) =>
        model?.totalPendingApprovals === badge &&
        Array.isArray(model?.hosts) &&
        model.hosts.length === 3 &&
        model.hosts.filter(
          (host) => host.active === true && host.displayName === "Remote One",
        ).length === 1 &&
        Array.isArray(model?.recentThreads),
      "published menu matches the pending badge",
      LONG_TIMEOUT,
    );
    check(
      menu.totalPendingApprovals === badge,
      `Tray menu count ${menu.totalPendingApprovals} differs from badge ${badge}.`,
    );
    check(
      Array.isArray(menu.hosts) && menu.hosts.length === 3,
      `Tray menu expected 3 host rows, got ${JSON.stringify(menu.hosts)}.`,
    );
    check(
      menu.hosts.filter(
        (host) => host.active === true && host.displayName === "Remote One",
      ).length === 1,
      `Tray menu expected one active Remote One row, got ${JSON.stringify(menu.hosts)}.`,
    );
    check(
      Array.isArray(menu.recentThreads),
      "Tray menu recentThreads is not an array.",
    );
    // Switch to Remote Two and approve inline inside the thread timeline.
    await selectHost(page, "Remote Two");
    await selectProject(page, "Remote Two Project");
    // The turn is still waiting for approval, so the row is in the Working rail.
    const workingCard = page
      .locator('section[data-inbox-section="working"] [data-thread-card]')
      .first();
    await workingCard.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await workingCard.click();
    const approveBtn = page.getByRole("button", { name: /^Approve$/i }).first();
    await approveBtn.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    await approveBtn.click();
    await waitForTrayBadge(
      page,
      (value) => value === null,
      "tray cleared after approval",
      LONG_TIMEOUT,
    );
    const clearedMenu = await waitForTrayMenu(
      page,
      (model) => model?.totalPendingApprovals === 0,
      "menu count cleared after approval",
      LONG_TIMEOUT,
    );
    check(
      clearedMenu.totalPendingApprovals === 0,
      `Tray menu did not clear to zero: ${clearedMenu.totalPendingApprovals}.`,
    );
    // A resolved inline approval can leave an inert overlay mounted; dismiss
    // any transient dialog before switching hosts again.
    await page.keyboard.press("Escape");
    await delay(200);
    await selectHost(page, "Remote One");
    setCodexMode("fast");
    await screenshot(page, screenshotDir, "d4-tray-cleared");
    console.log(
      `PASS desktop-cross-host-inline-approval-and-tray-badge-${badge}-menu-${menu.totalPendingApprovals}`,
    );

    // ---------------------------------------------------------- outage and restart
    // A crash-like termination proves the reconnect loop instead of relying on
    // the graceful shutdown path to close the listener socket.
    await remote2Serve.stop({ force: true });
    await waitForHostStatus(
      page,
      "Remote Two",
      "Reconnecting",
      DEFAULT_TIMEOUT,
    );
    await waitForHostStatus(
      page,
      "Local Workbench",
      "Connected",
      DEFAULT_TIMEOUT,
    );
    await waitForHostStatus(page, "Remote One", "Connected", DEFAULT_TIMEOUT);
    await screenshot(page, screenshotDir, "d3-remote-two-reconnecting");
    console.log("PASS desktop-remote-two-disconnect-isolated-reconnecting");

    remote2Serve = startServe(
      braidBin,
      ["serve", "--bind", `127.0.0.1:${remote2Port}`, "--pair"],
      { cwd: repoRoot, env: { ...baseEnv, HOME: remote2Home } },
    );
    await remote2Serve.ready();
    await waitForHostStatus(page, "Remote Two", "Connected", LONG_TIMEOUT);
    await screenshot(page, screenshotDir, "d5-remote-two-reconnected");
    console.log("PASS desktop-remote-two-reconnect");

    // ---------------------------------------------------------- project reveal
    // The local embedded host owns the checkout on this machine, so its project
    // menu reveals the exact root path through the native bridge.
    await selectHost(page, "Local Workbench");
    await projectFolder(page, "Local Project").waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    const localProjects = await harnessJson(
      localBase,
      localToken,
      "GET",
      "/api/projects",
    );
    const localProject = (localProjects.projects ?? []).find(
      (project) => project.name === "Local Project",
    );
    check(localProject, "The local host persisted no Local Project row.");
    const localProjectRow = projectFolder(page, "Local Project").locator(
      "xpath=ancestor::li[1]",
    );
    await localProjectRow.locator("[data-folder-header]").hover();
    await page.waitForFunction(
      () => {
        const header = document.querySelector(
          '[data-folder-header][aria-label="Local Project"]',
        );
        const controls = header?.parentElement?.querySelector(
          '[aria-label="Project actions"]',
        )?.parentElement;
        return (
          controls !== null &&
          controls !== undefined &&
          getComputedStyle(controls).opacity === "1"
        );
      },
      undefined,
      { timeout: DEFAULT_TIMEOUT },
    );
    await localProjectRow
      .getByRole("button", { name: "Project actions", exact: true })
      .click();
    await page
      .getByRole("menuitem", { name: "Reveal in Finder", exact: true })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "d6-project-reveal");
    await page
      .getByRole("menuitem", { name: "Reveal in Finder", exact: true })
      .click();
    await page.waitForFunction(
      (rootPath) =>
        Array.isArray(window.__revealCalls) &&
        window.__revealCalls.includes(rootPath),
      localProject.root_path,
      { timeout: DEFAULT_TIMEOUT },
    );
    console.log("PASS desktop-project-reveal-in-file-manager");

    await waitForHostStatus(
      page,
      "Local Workbench",
      "Connected",
      DEFAULT_TIMEOUT,
    );
    await waitForHostStatus(page, "Remote One", "Connected", DEFAULT_TIMEOUT);
    check(pageErrors.length === 0, `Page errors: ${pageErrors.join("\n")}`);
    await context.close();
    await browser.close();
    browser = null;
    console.log("E2E profile PASS: desktop-bridge");
  } catch (error) {
    if (browser) {
      try {
        await browser.close();
      } catch {
        // ignore
      }
    }
    fail(
      `desktop-bridge profile failed: ${error?.stack ?? error?.message ?? error}`,
    );
  } finally {
    await localServe.stop();
    if (remote1Serve) await remote1Serve.stop();
    if (remote2Serve) await remote2Serve.stop();
  }
}

async function main() {
  const repoRoot = process.cwd();
  const { screenshotDir, legacy } = parseArgs(process.argv);
  mkdirSync(screenshotDir, { recursive: true });
  const chromeExecutable = findChromeExecutable();
  const braidBin = ensureBuiltArtifacts(repoRoot);

  if (legacy) {
    await runLegacyProfile({
      repoRoot,
      screenshotDir,
      chromeExecutable,
      braidBin,
    });
    return;
  }

  await runPureBrowserProfile({
    repoRoot,
    screenshotDir,
    chromeExecutable,
    braidBin,
  });
  await runDesktopBridgeProfile({
    repoRoot,
    screenshotDir,
    chromeExecutable,
    braidBin,
  });
  console.log("E2E RESULT: PASS (both profiles asserted)");
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});

/** Bounded filesystem polling; no test synchronization relies on a bare sleep. */
async function waitForFs(predicate, description, timeout = DEFAULT_TIMEOUT) {
  const started = Date.now();
  let last = false;
  while (Date.now() - started < timeout) {
    last = predicate();
    if (last) return;
    await delay(100);
  }
  check(last, `Timed out waiting for filesystem condition: ${description}`);
}

/** Reads a same-origin authenticated HTTP projection through the browser. */
async function apiJson(page, urlPath) {
  return page.evaluate(async (target) => {
    const response = await fetch(target, { credentials: "same-origin" });
    if (!response.ok) {
      throw new Error(`${target} returned HTTP ${response.status}`);
    }
    return response.json();
  }, urlPath);
}

/** Clears live PTYs left by terminal scenarios before testing the clean guard. */
async function closeRunningPtySessions(page, workspaceId) {
  const target = `/api/workspaces/${workspaceId}/pty`;
  const live = ((await apiJson(page, target)).sessions ?? []).filter(
    (session) => session.status !== "exited",
  );
  for (const session of live) {
    await page.evaluate(async (sessionId) => {
      const response = await fetch(
        `/api/pty/${encodeURIComponent(sessionId)}`,
        {
          method: "DELETE",
          credentials: "same-origin",
        },
      );
      if (!response.ok) {
        throw new Error(`close PTY ${sessionId}: HTTP ${response.status}`);
      }
    }, session.session_id);
  }
  const deadline = Date.now() + DEFAULT_TIMEOUT;
  while (Date.now() < deadline) {
    const remaining = ((await apiJson(page, target)).sessions ?? []).some(
      (session) => session.status !== "exited",
    );
    if (!remaining) return;
    await delay(100);
  }
  check(false, `Running PTYs still block workspace ${workspaceId}.`);
}

async function projectIdByName(page, name) {
  const response = await apiJson(page, "/api/projects");
  const projects = Array.isArray(response) ? response : response.projects;
  check(Array.isArray(projects), "Projects API response is not a list.");
  const found = projects.find((project) => project.name === name);
  check(found, `Project "${name}" was not found on the host.`);
  return found.project_id;
}

async function workspacesOf(page, projectId) {
  const response = await apiJson(page, `/api/projects/${projectId}/workspaces`);
  return Array.isArray(response) ? response : response.workspaces;
}

/** Finds the thread in a project that currently owns queued turns. */
async function findThreadWithQueue(page, projectId) {
  const response = await apiJson(page, `/api/projects/${projectId}/threads`);
  const threads = Array.isArray(response) ? response : response.threads;
  for (const thread of threads) {
    const turnsResponse = await apiJson(
      page,
      `/api/threads/${thread.thread_id}/turns`,
    );
    const turns = Array.isArray(turnsResponse)
      ? turnsResponse
      : turnsResponse.turns;
    if (turns.some((turn) => turn.status === "queued")) {
      return { thread_id: thread.thread_id, turns };
    }
  }
  return null;
}

/** Sends one command over a fresh same-origin JSON-RPC socket. */
async function rawRpc(page, method, params) {
  return page.evaluate(
    ({ name, args }) =>
      new Promise((resolve, reject) => {
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("raw RPC timeout"));
        }, 15_000);
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e",
                protocol_version: 1,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: name,
                params: args,
              }),
            );
          } else if (frame.id === 2) {
            clearTimeout(timer);
            socket.close();
            resolve(frame.result ?? frame.error);
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("raw RPC socket error"));
        };
      }),
    { name: method, args: params },
  );
}

/** Sends one command over a fresh socket and requires an accepted receipt. */
async function acceptedCommandData(page, method, params) {
  const result = await rawRpc(page, method, params);
  const record = result !== null && typeof result === "object" ? result : {};
  check(
    record.error === undefined || record.error === null,
    `${method} was rejected: ${JSON.stringify(record.error ?? record)}`,
  );
  check(
    record.status === "accepted" || record.status === "already_accepted",
    `${method} answered ${String(record.status)}: ${JSON.stringify(record.error ?? record)}`,
  );
  return record.data;
}

/** Creates one thread through the host RPC and returns its committed row. */
async function createThreadViaRpc(page, projectId, title) {
  const data = await acceptedCommandData(page, "thread_create", {
    project_id: projectId,
    title,
    provider: "codex",
    model: "",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
  });
  const record = data !== null && typeof data === "object" ? data : {};
  const thread = typeof record.thread_id === "string" ? record : record.thread;
  check(
    thread !== null &&
      typeof thread === "object" &&
      typeof thread.thread_id === "string",
    `thread_create("${title}") returned no thread identity.`,
  );
  return thread;
}

/** The conversation card whose accessible title is exactly `title`. */
function cardByTitle(page, title) {
  return page.locator(
    `[data-thread-card][aria-label=${JSON.stringify(title)}]`,
  );
}

/**
 * Flat inbox rows whose visible project chip names `projectName`. The inbox
 * Active list shows every project's threads together, so the chip is the only
 * project association on the row.
 */
function projectGroupCards(page, projectName) {
  return page
    .locator(`[data-folder-header][aria-label="${projectName}"]`)
    .locator("xpath=ancestor::li[1]")
    .locator("[data-thread-card]");
}

/** Waits for a titled thread card to enter or leave a named sidebar section. */
async function waitForSectionTitle(page, sectionName, title, present) {
  await page.waitForFunction(
    ({ section, wanted, wantedPresent }) => {
      const root = document.querySelector(`section[aria-label="${section}"]`);
      const found =
        root !== null &&
        Array.from(root.querySelectorAll("[data-thread-card]")).some(
          (card) => card.getAttribute("aria-label") === wanted,
        );
      return found === Boolean(wantedPresent);
    },
    { section: sectionName, wanted: title, wantedPresent: present },
    { timeout: DEFAULT_TIMEOUT },
  );
}

/** Waits for a thread title to appear inside a project group's list or disappear. */
async function waitForProjectRow(page, title, present) {
  await page.waitForFunction(
    ({ wanted, wantedPresent }) => {
      const globalSections = 'section[aria-label="Archived"]';
      const found = Array.from(
        document.querySelectorAll("[data-thread-card]"),
      ).some(
        (card) =>
          card.getAttribute("aria-label") === wanted &&
          card.closest(globalSections) === null,
      );
      return found === Boolean(wantedPresent);
    },
    { wanted: title, wantedPresent: present },
    { timeout: DEFAULT_TIMEOUT },
  );
}

async function helloCount(page) {
  return page.evaluate(
    () => (document.body?.textContent.match(/hello from fake/g) ?? []).length,
  );
}

async function waitHello(page, minimum, timeout = LONG_TIMEOUT) {
  await page.waitForFunction(
    (target) =>
      (document.body?.textContent.match(/hello from fake/g) ?? []).length >=
      target,
    minimum,
    { timeout },
  );
}

async function waitForBadge(page, label, timeout = DEFAULT_TIMEOUT) {
  await page.waitForFunction(
    (text) =>
      Array.from(document.querySelectorAll("span,div")).some(
        (element) => element.textContent?.trim() === text,
      ),
    label,
    { timeout },
  );
}

/** Opens the composer Permissions menu and returns the matching entry. */
async function openPermissionEntry(page, label) {
  await page
    .getByRole("button", { name: /permissions/i })
    .first()
    .click();
  const role = label === "Plan mode" ? "menuitemcheckbox" : "menuitemradio";
  return page.getByRole(role, { name: label, exact: true });
}

/**
 * Picks the deterministic fake Codex model in the composer cascade. Hosts may
 * advertise another ready provider first, while the legacy scenarios script the
 * fake Codex CLI; the explicit choice keeps those turns deterministic.
 */
async function selectCodexModel(page) {
  await page.locator("#composer-model").click();
  const agents = page.getByRole("listbox", { name: "Agents" });
  await agents.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await agents.getByRole("option", { name: "Codex", exact: true }).click();
  await page
    .getByRole("listbox", { name: "Models" })
    .getByRole("option", { name: "GPT-6-Luna", exact: true })
    .click();
}

async function readPermission(page, label) {
  const entry = await openPermissionEntry(page, label);
  const checked = (await entry.getAttribute("aria-checked")) === "true";
  await page.keyboard.press("Escape");
  return checked;
}

async function setPermission(page, label, checked) {
  if (label === "Full Access") {
    // Full Access is a radio pair: leaving it means choosing Supervised.
    const entry = await openPermissionEntry(
      page,
      checked ? "Full Access" : "Supervised",
    );
    await entry.click();
    return;
  }
  const entry = await openPermissionEntry(page, label);
  if (((await entry.getAttribute("aria-checked")) === "true") !== checked) {
    await entry.click();
  } else {
    await page.keyboard.press("Escape");
  }
}

async function waitForPermission(
  page,
  label,
  checked,
  timeout = DEFAULT_TIMEOUT,
) {
  const role = label === "Plan mode" ? "menuitemcheckbox" : "menuitemradio";
  // Choosing a permission closes the popover, so the menu is reopened to
  // observe the committed checked state.
  await openPermissionEntry(page, label);
  await page.waitForFunction(
    ({ role, label, wanted }) => {
      return Array.from(document.querySelectorAll(`[role="${role}"]`)).some(
        (entry) =>
          entry.textContent?.trim() === label &&
          entry.getAttribute("aria-checked") === String(wanted),
      );
    },
    { role, label, wanted: checked },
    { timeout },
  );
  await page.keyboard.press("Escape");
}

async function waitForBodyText(page, text, timeout = LONG_TIMEOUT) {
  await page.waitForFunction(
    (needle) => {
      const body = document.body?.textContent ?? "";
      return needle instanceof RegExp
        ? needle.test(body)
        : body.includes(needle);
    },
    text,
    { timeout },
  );
}

/** Resolves when the server publishes a workspace_files_changed event. */
async function watcherEventPromise(page, threadId, timeout = 30_000) {
  return page.evaluate(
    ({ id, limit }) =>
      new Promise((resolve, reject) => {
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const frames = [];
        const timer = setTimeout(() => {
          socket.close();
          reject(
            new Error(
              `workspace watcher event timeout; frames=${JSON.stringify(frames.slice(0, 6))}`,
            ),
          );
        }, limit);
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e-watcher",
                protocol_version: 1,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          frames.push({
            id: frame.id,
            method: frame.method,
            type: frame.event?.type,
            result: frame.result ? "ok" : undefined,
            error: frame.error?.message,
          });
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: "thread.subscribe",
                params: { thread_id: id, last_seq: 0 },
              }),
            );
          } else if (frame.id === 2 && frame.result) {
            window.__watcherSubscribed = true;
          } else if (
            frame.method === "braid.event" &&
            frame.event?.type === "workspace_files_changed"
          ) {
            clearTimeout(timer);
            socket.close();
            resolve(frame.event.workspace_id);
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("workspace watcher socket error"));
        };
      }),
    { id: threadId, limit: timeout },
  );
}

/** Waits until at least one checkpoint is committed in a project. */
async function waitForCheckpoint(page, projectId, timeout = LONG_TIMEOUT) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const response = await apiJson(page, `/api/projects/${projectId}/threads`);
    const threads = Array.isArray(response) ? response : response.threads;
    for (const thread of threads) {
      const checkpoints = await apiJson(
        page,
        `/api/threads/${thread.thread_id}/checkpoints`,
      );
      const rows = Array.isArray(checkpoints)
        ? checkpoints
        : checkpoints.checkpoints;
      if (rows.length > 0) return rows.length;
    }
    await delay(200);
  }
  check(false, `No checkpoint appeared for project ${projectId}`);
}

async function screenshot(page, screenshotDir, name) {
  await page.screenshot({
    path: path.join(screenshotDir, `${name}.png`),
    fullPage: true,
  });
}

/** Doubles single quotes so a value is safe inside one SQL string literal. */
function sqlText(value) {
  return String(value).replace(/'/g, "''");
}

/**
 * Seeds one completed conversation with a work log, a workspace file, a two-field question and a
 * live child run that carries a pending child approval.
 *
 * The host owns its SQLite state, so the fixture is written with the standard `sqlite3` client
 * under a bounded busy retry while the idle host holds the writer connection. Every row is
 * inserted through the same schema the migrations created; the workbench then loads it through its
 * ordinary HTTP and WebSocket projection.
 */
function seedSessionDetailFixtures(home) {
  const root = path.join(home, "projects", "session-detail");
  mkdirSync(root, { recursive: true });
  writeFileSync(path.join(root, "preview.txt"), "E2E PREVIEW CONTENT\n");
  const db = path.join(home, ".braid", "braid.db");
  check(
    existsSync(db),
    `Session-detail fixture needs the host database: ${db}`,
  );
  const now = Date.now();
  const toolCalls = JSON.stringify([
    {
      tool_call_id: "call-read",
      name: "read_file",
      status: "completed",
      output_preview: "file content preview",
      blob_sha256: null,
      category: "file_read",
      title: "Read preview.txt",
      input: "preview.txt",
      input_truncated: false,
      started_at: now - 5000,
      finished_at: now - 4900,
      exit_code: null,
      metadata: null,
    },
    {
      tool_call_id: "call-command",
      name: "shell",
      status: "completed",
      output_preview: "test run output",
      blob_sha256: null,
      category: "command",
      title: "cargo test",
      input: "cargo test",
      input_truncated: false,
      started_at: now - 4000,
      finished_at: now - 3000,
      exit_code: 1,
      metadata: null,
    },
  ]);
  const question = JSON.stringify({
    tool_name: null,
    command: null,
    payload: {
      questions: [
        {
          id: "env",
          text: "Which environment should deploy?",
          required: true,
          options: [
            { id: "prod", label: "Production", value: "prod" },
            { id: "qa", label: "QA", value: "qa" },
          ],
        },
        {
          id: "why",
          text: "Explain the rollout rationale",
          required: true,
        },
      ],
    },
  });
  const toolApproval = JSON.stringify({
    tool_name: "shell",
    command: "rm -rf build",
    payload: null,
  });
  const capabilities = JSON.stringify({
    native_child_events: true,
    steer: true,
    cancel: true,
    child_approval: true,
    session_fork: false,
  });
  const sql = `
PRAGMA busy_timeout = 10000;
BEGIN IMMEDIATE;
DELETE FROM proj_threads WHERE thread_id = 'thread-e2e-detail';
DELETE FROM proj_projects WHERE project_id = 'proj-e2e-detail';
INSERT INTO proj_projects
  (project_id, name, root_path, default_branch, created_at, updated_at, hidden)
  VALUES ('proj-e2e-detail', 'Session Detail Project', '${sqlText(root)}', 'main',
    ${now}, ${now}, 0);
INSERT INTO proj_workspaces
  (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at)
  VALUES ('ws-e2e-detail', 'proj-e2e-detail', 'main', 'active', 'main',
    '${sqlText(root)}', ${now}, ${now});
INSERT INTO proj_threads
  (thread_id, project_id, workspace_id, title, status, provider, provider_session_id, model,
   reasoning_effort, permission_mode, interaction_mode, queue_held, last_event_seq, updated_at,
   archived_at, forked_from_thread_id)
  VALUES ('thread-e2e-detail', 'proj-e2e-detail', 'ws-e2e-detail', 'Session detail thread',
    'idle', 'codex', NULL, 'gpt-6-luna', 'medium', 'supervised', 'normal', 0, 0, ${now},
    NULL, NULL);
INSERT INTO proj_turns
  (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, user_message_json,
   created_at, started_at, finished_at, assistant_message, reasoning_summary,
   assistant_blob_sha256, tool_calls_json)
  VALUES ('turn-e2e-detail', 'thread-e2e-detail', 1, 'completed', 'codex', 'gpt-6-luna',
    'medium', '{"text":"do the session detail work","attachments":[]}', ${now},
    ${now - 6000}, ${now - 2000}, 'Session detail answer',
    'Chose the bounded evidence path.', NULL, '${sqlText(toolCalls)}');
INSERT INTO proj_approvals
  (approval_id, thread_id, turn_id, kind, status, request_json, subagent_id, created_at)
  VALUES ('approval-e2e-question', 'thread-e2e-detail', 'turn-e2e-detail', 'user_input_question',
    'pending', '${sqlText(question)}', NULL, ${now});
INSERT INTO proj_subagents
  (subagent_id, thread_id, parent_turn_id, parent_tool_call_id, provider, model, title, prompt,
   status, progress, result_preview, error_code, started_at, finished_at, capabilities_json,
   item_count, last_sequence)
  VALUES ('sa-e2e-detail', 'thread-e2e-detail', 'turn-e2e-detail', 'call-read', 'codex',
    'gpt-6-luna', 'Explore the workspace', 'Inspect the workspace', 'running',
    'Reading preview.txt', NULL, NULL, ${now - 4000}, NULL, '${sqlText(capabilities)}', 2, 2);
INSERT INTO proj_subagent_items
  (item_id, subagent_id, ordinal, sequence, kind, text, text_truncated, blob_sha256, created_at)
  VALUES ('child-e2e-1', 'sa-e2e-detail', 0, 1, 'message',
    'Child inspected the workspace', 0, NULL, ${now - 3000});
INSERT INTO proj_subagent_items
  (item_id, subagent_id, ordinal, sequence, kind, text, text_truncated, blob_sha256, created_at)
  VALUES ('child-e2e-2', 'sa-e2e-detail', 1, 2, 'tool',
    'Child ran the file search', 0, NULL, ${now - 2000});
INSERT INTO proj_approvals
  (approval_id, thread_id, turn_id, kind, status, request_json, subagent_id, created_at)
  VALUES ('child-approval-e2e', 'thread-e2e-detail', 'turn-e2e-detail', 'tool_approval',
    'pending', '${sqlText(toolApproval)}', 'sa-e2e-detail', ${now});
COMMIT;
`;
  let lastError = "";
  for (let attempt = 0; attempt < 12; attempt += 1) {
    const result = spawnSync("sqlite3", [db], { input: sql, encoding: "utf8" });
    if (result.status === 0) {
      return { root, threadId: "thread-e2e-detail" };
    }
    lastError = `${result.stderr ?? ""}${result.stdout ?? ""}`.trim();
    spawnSync("sleep", ["0.25"]);
  }
  fail(`Session-detail fixture insert failed: ${lastError}`);
}

async function openSeededThread(page, threadId) {
  const card = page.locator(
    `[data-thread-card][data-thread-id="${threadId}"] > button`,
  );
  await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await card.click();
}

/** Queues the path the fake desktop bridge returns for the next native folder pick. */
async function queueNativePickDirectory(page, rootPath) {
  await page.evaluate((target) => {
    window.__pickDirectoryQueue = window.__pickDirectoryQueue ?? [];
    window.__pickDirectoryQueue.push(target);
  }, rootPath);
}

/** Registers one local desktop project through the native folder picker. */
async function createNativeProjectThroughUi(page, name, rootPath) {
  check(
    path.basename(rootPath) === name,
    `Project "${name}" must be registered from a directory with that name: ${rootPath}`,
  );
  await queueNativePickDirectory(page, rootPath);
  const dialog = await openNewProjectDialog(page);
  await dialog
    .getByRole("option", { name: "Local folder", exact: true })
    .click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  await selectProject(page, name);
}

async function createProjectThroughUi(page, name, rootPath) {
  check(
    path.basename(rootPath) === name,
    `Project "${name}" must be registered from a directory with that name: ${rootPath}`,
  );
  const dialog = await openExistingProjectDialog(page);
  await dialog.locator("#add-project-path").fill(rootPath);
  await dialog
    .getByRole("button", { name: "Create project", exact: true })
    .click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  // The project header is where the delivered sidebar exposes a registered
  // project; selecting it drives the workspace and composer project control.
  await selectProject(page, name);
}

/** Opens the shared Add Project modal on its Sources view. */
async function openNewProjectDialog(page) {
  // The current sidebar exposes the Add project control directly in the
  // Projects header. Older layouts revealed it only after hovering the header,
  // so keep that activation path as a compatibility fallback.
  const addProject = page.getByRole("button", {
    name: "Add project",
    exact: true,
  });
  if ((await addProject.count()) === 0) {
    await page.getByRole("button", { name: "PROJECTS", exact: true }).hover();
  }
  await addProject.first().click();
  const dialog = page.getByRole("dialog", { name: "Add project" });
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/** Opens the Add Project modal directly on the existing-folder registration view. */
async function openExistingProjectDialog(page) {
  const dialog = await openNewProjectDialog(page);
  const localOption = dialog.getByRole("option", {
    name: "Local folder",
    exact: true,
  });
  await localOption.evaluate((node) => node.click());
  const heading = dialog.getByRole("heading", {
    name: "Add existing project",
    exact: true,
  });
  if (!(await heading.isVisible().catch(() => false))) {
    // Some builds require keyboard selection from the sources list.
    await dialog.getByRole("combobox", { name: /search/i }).press("ArrowDown");
    await dialog.getByRole("combobox", { name: /search/i }).press("Enter");
  }
  await heading.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/** The project header row that owns one project's threads. */
function projectFolder(page, name) {
  return page.locator(`[data-folder-header][aria-label="${name}"]`);
}

async function selectProject(page, name) {
  const row = projectFolder(page, name);
  await row.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  // A thread detail view hides the composer context strip, so the composer
  // project control is only observable from the home draft view.
  if ((await page.locator('button[aria-label="Project"]').count()) === 0) {
    await page
      .getByTestId("sidebar-toolbar")
      .getByRole("button", { name: "New Thread", exact: true })
      .click();
    const picker = page.getByRole("dialog", { name: "Choose project" });
    if (
      await picker
        .waitFor({ state: "visible", timeout: 1_500 })
        .then(() => true)
        .catch(() => false)
    ) {
      await picker
        .getByRole("option")
        .filter({ hasText: name })
        .first()
        .click();
      await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    }
  }
  const expanded = (await row.getAttribute("aria-expanded")) === "true";
  const selected = await page.evaluate((projectName) => {
    const trigger = document.querySelector('[aria-label="Project"]');
    return Boolean(trigger?.textContent?.trim() === projectName);
  }, name);
  if (!expanded) {
    await row.click();
  } else if (!selected) {
    // Expanding a project also selects it; collapse first so one more
    // click both expands and selects it.
    await row.click();
    await row.click();
  }
  await page.waitForFunction(
    (projectName) =>
      document
        .querySelector(`[data-folder-header][aria-label="${projectName}"]`)
        ?.getAttribute("aria-expanded") === "true" &&
      document
        .querySelector('button[aria-label="Project"]')
        ?.textContent?.trim() === projectName,
    name,
    { timeout: DEFAULT_TIMEOUT },
  );
  currentProjectName = name;
}

/** Updates the project whose folder currently owns the selected thread. */
let currentProjectName = null;

async function createThreadThroughUi(page, workspaceMode = "auto") {
  const textbox = page.getByRole("textbox", { name: "Message" });
  if (workspaceMode === "worktree") {
    // An isolated worktree is the explicit override on the composer Branch menu;
    // there is no Workspace mode selector to drive it.
    if (!(await textbox.isVisible())) {
      await page
        .getByTestId("sidebar-toolbar")
        .getByRole("button", { name: "New Thread", exact: true })
        .click();
      const picker = page.getByRole("dialog", { name: "Choose project" });
      if (
        await picker
          .waitFor({ state: "visible", timeout: 1_500 })
          .then(() => true)
          .catch(() => false)
      ) {
        const projectOption = currentProjectName
          ? picker
              .getByRole("option")
              .filter({ hasText: currentProjectName })
              .first()
          : picker
              .getByRole("option")
              .filter({ hasNotText: "No Project" })
              .filter({ hasNotText: "New project" })
              .first();
        if ((await projectOption.count()) > 0) {
          await projectOption.click();
        } else {
          await picker
            .getByRole("option")
            .filter({ hasText: "No Project" })
            .first()
            .click();
        }
        await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
      }
      await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    }
    const cardsBefore = await page.locator("[data-thread-card]").count();
    await page.getByRole("button", { name: "Branch", exact: true }).click();
    await page
      .getByRole("menuitem", { name: "Start new thread in isolated worktree" })
      .click();
    await page.waitForFunction(
      (before) =>
        document.querySelectorAll("[data-thread-card]").length > before,
      cardsBefore,
      { timeout: LONG_TIMEOUT },
    );
  } else {
    await page
      .getByTestId("sidebar-toolbar")
      .getByRole("button", { name: "New Thread", exact: true })
      .click();
    // New Thread opens the project picker on the current workbench. Choosing a
    // project moves the workspace to that draft; the thread row itself appears
    // only when its first message is submitted.
    const picker = page.getByRole("dialog", { name: "Choose project" });
    const pickerVisible = await picker
      .waitFor({ state: "visible", timeout: 1_500 })
      .then(() => true)
      .catch(() => false);
    if (pickerVisible) {
      const projectOption = currentProjectName
        ? picker
            .getByRole("option")
            .filter({ hasText: currentProjectName })
            .first()
        : picker
            .getByRole("option")
            .filter({ hasNotText: "No Project" })
            .filter({ hasNotText: "New project" })
            .first();
      if ((await projectOption.count()) > 0) {
        await projectOption.click();
      } else {
        await picker
          .getByRole("option")
          .filter({ hasText: "No Project" })
          .first()
          .click();
      }
      await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    }
  }
  await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  if (useDeterministicCodex) {
    await selectCodexModel(page);
  }
  return textbox;
}

function threadButtons(page) {
  return page.locator("[data-thread-card] > button");
}

/** Reloads so workspace queries reflect a just-created worktree thread. */
async function reloadWorkspace(page, projectName) {
  await page.reload({ waitUntil: "networkidle" });
  await page.waitForFunction(
    () =>
      Array.from(document.querySelectorAll("span,div")).some((element) => {
        const text = element.textContent?.trim();
        return text === "Ready" || text === "Degraded";
      }),
    { timeout: DEFAULT_TIMEOUT },
  );
  await selectProject(page, projectName);
  await selectThread(page, 0);
}

/** Thread cards inside the folder of the most recently selected project. */
function selectedProjectThreadButtons(page) {
  const name = currentProjectName;
  if (name) {
    return projectFolder(page, name)
      .locator("xpath=ancestor::li[1]")
      .locator("[data-thread-card] > button");
  }
  return page.locator("[data-thread-card] > button");
}

async function selectThread(page, index = 0) {
  const buttons = selectedProjectThreadButtons(page);
  await buttons
    .nth(index)
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await buttons.nth(index).click();
  if (useDeterministicCodex) {
    await selectCodexModel(page);
  }
}

async function openReview(page, tab = "diff") {
  const triggerName = tab === "files" ? "Files" : "Review";
  const trigger = page.getByRole("button", {
    name: triggerName,
    exact: true,
  });
  await trigger.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  if ((await trigger.getAttribute("aria-expanded")) !== "true") {
    await trigger.click();
  }
  const tabButton = page.getByRole("tab", {
    name: new RegExp(`^${triggerName}$`, "i"),
  });
  await tabButton.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await tabButton.click();
}

async function closeReview(page) {
  const closePanel = page.getByRole("button", {
    name: "Close panel",
    exact: true,
  });
  if ((await closePanel.count()) > 0 && (await closePanel.isVisible())) {
    await closePanel.click();
  }
}

async function submitViaForm(page, text, shortcut = false) {
  await page.getByRole("textbox", { name: "Message" }).fill(text);
  if (shortcut) {
    await page.getByRole("textbox", { name: "Message" }).press("Control+Enter");
  } else {
    const submit = page.locator(
      "form:has([role='textbox'][aria-label='Message']) button[type='submit']",
    );
    await submit.click();
  }
}

async function followUpButton(page) {
  return page.locator('button[title*="Toggle between steering"]');
}

async function setFollowUp(page, mode) {
  const button = await followUpButton(page);
  await button.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  const pressed = await button.getAttribute("aria-pressed");
  if ((pressed === "true") !== (mode === "queue")) await button.click();
}

async function runLegacyProfile({
  repoRoot,
  screenshotDir,
  chromeExecutable,
  braidBin,
}) {
  const useLiveCli = process.env.BRAID_E2E_LIVE === "1";
  useDeterministicCodex = !useLiveCli;
  const isolatedHome = mkdtempSync(path.join(tmpdir(), "braid-e2e-home-"));
  mkdirSync(path.join(isolatedHome, ".braid"), { recursive: true });
  // A small snapshot budget makes the skipped-files path deterministic without
  // disturbing ordinary small text fixtures. The temporary Git fixtures live
  // beside the isolated home, outside it, so both roots are explicitly listed.
  writeFileSync(
    path.join(isolatedHome, ".braid", "config.toml"),
    [
      "checkpoint_max_file_bytes = 1024",
      `allowed_project_roots = ${JSON.stringify([isolatedHome, tmpdir()]).replace(/,/g, ", ")}`,
      "",
    ].join("\n"),
  );

  const { childPath, setCodexMode } = createFakeCliEnvironment(
    repoRoot,
    useLiveCli,
  );
  const childEnv = { ...process.env, HOME: isolatedHome, PATH: childPath };

  const bannerLines = [];
  const serveProc = spawn(
    braidBin,
    ["serve", "--bind", "127.0.0.1:0", "--web-dist", "dist", "--pair"],
    { cwd: repoRoot, env: childEnv, stdio: ["ignore", "pipe", "pipe"] },
  );
  const onStdout = (chunk) => {
    const text = String(chunk);
    for (const line of text.split(/\r?\n/)) {
      if (line.length > 0) bannerLines.push(line);
    }
    process.stdout.write(`[braid serve stdout] ${text}`);
  };
  const onStderr = (chunk) => {
    const text = String(chunk);
    for (const line of text.split(/\r?\n/)) {
      if (line.length > 0) bannerLines.push(`[stderr] ${line}`);
    }
    process.stderr.write(`[braid serve stderr] ${text}`);
  };
  serveProc.stdout.on("data", onStdout);
  serveProc.stderr.on("data", onStderr);

  let browser = null;
  let serveExitCode = null;
  serveProc.on("exit", (code) => {
    serveExitCode = code;
  });

  try {
    const parsed = await waitForServeReady(serveProc, bannerLines, 30_000);
    check(
      parsed.address && parsed.code,
      "Missing serve address or pairing code.",
    );
    const baseUrl = `http://${parsed.address}`;
    const pairingCode = parsed.code;
    console.log(`braid serve listening at ${baseUrl}, pairing code received.`);

    browser = await chromium.launch({
      executablePath: chromeExecutable,
      headless: true,
      args: ["--no-sandbox", "--disable-setuid-sandbox"],
    });
    const context = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      acceptDownloads: true,
    });
    // xterm 6 renders into shadow DOM/canvas, so terminal output is observed at
    // the PTY frame boundary instead of through DOM text.
    await context.addInitScript(() => {
      window.__ptyFrames = [];
      window.__ptySent = [];
      const NativeWebSocket = window.WebSocket;
      window.WebSocket = class extends NativeWebSocket {
        constructor(url, protocols) {
          super(url, protocols);
          if (String(url).includes("/ws/pty/")) {
            const originalSend = this.send.bind(this);
            this.send = (data) => {
              window.__ptySent.push(
                typeof data === "string"
                  ? data
                  : new TextDecoder().decode(data),
              );
              return originalSend(data);
            };
            this.addEventListener("message", (event) => {
              const data = event.data;
              if (typeof data === "string") {
                window.__ptyFrames.push(data);
              } else if (data instanceof Blob) {
                void data.text().then((text) => window.__ptyFrames.push(text));
              } else if (data instanceof ArrayBuffer) {
                window.__ptyFrames.push(new TextDecoder().decode(data));
              }
            });
          }
        }
      };
    });
    const page = await context.newPage();
    const pageErrors = [];
    const invalidStateResponses = [];
    page.on("pageerror", (error) => {
      pageErrors.push(String(error?.message ? error.message : error));
    });
    page.on("console", (message) => {
      if (message.type() === "error" || message.type() === "warning") {
        console.error(`[browser console:${message.type()}] ${message.text()}`);
      }
    });
    page.on("response", async (response) => {
      if (response.status() >= 400) {
        console.error(
          `[http ${response.status()}] ${response.request().method()} ${response.url()}`,
        );
      }
      if (response.status() === 409) {
        try {
          const body = await response.text();
          if (body.includes("InvalidState")) {
            invalidStateResponses.push(response.url());
          }
        } catch {
          // A race with navigation can make the body unavailable; the status is enough.
        }
      }
    });

    await page.goto(baseUrl, { waitUntil: "networkidle" });

    // ---------------------------------------------------------------- pair/storage
    const pairingInput = page.locator("#pairing-code");
    await pairingInput.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "01-pairing");
    await pairingInput.fill(pairingCode);
    await page.getByRole("button", { name: "Pair" }).click();
    await page.waitForFunction(() => !document.querySelector("#pairing-code"), {
      timeout: DEFAULT_TIMEOUT,
    });

    const cookies = await context.cookies();
    const sessionCookie = cookies.find(
      (cookie) => cookie.name === "braid_session",
    );
    check(sessionCookie, "Expected braid_session cookie after pairing.");
    check(sessionCookie.httpOnly === true, "Session cookie must be HttpOnly.");

    const storageSnapshot = await page.evaluate(() => {
      const result = { localStorage: {}, sessionStorage: {} };
      for (const [store, target] of [
        [window.localStorage, result.localStorage],
        [window.sessionStorage, result.sessionStorage],
      ]) {
        for (let index = 0; index < store.length; index += 1) {
          const key = store.key(index);
          if (key !== null) target[key] = store.getItem(key);
        }
      }
      return result;
    });
    const tokenLikePattern = /[A-Za-z0-9_-]{64,}/;
    const hex64Pattern = /^[0-9a-fA-F]{64}$/;
    for (const [storeName, store] of [
      ["localStorage", storageSnapshot.localStorage],
      ["sessionStorage", storageSnapshot.sessionStorage],
    ]) {
      for (const [key, value] of Object.entries(store)) {
        const strVal = String(value ?? "");
        check(
          !hex64Pattern.test(strVal) && !tokenLikePattern.test(strVal),
          `${storeName} contains token-like value under "${key}".`,
        );
      }
    }
    console.log("PASS pairing-and-cookie-storage");

    // ---------------------------------------------------------------- ready/dots
    await page.waitForFunction(
      () =>
        Array.from(document.querySelectorAll("span,div")).some((element) => {
          const text = element.textContent?.trim();
          return text === "Ready" || text === "Degraded";
        }),
      { timeout: DEFAULT_TIMEOUT },
    );
    const dotStates = await page.evaluate(() =>
      Array.from(
        document.querySelectorAll('[data-testid="host-readiness-dot"]'),
      ).map((dot) => window.getComputedStyle(dot).backgroundColor),
    );
    check(dotStates.length > 0, "Expected a host readiness dot.");
    for (const background of dotStates) {
      check(
        isOpaqueColor(background),
        `Transparent readiness dot: ${background}`,
      );
    }
    await screenshot(page, screenshotDir, "02-ready");
    console.log("PASS host-ready-and-provider-dots");

    // ---------------------------------------------------------------- initial flow
    // Let the pool finish its initial local reconnect before the first thread is
    // selected, so the thread subscription lives on the final RPC socket.
    await page.waitForTimeout(2500);
    const initialProjectRoot = useLiveCli ? repoRoot : isolatedHome;
    await createProjectThroughUi(page, "E2E Project", initialProjectRoot);
    await createThreadThroughUi(page, "main");

    const planBefore = await readPermission(page, "Plan mode");
    await setPermission(page, "Plan mode", !planBefore);
    await waitForPermission(page, "Plan mode", !planBefore);
    await setPermission(page, "Plan mode", planBefore);
    await waitForPermission(page, "Plan mode", planBefore);
    const fullBefore = await readPermission(page, "Full Access");
    await setPermission(page, "Full Access", !fullBefore);
    await waitForPermission(page, "Full Access", !fullBefore);
    await waitForPermission(page, "Plan mode", planBefore);
    await setPermission(page, "Full Access", fullBefore);
    await waitForPermission(page, "Full Access", fullBefore);

    setCodexMode("approval");
    const beforeApprovalHello = await helloCount(page);
    await submitViaForm(
      page,
      "Run a tool that requires approval then say hello from fake",
    );
    const approve = page.getByRole("button", { name: "Approve", exact: true });
    await approve.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    await screenshot(page, screenshotDir, "03-approval-card");
    await approve.click();
    await waitHello(page, beforeApprovalHello + 1);
    setCodexMode("fast");

    await page.reload({ waitUntil: "networkidle" });
    await waitForBodyText(page, "E2E Project");
    check(
      !(await page
        .locator("#pairing-code")
        .isVisible()
        .catch(() => false)),
      "Pairing dialog reappeared after reload.",
    );
    await waitForBodyText(page, "hello from fake");
    await screenshot(page, screenshotDir, "04-after-reload");
    console.log("PASS initial-project-thread-modes-approval-persistence");

    // ---------------------------------------------------------------- fixtures
    const gitRoot = createE2eGitRepo();
    const contextRoot = createE2eGitRepo();
    const concurrencyRoot = createE2eGitRepo("Concurrency Project");
    const diffRoot = createE2eGitRepo();
    const restoreRoot = createE2eGitRepo();

    // Existing paginated-diff coverage: a main project with many dirty files.
    for (let index = 0; index < 30; index += 1) {
      writeFileSync(
        path.join(gitRoot, `page-${index}.txt`),
        `changed ${index}\n`,
      );
    }
    for (let index = 0; index < 30; index += 1) {
      writeFileSync(
        path.join(diffRoot, `page-${index}.txt`),
        `changed ${index}\n`,
      );
    }

    // ---------------------------------------------------------------- concurrent worktrees
    await createProjectThroughUi(page, "Concurrency Project", concurrencyRoot);
    await setAutoWorktree(page, "Concurrency Project", true);
    await page.reload({ waitUntil: "networkidle" });
    const projectSettings = await openDeviceSettings(page);
    const persistedAutoWorktree = projectSettings.getByRole("checkbox", {
      name: "Auto worktree for Concurrency Project",
      exact: true,
    });
    await persistedAutoWorktree.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    check(
      await persistedAutoWorktree.isChecked(),
      "Auto worktree did not stay checked after reload.",
    );
    await projectSettings.getByRole("button", { name: "Done" }).click();
    await projectSettings.waitFor({
      state: "hidden",
      timeout: DEFAULT_TIMEOUT,
    });
    await selectProject(page, "Concurrency Project");

    // Two untitled worktree threads created in one browser task.
    await page.evaluate(() => {
      const button = Array.from(document.querySelectorAll("button")).find(
        (candidate) => candidate.textContent?.trim() === "New Thread",
      );
      if (!button) throw new Error("New Thread button missing");
      button.click();
      button.click();
    });
    await page.waitForFunction(
      () =>
        Array.from(
          document.querySelectorAll("[data-thread-card] > button"),
        ).filter((button) => button.getAttribute("aria-label") === "New thread")
          .length >= 2,
      { timeout: LONG_TIMEOUT },
    );
    const concurrencyId = await projectIdByName(page, "Concurrency Project");
    const concurrencyWorkspaces = (
      await workspacesOf(page, concurrencyId)
    ).filter((workspace) => workspace.kind === "worktree");
    check(
      concurrencyWorkspaces.length >= 2,
      `Expected two worktrees, found ${concurrencyWorkspaces.length}.`,
    );
    const branches = concurrencyWorkspaces.map(
      (workspace) => workspace.branch_name,
    );
    const paths = concurrencyWorkspaces.map(
      (workspace) => workspace.worktree_path,
    );
    check(
      branches.every((branch) => /^braid\//.test(branch)),
      `Unexpected worktree branches: ${branches.join(", ")}`,
    );
    check(
      new Set(branches).size === branches.length,
      "Worktree branches collided.",
    );
    check(
      new Set(paths).size === paths.length,
      "Worktree directories collided.",
    );
    const titles = await threadButtons(page).evaluateAll((buttons) =>
      buttons.map((button) => button.getAttribute("aria-label")),
    );
    check(
      titles.filter((title) => title.trim() === "New thread").length >= 2,
      "Untitled threads must display 'New thread'.",
    );
    await screenshot(page, screenshotDir, "05-concurrent-untitled-worktrees");
    console.log("PASS concurrent-untitled-worktrees");

    // ---------------------------------------------------------------- live status
    // Badges such as Preparing are transient; observe DOM mutations from before
    // submission instead of polling for them after the fact.
    await page.evaluate(() => {
      const wanted = ["Preparing", "Working", "Waiting approval", "Idle"];
      const seen = {};
      window.__e2eStatusSeen = seen;
      const scan = () => {
        for (const element of document.querySelectorAll("span,div")) {
          const text = element.textContent?.trim();
          if (text && wanted.includes(text)) seen[text] = true;
        }
      };
      scan();
      new MutationObserver(scan).observe(document.body, {
        childList: true,
        subtree: true,
        characterData: true,
      });
    });
    setCodexMode("slow-approval");
    await selectThread(page, 0);
    const statusBefore = await helloCount(page);
    await submitViaForm(page, "status transition probe");
    await page
      .getByRole("button", { name: "Approve", exact: true })
      .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    const observed = new Set(
      await page.evaluate(() => Object.keys(window.__e2eStatusSeen ?? {})),
    );
    for (const label of ["Preparing", "Working", "Waiting approval"]) {
      check(observed.has(label), `Missing live status badge '${label}'.`);
    }
    await screenshot(page, screenshotDir, "06-live-status-waiting-approval");
    await page.getByRole("button", { name: "Approve", exact: true }).click();
    await waitHello(page, statusBefore + 1);
    await waitForBadge(page, "Idle");
    const idleSubmit = page.locator(
      "form:has([role='textbox'][aria-label='Message']) button[type='submit']",
    );
    await page.waitForFunction(
      () =>
        Array.from(
          document.querySelectorAll("form button[type='submit']"),
        ).some((button) => button.textContent?.trim() === "Send"),
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      (await idleSubmit.textContent())?.trim() === "Send",
      "Composer did not return to Send.",
    );
    setCodexMode("fast");
    const finalObserved = new Set(
      await page.evaluate(() => Object.keys(window.__e2eStatusSeen ?? {})),
    );
    check(finalObserved.has("Idle"), "Live badge did not return to Idle.");
    console.log("PASS live-thread-status-transitions");

    // ---------------------------------------------------------------- queue workflows
    await selectThread(page, 1);
    setCodexMode("slow-approval");
    const queueBefore = await helloCount(page);
    await submitViaForm(page, "queue anchor turn");
    await page
      .getByRole("button", { name: "Approve", exact: true })
      .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
    await setFollowUp(page, "queue");
    await submitViaForm(page, "queued alpha");
    await submitViaForm(page, "queued beta");
    await submitViaForm(page, "queued gamma");
    const queue = page.locator('section[aria-label="Queued turns"]');
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label="Queued turns"] ul li')
          .length === 3,
      { timeout: DEFAULT_TIMEOUT },
    );
    const timeline = page.locator('[data-testid="virtual-timeline-scroll"]');
    const timelineText = await timeline.textContent();
    check(
      !timelineText.includes("queued alpha") &&
        !timelineText.includes("queued beta") &&
        !timelineText.includes("queued gamma"),
      "Queued turns must not render in the timeline.",
    );
    check(
      (await queue
        .getByRole("button", { name: "Promote to steer" })
        .count()) === 3,
      "Every queued item needs Promote to steer.",
    );
    await screenshot(page, screenshotDir, "07-queue-isolation");

    await queue
      .locator("ul li")
      .nth(0)
      .getByRole("button", { name: "Edit" })
      .click();
    const queuedEditor = page.getByRole("textbox", { name: "Queued message" });
    await queuedEditor.fill("queued alpha edited");
    await queue.getByRole("button", { name: "Save", exact: true }).click();
    await page.waitForFunction(
      () => (document.body?.textContent ?? "").includes("queued alpha edited"),
      { timeout: DEFAULT_TIMEOUT },
    );

    // Promote the third item; the turn is steered into the active conversation.
    await queue
      .locator("ul li")
      .nth(2)
      .getByRole("button", { name: "Promote to steer" })
      .click();
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label="Queued turns"] ul li')
          .length === 2,
      { timeout: DEFAULT_TIMEOUT },
    );
    await waitForBodyText(page, "queued gamma");

    // Queue a replacement so move and drag operate on three items.
    await submitViaForm(page, "queued delta");
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label="Queued turns"] ul li')
          .length === 3,
      { timeout: DEFAULT_TIMEOUT },
    );
    const queueTexts = async () =>
      queue.locator("ul li span.truncate").allTextContents();
    let order = await queueTexts();
    check(
      order[0].includes("queued alpha edited"),
      `Unexpected queue order: ${order}`,
    );
    await queue
      .locator("ul li")
      .nth(0)
      .getByRole("button", { name: "Move down" })
      .click();
    await page.waitForFunction(
      () =>
        document
          .querySelector(
            'section[aria-label="Queued turns"] ul li span.truncate',
          )
          ?.textContent?.includes("queued beta") === true,
      { timeout: DEFAULT_TIMEOUT },
    );
    order = await queueTexts();
    check(
      order[1].includes("queued alpha edited"),
      "Move down did not reorder.",
    );
    await queue
      .locator("ul li")
      .nth(1)
      .getByRole("button", { name: "Move up" })
      .click();
    await page.waitForFunction(
      () =>
        document
          .querySelector(
            'section[aria-label="Queued turns"] ul li span.truncate',
          )
          ?.textContent?.includes("queued alpha edited") === true,
      { timeout: DEFAULT_TIMEOUT },
    );

    // HTML5 drag reorder: drag the third item onto the first.
    await queue.locator("ul li").nth(2).dragTo(queue.locator("ul li").nth(0));
    await page.waitForFunction(
      () =>
        document
          .querySelector(
            'section[aria-label="Queued turns"] ul li span.truncate',
          )
          ?.textContent?.includes("queued delta") === true,
      { timeout: DEFAULT_TIMEOUT },
    );

    // Hold and resume. The hold is issued on the public turn_cancel surface —
    // the same command the "Stop & hold queue" control sends — against the
    // thread that actually owns the queue. Threads are ordered by updated_at,
    // so an index-based lookup can target a different thread after a submit.
    const queuedThread = await findThreadWithQueue(page, concurrencyId);
    check(queuedThread, "No thread with queued turns was found before hold.");
    const anchorTurn = queuedThread.turns.find((turn) =>
      ["preparing", "running", "waiting_approval"].includes(turn.status),
    );
    check(
      anchorTurn,
      `No active turn to hold; statuses=${queuedThread.turns.map((turn) => turn.status).join(",")}`,
    );
    const holdResult = await rawRpc(page, "turn_cancel", {
      thread_id: queuedThread.thread_id,
      turn_id: anchorTurn.turn_id,
      hold_queue: true,
    });
    check(
      !holdResult?.error,
      `Hold command failed: ${JSON.stringify(holdResult)}`,
    );
    const resumeQueue = page.getByRole("button", { name: "Resume queue" });
    await resumeQueue.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    const heldQueueCount = await page
      .locator('section[aria-label="Queued turns"] ul li')
      .count();
    check(
      heldQueueCount >= 2,
      `Queued turns were not preserved while held: ${heldQueueCount}`,
    );
    await screenshot(page, screenshotDir, "08-queue-held");
    setCodexMode("fast");
    await resumeQueue.click();
    await resumeQueue.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    await waitHello(page, queueBefore + 2, LONG_TIMEOUT);
    console.log("PASS queue-edit-promote-reorder-hold-resume");

    // ---------------------------------------------------------------- attachments
    await selectThread(page, 0);
    await waitForBadge(page, "Idle", LONG_TIMEOUT);
    // Drain every turn the queue workflow left behind before this thread is
    // reused for the attachment round.
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label="Queued turns"] ul li')
          .length === 0,
      { timeout: LONG_TIMEOUT },
    );
    await closeReview(page);
    const pngBuffer = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
      "base64",
    );
    await page.getByLabel("Attach file to message").setInputFiles({
      name: "pixel.png",
      mimeType: "image/png",
      buffer: pngBuffer,
    });
    await page.getByLabel("Attach file to message").setInputFiles({
      name: "note.txt",
      mimeType: "text/plain",
      buffer: Buffer.from("plain preview body\n"),
    });
    await page.getByLabel("Attach file to message").setInputFiles({
      name: "blob.bin",
      mimeType: "application/octet-stream",
      buffer: Buffer.from([0x00, 0x01, 0xff, 0xfe, 0x7f]),
    });
    for (const name of ["pixel.png", "note.txt", "blob.bin"]) {
      await page
        .getByLabel(`Preview ${name}`)
        .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    }
    await screenshot(page, screenshotDir, "09-attachments-composer");

    const attachmentNames = [];
    for (const name of ["pixel.png", "note.txt", "blob.bin"]) {
      const [download] = await Promise.all([
        page.waitForEvent("download", { timeout: DEFAULT_TIMEOUT }),
        page.getByLabel(`Download ${name}`).click(),
      ]);
      attachmentNames.push(download.suggestedFilename());
    }
    check(
      attachmentNames.join(",") === "pixel.png,note.txt,blob.bin",
      `Direct downloads failed: ${attachmentNames}`,
    );

    await page.getByLabel("Preview pixel.png").click();
    await page
      .locator('img[alt="pixel.png"]')
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await page.getByLabel("Preview note.txt").click();
    const pre = page.locator("pre", { hasText: "plain preview body" });
    await pre.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await page.getByLabel("Preview blob.bin").click();
    await waitForBodyText(page, "This file is not previewable");
    await screenshot(page, screenshotDir, "10-attachments-previews");

    // Attachments must also survive into a queued turn and the timeline.
    setCodexMode("slow-approval");
    const attachHello = await helloCount(page);
    await submitViaForm(page, "attachment anchor turn");
    await page.getByRole("button", { name: "Approve", exact: true }).waitFor({
      state: "visible",
      timeout: LONG_TIMEOUT,
    });
    await page.getByLabel("Attach file to message").setInputFiles({
      name: "queued-note.txt",
      mimeType: "text/plain",
      buffer: Buffer.from("queued attachment body\n"),
    });
    await setFollowUp(page, "queue");
    await submitViaForm(page, "attachment carried by queue");
    await page.waitForFunction(
      () =>
        document
          .querySelector('section[aria-label="Queued turns"]')
          ?.textContent?.includes("queued-note.txt") === true,
      { timeout: DEFAULT_TIMEOUT },
    );
    setCodexMode("fast");
    await page.getByRole("button", { name: "Approve", exact: true }).click();
    await waitHello(page, attachHello + 2);
    await page.waitForFunction(
      () =>
        document
          .querySelector('[data-testid="virtual-timeline-scroll"]')
          ?.textContent?.includes("queued-note.txt") === true,
      { timeout: DEFAULT_TIMEOUT },
    );

    console.log("PASS attachment-display-download-and-preview");

    // ---------------------------------------------------------------- add context
    await createProjectThroughUi(page, "Context Project", contextRoot);
    await createThreadThroughUi(page, "worktree");
    const contextId = await projectIdByName(page, "Context Project");
    const contextWorkspaces = (await workspacesOf(page, contextId)).filter(
      (workspace) => workspace.kind === "worktree",
    );
    check(contextWorkspaces.length === 1, "Context worktree missing.");
    // Move the disk change ahead of the turn so the checkpoint captures it too.
    writeFileSync(
      path.join(contextWorkspaces[0].worktree_path, "context-file.txt"),
      "context diff\n",
    );
    setCodexMode("fast");
    const contextHello = await helloCount(page);
    await submitViaForm(page, "context checkpoint turn");
    await waitHello(page, contextHello + 1);
    await waitForBadge(page, "Idle");
    await waitForCheckpoint(page, contextId);
    // Add-context chips come from a query cached at thread selection. Reload to
    // refetch it so the on-disk change is visible with the drawer still closed.
    await page.reload({ waitUntil: "networkidle" });
    await selectProject(page, "Context Project");
    await selectThread(page, 0);
    const contextButton = page.getByRole("button", { name: "Add context" });
    await contextButton.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      !(await contextButton.isDisabled()),
      "Add context must be enabled on an active Git workspace.",
    );
    await contextButton.click();
    const options = page.locator(
      '[role="listbox"][aria-label="Context references"] [role="option"]',
    );
    await options
      .first()
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await page
      .waitForFunction(
        () =>
          Array.from(
            document.querySelectorAll(
              '[role="listbox"][aria-label="Context references"] [role="option"]',
            ),
          ).some(
            (option) => option.textContent?.startsWith("Checkpoint ") === true,
          ),
        { timeout: DEFAULT_TIMEOUT },
      )
      .catch(() => {});
    const optionLabels = await options.allTextContents();
    check(
      optionLabels.some((label) => label === "context-file.txt"),
      `Changed-file context chips missing: ${optionLabels.join(", ")}`,
    );
    check(
      optionLabels.some(
        (label) => label.includes("braid/") || label.includes("worktree"),
      ),
      `Workspace context chip missing: ${optionLabels.join(", ")}`,
    );
    check(
      optionLabels.some((label) => label.startsWith("Checkpoint ")),
      `Checkpoint context chip missing: ${optionLabels.join(", ")}`,
    );
    await options.first().click();
    let messageValue =
      (await page.getByRole("textbox", { name: "Message" }).textContent()) ??
      "";
    check(
      messageValue.includes("braid-ctx://v1/"),
      "Context chip insert failed.",
    );
    await screenshot(page, screenshotDir, "11-add-context-aggregated");

    // Manual paths, including the three rejection classes.
    await contextButton.click();
    const relativePath = page.getByLabel("Relative path");
    await relativePath.fill("src/custom.ts");
    await relativePath.press("Enter");
    messageValue =
      (await page.getByRole("textbox", { name: "Message" }).textContent()) ??
      "";
    check(
      messageValue.includes("braid-ctx://v1/file/src/custom.ts"),
      "Valid manual path was not inserted.",
    );
    // Clear the valid chip so each rejection case can prove it inserted nothing.
    await page.getByRole("textbox", { name: "Message" }).fill("");
    for (const [value, expectedError] of [
      ["", "Enter a relative path."],
      ["/etc/passwd", "Absolute paths are not allowed"],
      ["../secret.txt", "Paths containing '..' are not allowed"],
    ]) {
      await contextButton.click();
      const input = page.getByLabel("Relative path");
      await input.fill(value);
      await input.press("Enter");
      const alert = page.locator('p[role="alert"]', { hasText: expectedError });
      await alert.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
      check(
        !(
          (await page
            .getByRole("textbox", { name: "Message" })
            .textContent()) ?? ""
        ).includes(value === "" ? "braid-ctx" : value),
        `Invalid path '${value}' was inserted.`,
      );
      await contextButton.click();
    }
    await page.getByRole("textbox", { name: "Message" }).fill("");
    console.log("PASS add-context-aggregated-and-manual-validation");

    // ---------------------------------------------------------------- follow-up toggle
    await setFollowUp(page, "steer");
    let followUp = await followUpButton(page);
    check(
      (await followUp.textContent())?.trim() === "Steer",
      "Steer mode not visible.",
    );
    await setFollowUp(page, "queue");
    followUp = await followUpButton(page);
    check(
      (await followUp.textContent())?.trim() === "Queue",
      "Queue mode not visible.",
    );
    await page.reload({ waitUntil: "networkidle" });
    await selectProject(page, "Concurrency Project");
    await selectThread(page, 0);
    followUp = await followUpButton(page);
    await followUp.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await followUp.getAttribute("aria-pressed")) === "true" &&
        (await followUp.textContent())?.trim() === "Queue",
      "Follow-up preference did not persist across reload.",
    );
    // Ctrl/Cmd+Enter inverts one submission: Queue preference sends a steer.
    setCodexMode("slow-approval");
    const shortcutBefore = await helloCount(page);
    await submitViaForm(page, "shortcut inverted steer", true);
    await waitHello(page, shortcutBefore + 1);
    check(
      (await page.locator("section[aria-label='Queued turns']").count()) === 0,
      "Ctrl+Enter with Queue preference should steer once.",
    );
    await page
      .getByRole("button", { name: "Approve", exact: true })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await page.getByRole("button", { name: "Approve", exact: true }).click();
    setCodexMode("fast");
    await waitForBadge(page, "Idle");
    await screenshot(page, screenshotDir, "12-follow-up-toggle-persisted");
    console.log("PASS follow-up-toggle-and-shortcut-inversion");

    // ---------------------------------------------------------------- live watcher diff
    await createProjectThroughUi(page, "Watcher Project", diffRoot);
    await createThreadThroughUi(page, "worktree");
    const watcherHello = await helloCount(page);
    await submitViaForm(page, "watcher seed turn");
    await waitHello(page, watcherHello + 1);
    await reloadWorkspace(page, "Watcher Project");
    const watcherId = await projectIdByName(page, "Watcher Project");
    const watcherWorkspaces = (await workspacesOf(page, watcherId)).filter(
      (workspace) => workspace.kind === "worktree",
    );
    check(watcherWorkspaces.length === 1, "Watcher worktree missing.");
    const watcherPath = watcherWorkspaces[0].worktree_path;
    const watcherThreadsResponse = await apiJson(
      page,
      `/api/projects/${watcherId}/threads`,
    );
    const watcherThreads = Array.isArray(watcherThreadsResponse)
      ? watcherThreadsResponse
      : watcherThreadsResponse.threads;
    const watcherThread = watcherThreads.find(
      (thread) => thread.workspace_id === watcherWorkspaces[0].workspace_id,
    );
    check(watcherThread, "Watcher thread missing.");
    await openReview(page, "diff");
    // Force the live workspace view so the diff query keys off the on-disk tree.
    const liveCheckpoint = page.getByLabel("Checkpoint");
    if ((await liveCheckpoint.count()) > 0) {
      await liveCheckpoint.selectOption({ label: "Live workspace" });
    }
    const watchPromise = watcherEventPromise(page, watcherThread.thread_id);
    await page.waitForFunction(() => window.__watcherSubscribed === true, {
      timeout: DEFAULT_TIMEOUT,
    });
    // A worktree starts at committed HEAD, so the dirty fixture must be written
    // into the worktree itself. The watcher event proves the live refresh path.
    for (let index = 0; index < 30; index += 1) {
      writeFileSync(
        path.join(watcherPath, `page-${index}.txt`),
        `changed ${index}\n`,
      );
    }
    writeFileSync(
      path.join(watcherPath, "live-note.txt"),
      `${"x".repeat(240)}\n`,
    );
    const changedWorkspaceId = await watchPromise;
    check(
      changedWorkspaceId === watcherWorkspaces[0].workspace_id,
      `Watcher event carried the wrong workspace: ${changedWorkspaceId}`,
    );
    await waitForBodyText(page, "page-0.txt");
    await waitForBodyText(page, "live-note.txt");
    const navButton = page.getByRole("button", { name: "Go to live-note.txt" });
    await navButton.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await navButton.getAttribute("title")) === "live-note.txt",
      "Filename navigation must carry a full-path tooltip.",
    );
    const scrollable = await page.evaluate(() =>
      Array.from(document.querySelectorAll("div.overflow-x-auto")).some(
        (element) => element.scrollWidth > element.clientWidth + 20,
      ),
    );
    check(scrollable, "Long patch lines must scroll horizontally.");
    await screenshot(page, screenshotDir, "13-live-watcher-diff");
    console.log("PASS live-watcher-diff-filename-nav-horizontal-scroll");

    // ---------------------------------------------------------------- checkpoint restore normal
    await createProjectThroughUi(page, "Restore Project", restoreRoot);
    await createThreadThroughUi(page, "worktree");
    const restoreHello = await helloCount(page);
    await submitViaForm(page, "checkpoint turn one");
    await waitHello(page, restoreHello + 1);
    await waitForBadge(page, "Idle");
    await reloadWorkspace(page, "Restore Project");
    const restoreId = await projectIdByName(page, "Restore Project");
    await waitForCheckpoint(page, restoreId);
    const restoreWorkspaces = (await workspacesOf(page, restoreId)).filter(
      (workspace) => workspace.kind === "worktree",
    );
    check(restoreWorkspaces.length === 1, "Restore worktree missing.");
    const restorePath = restoreWorkspaces[0].worktree_path;
    const trackedAdded = path.join(restorePath, "tracked-added.txt");
    const untrackedAdded = path.join(restorePath, "untracked-added.txt");
    writeFileSync(trackedAdded, "tracked after checkpoint\n");
    runGit(["add", "tracked-added.txt"], restorePath);
    writeFileSync(untrackedAdded, "untracked after checkpoint\n");
    await openReview(page, "diff");
    await page.getByRole("button", { name: "Restore", exact: true }).click();
    await waitForFs(
      () => !existsSync(trackedAdded) && !existsSync(untrackedAdded),
      "normal restore removes added files",
    );
    await waitForBadge(page, "Idle");
    await screenshot(page, screenshotDir, "14-checkpoint-normal-restore");
    await page.getByRole("button", { name: "Undo", exact: true }).click();
    await waitForFs(
      () => existsSync(trackedAdded) && existsSync(untrackedAdded),
      "undo restore brings added files back",
    );
    console.log("PASS checkpoint-restore-normal-and-undo");

    // ---------------------------------------------------------------- skipped-files restore
    const skippedFile = path.join(restorePath, "skipped-big.bin");
    writeFileSync(skippedFile, Buffer.alloc(4096, 0x5a));
    const skippedHello = await helloCount(page);
    await submitViaForm(page, "checkpoint turn two");
    await waitHello(page, skippedHello + 1);
    await waitForBodyText(
      page,
      "checkpoint skipped 1 path(s) beyond the snapshot budget",
    );
    await page.getByRole("button", { name: "Restore", exact: true }).click();
    const skippedDialog = page.getByRole("dialog", {
      name: /restore skipped files/i,
    });
    await skippedDialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    const skippedText = await skippedDialog.textContent();
    check(
      skippedText.includes("skipped-big.bin"),
      "Dialog must list affected skipped path.",
    );
    check(
      skippedText.includes("stay untouched on disk") &&
        skippedText.includes("cannot be undone"),
      "Dialog must disclose preservation and overwrite.",
    );
    check(
      existsSync(skippedFile),
      "Unconfirmed restore wrote before confirmation.",
    );
    await screenshot(page, screenshotDir, "15-checkpoint-skipped-confirmation");
    await skippedDialog
      .getByRole("button", { name: "Confirm restore" })
      .click();
    await waitForFs(
      () =>
        existsSync(skippedFile) &&
        !existsSync(trackedAdded) &&
        !existsSync(untrackedAdded),
      "confirmed restore preserves skipped path and removes added files",
    );
    await page.getByRole("button", { name: "Undo", exact: true }).click();
    await waitForFs(
      () => existsSync(trackedAdded) && existsSync(untrackedAdded),
      "undo after skipped restore restores prior state",
    );
    console.log("PASS checkpoint-skipped-confirmation-preservation-and-undo");

    // ---------------------------------------------------------------- dirty worktree force clean
    await selectProject(page, "Watcher Project");
    await selectThread(page, 0);
    await openReview(page, "diff");
    const dirtyRoot = watcherPath;
    writeFileSync(path.join(dirtyRoot, "README.md"), "deliberately dirty\n");
    // Clean must target the watcher worktree: its changed-file navigator is
    // unique, so a stale view of another workspace cannot satisfy this wait.
    await page
      .locator('nav[aria-label="Changed files"]', { hasText: "live-note.txt" })
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    // A running PTY independently blocks workspace clean; clear sessions left
    // by earlier terminal scenarios so the dirty-worktree guard is under test.
    await closeRunningPtySessions(page, watcherWorkspaces[0].workspace_id);
    await page.getByRole("button", { name: "Clean", exact: true }).click();
    const forceDialog = page.getByRole("dialog", {
      name: /force clean workspace/i,
    });
    await forceDialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await forceDialog.textContent()).includes(
        "changes that a normal clean refuses",
      ),
      "DirtyWorktree dialog explanation missing.",
    );
    await forceDialog.getByRole("button", { name: "Force clean" }).click();
    await page.waitForFunction(
      () => (document.body?.textContent ?? "").includes("cleaned"),
      { timeout: DEFAULT_TIMEOUT },
    );
    await screenshot(page, screenshotDir, "20-dirty-worktree-force-clean");
    console.log("PASS dirty-worktree-force-clean");

    // ---------------------------------------------------------------- cleaned workspace history
    const cleanedSelect = page.getByLabel("Checkpoint");
    await cleanedSelect.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await cleanedSelect.selectOption({ index: 0 });
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label^="Diff for "]').length >
        0,
      { timeout: DEFAULT_TIMEOUT },
    );
    check(
      invalidStateResponses.length === 0,
      `Cleaned workspace produced 409 InvalidState: ${invalidStateResponses.join(", ")}`,
    );
    const conversationOnly = page.getByRole("button", {
      name: "Restore conversation only",
    });
    check(
      await conversationOnly.isEnabled(),
      "Conversation-only restore must stay enabled.",
    );
    check(
      await page.getByRole("button", { name: /^Restore files/ }).isDisabled(),
      "File restore must be disabled on cleaned workspaces.",
    );
    await screenshot(page, screenshotDir, "21-cleaned-checkpoint-history");

    // A cleaned workspace with no checkpoints shows the explicit read-only notice.
    await createProjectThroughUi(
      page,
      "Clean No History Project",
      createE2eGitRepo(),
    );
    await createThreadThroughUi(page, "worktree");
    await reloadWorkspace(page, "Clean No History Project");
    const noHistoryId = await projectIdByName(page, "Clean No History Project");
    const noHistoryWorkspaces = (await workspacesOf(page, noHistoryId)).filter(
      (workspace) => workspace.kind === "worktree",
    );
    check(noHistoryWorkspaces.length === 1, "No-history worktree missing.");
    const noHistoryPath = noHistoryWorkspaces[0].worktree_path;
    writeFileSync(path.join(noHistoryPath, "dirty.txt"), "dirty\n");
    runGit(["add", "dirty.txt"], noHistoryPath);
    await openReview(page, "diff");
    await page.getByRole("button", { name: "Clean", exact: true }).click();
    const noHistoryDialog = page.getByRole("dialog", {
      name: /force clean workspace/i,
    });
    await noHistoryDialog.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    await noHistoryDialog.getByRole("button", { name: "Force clean" }).click();
    await waitForBodyText(
      page,
      "No checkpoints are available for this read-only workspace",
    );
    check(
      invalidStateResponses.length === 0,
      "Zero-checkpoint cleaned workspace must not request a live diff.",
    );
    await screenshot(page, screenshotDir, "22-clean-no-checkpoints-notice");
    console.log("PASS cleaned-history-zero-409-and-conversation-rollback");

    // ---------------------------------------------------------------- guards
    await selectProject(page, "E2E Project");
    await selectThread(page, 0);
    // A second thread bound to the same (main) workspace via the public create surface.
    await createThreadThroughUi(page, "main");
    await openReview(page, "diff");
    const restoreFilesButton = page.getByRole("button", {
      name: /^Restore files/,
    });
    await restoreFilesButton.waitFor({
      state: "visible",
      timeout: DEFAULT_TIMEOUT,
    });
    check(
      await restoreFilesButton.isDisabled(),
      "Shared workspace must disable file restore.",
    );
    check(
      await page
        .getByRole("button", { name: "Merge", exact: true })
        .isDisabled(),
      "Merge disabled on main.",
    );
    check(
      await page
        .getByRole("button", { name: "Clean", exact: true })
        .isDisabled(),
      "Clean disabled on main.",
    );
    check(
      await page
        .getByRole("button", { name: "Restore conversation only" })
        .isEnabled(),
      "Conversation-only restore stays available on main.",
    );
    await screenshot(page, screenshotDir, "23-shared-main-guards");

    await createProjectThroughUi(
      page,
      "Guards Plain Project",
      createE2ePlainDir(),
    );
    await createThreadThroughUi(page, "main");
    await openReview(page, "diff");
    await waitForBodyText(page, /not a Git checkout|Git is unavailable/i);
    check(
      await page
        .getByRole("button", { name: "Merge", exact: true })
        .isDisabled(),
      "Merge disabled on non-Git.",
    );
    check(
      await page
        .getByRole("button", { name: "Clean", exact: true })
        .isDisabled(),
      "Clean disabled on non-Git.",
    );
    check(
      await page.getByRole("button", { name: /^Restore files/ }).isDisabled(),
      "File restore disabled on non-Git.",
    );
    await screenshot(page, screenshotDir, "24-nongit-capability-notices");
    console.log("PASS shared-main-nongit-and-capability-guards");

    // ---------------------------------------------------------------- visible RPC error alerts
    await selectProject(page, "Concurrency Project");
    await selectThread(page, 0);
    await openReview(page, "diff");
    await page.getByRole("button", { name: "Undo", exact: true }).click();
    const reviewAlert = page
      .locator('div[role="alert"]', { hasText: "Dismiss" })
      .first();
    await reviewAlert.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    check(
      (await reviewAlert.textContent()).includes("Dismiss"),
      "Review RPC alert must be dismissible.",
    );
    await reviewAlert.getByRole("button", { name: "Dismiss" }).click();
    await reviewAlert.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });

    // Double-promote one queued item synchronously: the second command fails on
    // a turn that is no longer queued and surfaces the thread-pane alert.
    await closeReview(page);
    setCodexMode("slow-approval");
    await submitViaForm(page, "rpc alert anchor");
    await page.getByRole("button", { name: "Approve", exact: true }).waitFor({
      state: "visible",
      timeout: LONG_TIMEOUT,
    });
    await setFollowUp(page, "queue");
    await submitViaForm(page, "rpc alert queued");
    await page.waitForFunction(
      () =>
        document.querySelectorAll('section[aria-label="Queued turns"] ul li')
          .length >= 1,
      { timeout: DEFAULT_TIMEOUT },
    );
    await page.evaluate(() => {
      const item = document.querySelector(
        'section[aria-label="Queued turns"] ul li',
      );
      const promote = Array.from(item?.querySelectorAll("button") ?? []).find(
        (button) => button.textContent?.trim() === "Promote to steer",
      );
      if (!promote) throw new Error("Promote to steer button missing");
      promote.click();
      promote.click();
    });
    const threadAlert = page.locator('div[role="alert"]', {
      hasText: "Dismiss",
    });
    await threadAlert
      .first()
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await screenshot(page, screenshotDir, "25-visible-rpc-error-alerts");
    await threadAlert.first().getByRole("button", { name: "Dismiss" }).click();
    setCodexMode("fast");
    console.log("PASS visible-rpc-error-alerts-both-panes");

    // ---------------------------------------------------------------- non-Git backward compatibility
    await submitViaForm(page, "finish pending turn");
    await page.getByRole("button", { name: "Approve", exact: true }).click();
    setCodexMode("fast");
    const plainRoot = createE2ePlainDir();
    await createProjectThroughUi(page, "Plain Project", plainRoot);
    await createThreadThroughUi(page, "main");
    const plainHello = await helloCount(page);
    await submitViaForm(page, "non-git backward compatibility");
    await waitHello(page, plainHello + 1);
    await screenshot(page, screenshotDir, "26-nongit-flow");
    console.log("PASS non-git-backward-compatibility");

    check(
      pageErrors.length === 0,
      `Uncaught page errors:\n${pageErrors.join("\n")}`,
    );
    await context.close();
    await browser.close();
    browser = null;
    console.log(`E2E screenshots written to: ${screenshotDir}`);
    console.log("E2E RESULT: PASS (all core workflows asserted)");
  } catch (error) {
    if (browser) {
      try {
        await browser.close();
      } catch {
        // ignore
      }
    }
    console.error("E2E RESULT: FAIL");
    console.error(error);
    process.exitCode = 1;
  } finally {
    if (serveProc && serveProc.exitCode === null) {
      serveProc.kill("SIGTERM");
      await delay(1000);
      if (serveProc.exitCode === null) {
        try {
          serveProc.kill("SIGKILL");
        } catch {
          // ignore
        }
      }
    }
    if (
      serveExitCode !== null &&
      serveExitCode !== 0 &&
      process.exitCode !== 1
    ) {
      console.error(`braid serve exited with code ${serveExitCode}`);
    }
  }
}
