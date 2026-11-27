#!/usr/bin/env node
// Real browser E2E verification: pairs against a live braid serve (built dist), exercises
// the web workbench with a local Chrome via playwright-core, and captures screenshots.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { chromium } from "playwright-core";

function fail(message) {
  console.error(message);
  process.exit(1);
}

function parseArgs(argv) {
  let screenshotDir = process.env.BRAID_E2E_SCREENSHOT_DIR ?? null;
  for (let i = 2; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--screenshot-dir") {
      screenshotDir = argv[i + 1] ?? null;
      i += 1;
    } else if (arg.startsWith("--screenshot-dir=")) {
      screenshotDir = arg.slice("--screenshot-dir=".length);
    }
  }
  if (!screenshotDir) {
    screenshotDir = path.join(process.cwd(), "screenshots");
  }
  return { screenshotDir };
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
    "C:\\\\Program Files\\\\Google\\\\Chrome\\\\Application\\\\chrome.exe",
    "C:\\\\Program Files (x86)\\\\Google\\\\Chrome\\\\Application\\\\chrome.exe",
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return candidate;
    }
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
  const braidBin = path.join(repoRoot, "target", "debug", "braid");
  const braidBinRelease = path.join(repoRoot, "target", "release", "braid");
  if (existsSync(braidBin)) {
    return braidBin;
  }
  if (existsSync(braidBinRelease)) {
    return braidBinRelease;
  }
  fail(
    `Missing built braid binary (expected ${braidBin} or ${braidBinRelease}). Run 'cargo build -p braid-cli --locked' first.`,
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
    if (parsed.address && parsed.code) {
      return parsed;
    }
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
function createE2eGitRepo() {
  const parent = mkdtempSync(path.join(tmpdir(), "braid-e2e-git-"));
  const root = path.join(parent, "repo");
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

async function createProjectThroughUi(page, name, rootPath) {
  await page.locator("#project-name").fill(name);
  await page.locator("#root-path").fill(rootPath);
  await page.getByRole("button", { name: "Create Project" }).click();
  await page
    .getByRole("button", { name })
    .waitFor({ state: "visible", timeout: 30_000 });
}

async function createThreadThroughUi(page, workspaceMode) {
  const selector = page.getByLabel("Workspace mode");
  if ((await selector.count()) > 0) {
    await selector.selectOption(workspaceMode);
  }
  await page.getByRole("button", { name: "New Thread" }).click();
  const textbox = page.getByRole("textbox", { name: "Message" });
  await textbox.waitFor({ state: "visible", timeout: 60_000 });
  return textbox;
}

async function selectFirstThread(page) {
  const candidates = [
    'aside[aria-label="Threads"] ul li button',
    '[aria-label="Thread list"] ul li button',
    '[data-testid="thread-list"] li button',
  ];
  for (const selector of candidates) {
    const buttons = page.locator(selector);
    try {
      await buttons.first().waitFor({ state: "visible", timeout: 15_000 });
    } catch (_error) {
      continue;
    }
    await buttons.first().click();
    return;
  }
  fail("No thread button found in the thread list pane after reload.");
}

async function main() {
  const repoRoot = process.cwd();
  const { screenshotDir } = parseArgs(process.argv);
  mkdirSync(screenshotDir, { recursive: true });

  const chromeExecutable = findChromeExecutable();
  const braidBin = ensureBuiltArtifacts(repoRoot);

  const useLiveCli = process.env.BRAID_E2E_LIVE === "1";
  const isolatedHome = mkdtempSync(path.join(tmpdir(), "braid-e2e-home-"));
  const fakeCodexScript = path.join(
    repoRoot,
    "crates",
    "braid-adapters",
    "tests",
    "fixtures",
    "fake_codex_app_server.mjs",
  );
  if (!useLiveCli && !existsSync(fakeCodexScript)) {
    fail(`Missing fake codex app-server fixture: ${fakeCodexScript}`);
  }

  let childPath = process.env.PATH ?? "";
  let childEnv = {
    ...process.env,
    HOME: isolatedHome,
    PATH: childPath,
  };
  if (!useLiveCli) {
    const binDir = mkdtempSync(path.join(tmpdir(), "braid-e2e-bin-"));
    const codexShim = path.join(binDir, "codex");
    const codexShimBody = `#!/bin/sh\nexec node ${JSON.stringify(fakeCodexScript)} "$@"\n`;
    writeFileSync(codexShim, codexShimBody, { mode: 0o755 });
    const fakeClaudeScript = path.join(
      repoRoot,
      "crates",
      "braid-adapters",
      "tests",
      "fixtures",
      "fake_claude_cli.mjs",
    );
    if (existsSync(fakeClaudeScript)) {
      const claudeShim = path.join(binDir, "claude");
      const claudeShimBody = `#!/bin/sh\nexec node ${JSON.stringify(fakeClaudeScript)} "$@"\n`;
      writeFileSync(claudeShim, claudeShimBody, { mode: 0o755 });
    }
    childPath = `${binDir}:${process.env.PATH ?? ""}`;
    childEnv = {
      ...process.env,
      HOME: isolatedHome,
      PATH: childPath,
      FAKE_CODEX_APPROVAL: "1",
    };
  } else {
    childEnv = {
      ...process.env,
      HOME: isolatedHome,
      PATH: process.env.PATH ?? "",
    };
  }

  const bannerLines = [];
  const serveProc = spawn(
    braidBin,
    ["serve", "--bind", "127.0.0.1:0", "--web-dist", "dist", "--pair"],
    {
      cwd: repoRoot,
      env: childEnv,
      stdio: ["ignore", "pipe", "pipe"],
    },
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
    if (!parsed.address || !parsed.code) {
      fail(
        "Failed to parse listening address or pairing code from braid serve output.",
      );
    }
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
    });
    const page = await context.newPage();

    const pageErrors = [];
    page.on("pageerror", (error) => {
      pageErrors.push(String(error?.message ? error.message : error));
    });
    page.on("console", (message) => {
      if (message.type() === "error" || message.type() === "warning") {
        console.error(`[browser console:${message.type()}] ${message.text()}`);
      }
    });

    await page.goto(baseUrl, { waitUntil: "networkidle" });

    // Screenshot 1: pairing dialog visible.
    const pairingInput = page.locator("#pairing-code");
    await pairingInput.waitFor({ state: "visible", timeout: 15_000 });
    await page.screenshot({
      path: path.join(screenshotDir, "01-pairing.png"),
      fullPage: true,
    });

    await pairingInput.fill(pairingCode);
    const pairButton = page.getByRole("button", { name: "Pair" });
    await pairButton.click();

    // Wait for pairing to complete: dialog should close.
    await page.waitForFunction(() => !document.querySelector("#pairing-code"), {
      timeout: 30_000,
    });

    // Verify session cookie is HttpOnly and localStorage has no 64-hex-or-long-token values.
    const cookies = await context.cookies();
    const sessionCookie = cookies.find(
      (cookie) => cookie.name === "braid_session",
    );
    if (!sessionCookie) {
      fail(
        "Expected braid_session cookie after pairing, but it was not found.",
      );
    }
    if (sessionCookie.httpOnly !== true) {
      fail(
        `Expected braid_session cookie to be HttpOnly, got httpOnly=${sessionCookie.httpOnly}`,
      );
    }

    const storageSnapshot = await page.evaluate(() => {
      const result = { localStorage: {}, sessionStorage: {} };
      try {
        for (let i = 0; i < window.localStorage.length; i += 1) {
          const key = window.localStorage.key(i);
          if (key !== null)
            result.localStorage[key] = window.localStorage.getItem(key);
        }
      } catch (_error) {
        // ignore
      }
      try {
        for (let i = 0; i < window.sessionStorage.length; i += 1) {
          const key = window.sessionStorage.key(i);
          if (key !== null)
            result.sessionStorage[key] = window.sessionStorage.getItem(key);
        }
      } catch (_error) {
        // ignore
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
        if (hex64Pattern.test(strVal)) {
          fail(
            `${storeName} contains a 64-hex token-like value under key "${key}".`,
          );
        }
        if (tokenLikePattern.test(strVal)) {
          fail(
            `${storeName} contains a long token-like value (>=64 chars) under key "${key}".`,
          );
        }
      }
    }

    // Wait for host descriptor/ready state: HostHeader shows provider dots and badge "Ready" or "Degraded".
    await page.waitForFunction(
      () => {
        const badges = Array.from(document.querySelectorAll("span,div"));
        const readyBadge = badges.find((el) => {
          const t = el.textContent?.trim();
          return t === "Ready" || t === "Degraded";
        });
        if (!readyBadge) return false;
        return true;
      },
      { timeout: 30_000 },
    );

    // Check provider readiness dots are visibly non-transparent.
    const dotStates = await page.evaluate(() => {
      const dots = Array.from(
        document.querySelectorAll(
          'ul[aria-label="Providers"] li span[aria-hidden="true"]',
        ),
      );
      return dots.map((dot) => {
        const style = window.getComputedStyle(dot);
        return {
          backgroundColor: style.backgroundColor,
          className: dot.className,
        };
      });
    });
    if (dotStates.length === 0) {
      fail(
        "Expected at least one provider readiness dot in HostHeader, found none.",
      );
    }
    for (const dot of dotStates) {
      if (!isOpaqueColor(dot.backgroundColor)) {
        fail(
          `Expected provider readiness dot to have non-transparent background, got "${dot.backgroundColor}" (class="${dot.className}").`,
        );
      }
    }

    await page.screenshot({
      path: path.join(screenshotDir, "02-ready.png"),
      fullPage: true,
    });

    // Create a Project: fill Project name and Root path, click "Create Project".
    const projectNameInput = page.locator("#project-name");
    await projectNameInput.waitFor({ state: "visible", timeout: 15_000 });
    await projectNameInput.fill("E2E Project");
    const rootPathInput = page.locator("#root-path");
    const projectRoot = useLiveCli ? repoRoot : isolatedHome;
    await rootPathInput.fill(projectRoot);
    const createProjectButton = page.getByRole("button", {
      name: "Create Project",
    });
    await createProjectButton.click();

    // Wait for the project to appear in the sidebar (button text is the project name).
    await page
      .getByRole("button", { name: "E2E Project" })
      .waitFor({ state: "visible", timeout: 30_000 });

    // Create a Thread: "New Thread" button appears in Threads section.
    const newThreadButton = page.getByRole("button", { name: "New Thread" });
    await newThreadButton.waitFor({ state: "visible", timeout: 30_000 });
    await newThreadButton.click();

    // Wait for a thread to appear/select. In the Threads aside there may be a thread button.
    let messageTextarea = page.getByRole("textbox", { name: "Message" });
    try {
      await messageTextarea.waitFor({ state: "visible", timeout: 60_000 });
    } catch (err) {
      const bodyText = await page.evaluate(() =>
        document.body ? document.body.textContent : "",
      );
      console.error(
        "Body text snapshot after thread create attempt:\n" +
          bodyText.slice(0, 6000),
      );
      // Last resort: look for any thread-like button inside the Threads panel
      const threadButtons = page.locator(
        'aside[aria-label="Threads"] button[aria-current], aside[aria-label="Threads"] ul li button',
      );
      const count = await threadButtons.count();
      if (count > 0) {
        await threadButtons.first().click();
        await delay(500);
        messageTextarea = page.getByRole("textbox", { name: "Message" });
        await messageTextarea.waitFor({ state: "visible", timeout: 30_000 });
      } else {
        throw err;
      }
    }

    // Toggle Plan mode and Full access independently.
    const planModeCheckbox = page.getByRole("checkbox", { name: "Plan mode" });
    const fullAccessCheckbox = page.getByRole("checkbox", {
      name: "Full access",
    });
    await planModeCheckbox.waitFor({ state: "visible", timeout: 15_000 });
    await fullAccessCheckbox.waitFor({ state: "visible", timeout: 15_000 });

    // Toggle Plan mode on then off (independent of Full access).
    const planCheckedBefore = await planModeCheckbox.isChecked();
    await planModeCheckbox.click();
    await delay(200);
    const planCheckedAfterToggleOn = await planModeCheckbox.isChecked();
    if (planCheckedAfterToggleOn === planCheckedBefore) {
      fail("Expected Plan mode checkbox state to change after clicking.");
    }
    await planModeCheckbox.click();
    await delay(200);
    const planCheckedAfterToggleOff = await planModeCheckbox.isChecked();
    if (planCheckedAfterToggleOff !== planCheckedBefore) {
      fail(
        "Expected Plan mode checkbox to return to original state after second click.",
      );
    }

    // Toggle Full access independently.
    const fullAccessBefore = await fullAccessCheckbox.isChecked();
    await fullAccessCheckbox.click();
    await delay(200);
    const fullAccessAfterToggleOn = await fullAccessCheckbox.isChecked();
    if (fullAccessAfterToggleOn === fullAccessBefore) {
      fail("Expected Full access checkbox state to change after clicking.");
    }
    // Ensure Plan mode unchanged by Full access toggle (if it was off, still off unless we changed it).
    const planAfterFullAccessToggle = await planModeCheckbox.isChecked();
    if (planAfterFullAccessToggle !== planCheckedAfterToggleOff) {
      fail("Plan mode state changed unexpectedly when toggling Full access.");
    }
    // Restore Full access to its original state so the submitted turn stays supervised.
    await fullAccessCheckbox.click();
    await delay(200);
    const fullAccessAfterToggleOff = await fullAccessCheckbox.isChecked();
    if (fullAccessAfterToggleOff !== fullAccessBefore) {
      fail(
        "Expected Full access checkbox to return to original state after second click.",
      );
    }

    // Submit a prompt.
    await messageTextarea.fill(
      "Run a tool that requires approval then say hello from fake",
    );
    // The follow-up toggle is also labelled Steer/Queue, so target the submit control by its
    // idle label instead of matching the toggle.
    const sendButton = page.getByRole("button", { name: "Send", exact: true });
    await sendButton.click();

    // Wait for supervised tool approval card to appear and resolve.
    const approveButton = page.getByRole("button", { name: "Approve" });
    await approveButton.waitFor({ state: "visible", timeout: 60_000 });
    await page.screenshot({
      path: path.join(screenshotDir, "03-approval.png"),
      fullPage: true,
    });
    await approveButton.click();

    // Wait for assistant text to stream and complete. With fake_codex_app_server.mjs in approval mode,
    // it completes with "hello from fake" after approval.
    await page.waitForFunction(
      () => {
        const bodyText = document.body ? document.body.textContent : "";
        return bodyText.includes("hello from fake");
      },
      { timeout: 60_000 },
    );
    await delay(1000);

    // Reload and verify Project, Thread, persisted assistant reply remain visible.
    await page.reload({ waitUntil: "networkidle" });
    await page.waitForFunction(
      () => document.body?.textContent.includes("E2E Project"),
      { timeout: 30_000 },
    );
    // After reload, the app may require re-pairing in some flows, but in this same-origin cookie flow
    // the HttpOnly cookie persists in the browser context; we need to be resilient.
    // Check if pairing dialog is shown again (it shouldn't be if cookie still valid).
    const pairingStillVisible = await page
      .locator("#pairing-code")
      .isVisible()
      .catch(() => false);
    if (pairingStillVisible) {
      fail(
        "Pairing dialog reappeared after reload; expected session cookie to persist in browser context.",
      );
    }
    await page.waitForFunction(
      () => document.body?.textContent.includes("hello from fake"),
      { timeout: 30_000 },
    );
    await page.screenshot({
      path: path.join(screenshotDir, "04-after-reload.png"),
      fullPage: true,
    });

    // --- Extended workbench coverage (isolated worktree, diff, terminal, queue, non-Git) ---
    const gitRoot = createE2eGitRepo();
    // Same basename as gitRoot under a different parent: equal-basename worktree
    // isolation is still exercised, without sharing a registered root path.
    const worktreeGitRoot = createE2eGitRepo();
    for (let i = 0; i < 30; i += 1) {
      writeFileSync(path.join(gitRoot, `page-${i}.txt`), `changed ${i}\n`);
    }

    await createProjectThroughUi(page, "Worktree Project", worktreeGitRoot);
    const autoWorktree = page.getByRole("checkbox", {
      name: "Auto worktree for Worktree Project",
      exact: true,
    });
    if ((await autoWorktree.count()) > 0) {
      if (!(await autoWorktree.isChecked())) await autoWorktree.click();
      await page.reload({ waitUntil: "networkidle" });
      await page
        .getByRole("button", { name: "Worktree Project" })
        .waitFor({ state: "visible", timeout: 30_000 });
      const persistedToggle = page.getByRole("checkbox", {
        name: "Auto worktree for Worktree Project",
        exact: true,
      });
      if (!(await persistedToggle.isChecked())) {
        fail("Expected auto_worktree to stay enabled after reload.");
      }
    }

    // Project selection is component state, so the auto-worktree reload reset it
    // to the first project. Re-select before creating this project's thread.
    await page.getByRole("button", { name: "Worktree Project" }).click();
    await page.waitForFunction(
      () =>
        Array.from(document.querySelectorAll("button")).some(
          (button) =>
            button.textContent?.trim() === "Worktree Project" &&
            button.getAttribute("aria-current") === "true",
        ),
      { timeout: 15_000 },
    );

    const worktreeTextbox = await createThreadThroughUi(page, "worktree");
    await worktreeTextbox.fill("worktree round trip");
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(
      () => document.body?.textContent.includes("hello from fake"),
      { timeout: 60_000 },
    );
    await page.screenshot({
      path: path.join(screenshotDir, "05-worktree-roundtrip.png"),
      fullPage: true,
    });
    await page.reload({ waitUntil: "networkidle" });
    await page.getByRole("button", { name: "Worktree Project" }).click();
    await selectFirstThread(page);
    await page.waitForFunction(
      () => document.body?.textContent.includes("worktree round trip"),
      { timeout: 30_000 },
    );
    const hasBranchBadge = await page.evaluate(() =>
      /braid\/[a-z0-9-]+/.test(document.body?.textContent ?? ""),
    );
    if (!hasBranchBadge) {
      fail("Expected an isolated worktree branch badge to survive reload.");
    }

    // A main-workspace project with many dirty files exercises diff pagination.
    await createProjectThroughUi(page, "Diff Project", gitRoot);
    const diffTextbox = await createThreadThroughUi(page, "main");
    await diffTextbox.fill("show paginated diff");
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(
      () => document.body?.textContent.includes("hello from fake"),
      { timeout: 60_000 },
    );
    await page.getByRole("button", { name: /review/i }).click();
    await page.getByRole("tab", { name: /diff/i }).click();
    await page
      .getByText("page-0.txt")
      .first()
      .waitFor({ state: "visible", timeout: 30_000 });
    await page.getByRole("button", { name: /next page/i }).click();
    await page.waitForFunction(
      () => document.body?.textContent.includes("page-29.txt"),
      { timeout: 30_000 },
    );
    const splitButton = page.getByRole("button", { name: /split/i });
    if ((await splitButton.count()) > 0) await splitButton.click();
    await page.screenshot({
      path: path.join(screenshotDir, "06-paginated-diff.png"),
      fullPage: true,
    });

    await page.getByRole("tab", { name: /terminal/i }).click();
    const startTerminal = page.getByRole("button", {
      name: /start terminal|new terminal/i,
    });
    if ((await startTerminal.count()) > 0) await startTerminal.click();
    await page.waitForFunction(
      () =>
        Boolean(document.querySelector(".xterm")) ||
        /terminal (unavailable|fallback)/i.test(
          document.body?.textContent ?? "",
        ),
      { timeout: 30_000 },
    );
    await page.screenshot({
      path: path.join(screenshotDir, "07-terminal.png"),
      fullPage: true,
    });

    // Queue position and attachment chip must survive a browser reload.
    const queueToggle = page.getByRole("button", { name: /^queue$/i });
    if ((await queueToggle.count()) > 0) await queueToggle.click();
    const fileInput = page.locator('input[type="file"]');
    if ((await fileInput.count()) === 0) {
      fail("Expected an attachment file input in the composer.");
    }
    await fileInput.setInputFiles({
      name: "e2e-note.txt",
      mimeType: "text/plain",
      buffer: Buffer.from("persisted attachment"),
    });
    await page
      .getByText("e2e-note.txt")
      .first()
      .waitFor({ state: "visible", timeout: 30_000 });
    await page
      .getByRole("textbox", { name: "Message" })
      .fill("/queue verify queue persistence");
    await page
      .locator("form:has(textarea[aria-label='Message']) button[type='submit']")
      .click();
    await page.waitForFunction(
      () => document.body?.textContent.includes("verify queue persistence"),
      { timeout: 30_000 },
    );
    await page.reload({ waitUntil: "networkidle" });
    await page.getByRole("button", { name: "Diff Project" }).click();
    await selectFirstThread(page);
    await page.waitForFunction(
      () =>
        document.body?.textContent.includes("verify queue persistence") &&
        document.body?.textContent.includes("e2e-note.txt"),
      { timeout: 30_000 },
    );
    await page.screenshot({
      path: path.join(screenshotDir, "08-queue-after-reload.png"),
      fullPage: true,
    });

    // Non-Git directories keep the original main-workspace flow working.
    const plainRoot = createE2ePlainDir();
    await createProjectThroughUi(page, "Plain Project", plainRoot);
    const plainTextbox = await createThreadThroughUi(page, "main");
    await plainTextbox.fill("non-git backward compatibility");
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(
      () => document.body?.textContent.includes("hello from fake"),
      { timeout: 60_000 },
    );
    await page.screenshot({
      path: path.join(screenshotDir, "09-nongit-flow.png"),
      fullPage: true,
    });

    if (pageErrors.length > 0) {
      fail(
        `Uncaught page errors were reported:\n${pageErrors.map((error) => `- ${error}`).join("\n")}`,
      );
    }

    await context.close();
    await browser.close();
    browser = null;

    console.log(`E2E screenshots written to: ${screenshotDir}`);
  } catch (error) {
    if (browser) {
      try {
        await browser.close();
      } catch (_closeError) {
        // ignore
      }
    }
    console.error(error);
    process.exitCode = 1;
  } finally {
    if (serveProc && serveProc.exitCode === null) {
      serveProc.kill("SIGTERM");
      await delay(1000);
      if (serveProc.exitCode === null) {
        try {
          serveProc.kill("SIGKILL");
        } catch (_error) {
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

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
