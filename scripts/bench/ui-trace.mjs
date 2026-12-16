#!/usr/bin/env node
// Playwright trace benchmark for the workbench UI.
//
// Observes a live Braid workbench during a streaming session and asserts the client-perceived
// responsiveness budgets: long tasks over 50 ms, dropped-frame rate, thread-switch first-screen
// time and JS heap growth. Writes a Playwright trace plus a JSON summary and exits non-zero when a
// threshold is exceeded.

import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";

const DEFAULT_URL = "http://127.0.0.1:8787";
const DEFAULT_DURATION_SECONDS = 10;
const DEFAULT_LONG_TASK_MS = 50;
const DEFAULT_MAX_LONG_TASKS = 0;
const DEFAULT_FRAME_THRESHOLD_MS = 16.7;
const DEFAULT_MAX_DROP_RATE = 0.03;
const DEFAULT_MAX_SWITCH_MS = 100;
const DEFAULT_MAX_HEAP_GROWTH_MB = 64;

function fail(message) {
  console.error(`ui-trace: ${message}`);
  process.exit(2);
}

function parseArgs(argv) {
  const options = {
    url: process.env.BRAID_URL ?? DEFAULT_URL,
    pairingCode: process.env.BRAID_PAIRING_CODE ?? null,
    token: process.env.BRAID_TOKEN ?? null,
    chromePath: process.env.BRAID_CHROME_PATH ?? null,
    outputDir: null,
    durationSeconds: DEFAULT_DURATION_SECONDS,
    warmupSeconds: 1,
    longTaskMs: DEFAULT_LONG_TASK_MS,
    maxLongTasks: DEFAULT_MAX_LONG_TASKS,
    frameThresholdMs: DEFAULT_FRAME_THRESHOLD_MS,
    maxDropRate: DEFAULT_MAX_DROP_RATE,
    maxSwitchMs: DEFAULT_MAX_SWITCH_MS,
    maxHeapGrowthMb: DEFAULT_MAX_HEAP_GROWTH_MB,
    skipSwitch: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const next = () => {
      index += 1;
      if (index >= argv.length) fail(`${arg} requires a value`);
      return argv[index];
    };
    switch (arg) {
      case "--url":
        options.url = next();
        break;
      case "--pairing-code":
        options.pairingCode = next();
        break;
      case "--token":
        options.token = next();
        break;
      case "--chrome":
        options.chromePath = next();
        break;
      case "--output-dir":
        options.outputDir = next();
        break;
      case "--duration-seconds":
        options.durationSeconds = Number(next());
        break;
      case "--warmup-seconds":
        options.warmupSeconds = Number(next());
        break;
      case "--long-task-ms":
        options.longTaskMs = Number(next());
        break;
      case "--max-long-tasks":
        options.maxLongTasks = Number(next());
        break;
      case "--frame-threshold-ms":
        options.frameThresholdMs = Number(next());
        break;
      case "--max-drop-rate":
        options.maxDropRate = Number(next());
        break;
      case "--max-switch-ms":
        options.maxSwitchMs = Number(next());
        break;
      case "--max-heap-growth-mb":
        options.maxHeapGrowthMb = Number(next());
        break;
      case "--skip-switch":
        options.skipSwitch = true;
        break;
      default:
        fail(`unknown argument: ${arg}`);
    }
  }
  for (const [name, value] of [
    ["duration-seconds", options.durationSeconds],
    ["warmup-seconds", options.warmupSeconds],
    ["long-task-ms", options.longTaskMs],
    ["max-long-tasks", options.maxLongTasks],
    ["frame-threshold-ms", options.frameThresholdMs],
    ["max-drop-rate", options.maxDropRate],
    ["max-switch-ms", options.maxSwitchMs],
    ["max-heap-growth-mb", options.maxHeapGrowthMb],
  ]) {
    if (!Number.isFinite(value) || value < 0) fail(`--${name} must be a non-negative number`);
  }
  if (!/^https?:\/\//.test(options.url)) fail(`--url must be http or https: ${options.url}`);
  return options;
}

function findChromeExecutable(override) {
  if (override) {
    if (!existsSync(override)) fail(`Chrome path does not exist: ${override}`);
    return override;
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
  fail("No local Chrome/Chromium found; set BRAID_CHROME_PATH or pass --chrome <path>.");
}

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function pairThroughUi(page, pairingCode) {
  const input = page.locator("#pairing-code");
  await input.waitFor({ state: "visible", timeout: 30_000 });
  await input.fill(pairingCode);
  await page.getByRole("button", { name: "Pair" }).click();
  await page.waitForFunction(() => !document.querySelector("#pairing-code"), {
    timeout: 30_000,
  });
}

async function installObservers(page, longTaskMs) {
  await page.evaluate((thresholdMs) => {
    const state = { active: true, longTasks: [], frames: [] };
    window.__braidUiTrace = state;
    if (typeof PerformanceObserver === "function") {
      try {
        const observer = new PerformanceObserver((list) => {
          for (const entry of list.getEntries()) {
            if (entry.duration > thresholdMs) {
              state.longTasks.push({
                start: Math.round(entry.startTime),
                duration: Math.round(entry.duration),
              });
            }
          }
        });
        observer.observe({ entryTypes: ["longtask"] });
        state.longTaskObserver = observer;
      } catch {
        // Older Chromium builds may not expose the longtask entry type.
      }
    }
    let previous = 0;
    const tick = (now) => {
      if (!state.active) return;
      if (previous > 0) state.frames.push(now - previous);
      previous = now;
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }, longTaskMs);
}

async function finishObservers(page) {
  return page.evaluate(() => {
    const state = window.__braidUiTrace ?? { longTasks: [], frames: [] };
    state.active = false;
    try {
      state.longTaskObserver?.disconnect();
    } catch {
      // Ignore an observer that was never installed.
    }
    return { longTasks: state.longTasks, frames: state.frames };
  });
}

async function heapUsage(session) {
  const { usedSize } = await session.send("Runtime.getHeapUsage");
  return usedSize;
}

async function measureThreadSwitch(page) {
  const rows = page.locator("[data-thread-card][data-thread-id]");
  const count = await rows.count();
  if (count === 0) return null;
  const timings = [];
  const attempts = Math.min(count, 3);
  for (let index = 0; index < attempts; index += 1) {
    const row = rows.nth(index);
    const threadId = await row.getAttribute("data-thread-id");
    if (!threadId) continue;
    const current = await row.getAttribute("aria-current");
    if (current === "true" && index === 0) continue;
    const started = process.hrtime.bigint();
    await row.click();
    await page.waitForFunction(
      (id) =>
        Array.from(document.querySelectorAll("[data-thread-card]")).some(
          (element) =>
            element.getAttribute("data-thread-id") === id &&
            element.getAttribute("aria-current") === "true",
        ),
      threadId,
      { timeout: 30_000 },
    );
    await page.evaluate(
      () =>
        new Promise((resolve) =>
          requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
        ),
    );
    const elapsedMs = Number(process.hrtime.bigint() - started) / 1e6;
    timings.push({ thread_id: threadId, first_screen_ms: Number(elapsedMs.toFixed(2)) });
  }
  return timings;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const chromePath = findChromeExecutable(options.chromePath);
  const outputDir =
    options.outputDir ?? path.join(tmpdir(), `braid-ui-trace-${Date.now()}`);
  mkdirSync(outputDir, { recursive: true });

  const browser = await chromium.launch({
    executablePath: chromePath,
    headless: true,
    args: ["--no-sandbox", "--disable-setuid-sandbox"],
  });
  let failed = false;
  try {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    if (options.token) {
      await context.addCookies([
        { name: "braid_session", value: options.token, url: options.url },
      ]);
    }
    const page = await context.newPage();
    const pageErrors = [];
    page.on("pageerror", (error) => pageErrors.push(String(error?.message ?? error)));
    const session = await context.newCDPSession(page);

    await context.tracing.start({ screenshots: false, snapshots: true, sources: false });
    await page.goto(options.url, { waitUntil: "networkidle", timeout: 60_000 });
    if (options.pairingCode) {
      await pairThroughUi(page, options.pairingCode);
    }
    await page.waitForSelector("#root", { state: "attached", timeout: 30_000 });
    if (options.warmupSeconds > 0) await delay(options.warmupSeconds * 1000);

    const heapBefore = await heapUsage(session);
    await installObservers(page, options.longTaskMs);
    await delay(options.durationSeconds * 1000);
    const observed = await finishObservers(page);

    const switchTimings = options.skipSwitch ? [] : (await measureThreadSwitch(page)) ?? [];
    const heapAfter = await heapUsage(session);
    await context.tracing.stop({ path: path.join(outputDir, "trace.zip") });

    const frames = observed.frames.filter((value) => Number.isFinite(value) && value > 0);
    const droppedFrames = frames.filter((value) => value > options.frameThresholdMs);
    const dropRate = frames.length === 0 ? 0 : droppedFrames.length / frames.length;
    const heapGrowthMb = (heapAfter - heapBefore) / (1024 * 1024);
    const worstSwitchMs = switchTimings.reduce(
      (worst, entry) => Math.max(worst, entry.first_screen_ms),
      0,
    );

    const failures = [];
    if (observed.longTasks.length > options.maxLongTasks) {
      failures.push(
        `${observed.longTasks.length} long tasks over ${options.longTaskMs} ms (max ${options.maxLongTasks})`,
      );
    }
    if (dropRate > options.maxDropRate) {
      failures.push(
        `dropped frame rate ${(dropRate * 100).toFixed(2)}% exceeds ${(options.maxDropRate * 100).toFixed(2)}%`,
      );
    }
    if (!options.skipSwitch && switchTimings.length === 0) {
      failures.push("no thread-switch measurement was possible (no thread rows rendered)");
    }
    if (switchTimings.length > 0 && worstSwitchMs > options.maxSwitchMs) {
      failures.push(
        `thread switch first screen ${worstSwitchMs.toFixed(1)} ms exceeds ${options.maxSwitchMs} ms`,
      );
    }
    if (heapGrowthMb > options.maxHeapGrowthMb) {
      failures.push(
        `JS heap growth ${heapGrowthMb.toFixed(1)} MiB exceeds ${options.maxHeapGrowthMb} MiB`,
      );
    }

    const summary = {
      url: options.url,
      duration_seconds: options.durationSeconds,
      long_tasks: observed.longTasks,
      long_task_threshold_ms: options.longTaskMs,
      frame_count: frames.length,
      frame_threshold_ms: options.frameThresholdMs,
      dropped_frame_count: droppedFrames.length,
      dropped_frame_rate: Number(dropRate.toFixed(5)),
      thread_switches: switchTimings,
      worst_thread_switch_ms: Number(worstSwitchMs.toFixed(2)),
      heap_before_bytes: heapBefore,
      heap_after_bytes: heapAfter,
      heap_growth_mb: Number(heapGrowthMb.toFixed(2)),
      page_errors: pageErrors,
      failures,
      trace_path: path.join(outputDir, "trace.zip"),
    };
    writeFileSync(
      path.join(outputDir, "ui-trace-summary.json"),
      `${JSON.stringify(summary, null, 2)}\n`,
    );
    console.log(JSON.stringify(summary, null, 2));
    failed = failures.length > 0 || pageErrors.length > 0;
    if (pageErrors.length > 0) {
      console.error(`ui-trace: ${pageErrors.length} page error(s) observed`);
    }
    for (const failure of failures) {
      console.error(`ui-trace: FAIL: ${failure}`);
    }
  } finally {
    await browser.close();
  }
  if (failed) process.exit(1);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
