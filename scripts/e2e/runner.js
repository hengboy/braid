#!/usr/bin/env node
// Fixed browser E2E runner: one isolated sandbox, one real host, 14 suites and
// one versioned JSON/HTML report.

import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import process from "node:process";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

import { chromium } from "playwright-core";

import { createSandbox } from "./env.js";
import { selectSuites, suites } from "./registry.js";
import {
  assembleReport,
  assertReport,
  missingScreenshotFiles,
} from "./report-schema.js";
import { createRunState } from "./suite-context.js";

const repoRoot = path.resolve(fileURLToPath(new URL("../..", import.meta.url)));
const require = createRequire(import.meta.url);
const playwrightVersion = require("playwright-core/package.json").version;

function parseArgs(argv) {
  const options = {
    build: false,
    failFast: false,
    headed: false,
    live: process.env.BRAID_E2E_LIVE === "1",
    keepEnv: false,
    keepOnFail: false,
    selfContained: false,
    skipFreshnessCheck: false,
    reportDir:
      process.env.BRAID_E2E_REPORT_DIR ??
      process.env.BRAID_E2E_SCREENSHOT_DIR ??
      null,
    suiteIds: [],
    chromePath: process.env.BRAID_CHROME_PATH ?? null,
  };
  for (let index = 2; index < argv.length; index += 1) {
    const arg = argv[index];
    const value = argv[index + 1];
    switch (arg) {
      case "--":
        break;
      case "--build":
        options.build = true;
        break;
      case "--fail-fast":
        options.failFast = true;
        break;
      case "--headed":
        options.headed = true;
        break;
      case "--live":
        options.live = true;
        break;
      case "--keep-env":
        options.keepEnv = true;
        break;
      case "--keep-on-fail":
        options.keepOnFail = true;
        break;
      case "--self-contained":
        options.selfContained = true;
        break;
      case "--skip-freshness-check":
        options.skipFreshnessCheck = true;
        break;
      case "--suite":
        options.suiteIds = (value ?? "")
          .split(",")
          .map((item) => item.trim().toUpperCase())
          .filter(Boolean);
        index += 1;
        break;
      case "--report-dir":
      case "--screenshot-dir":
        options.reportDir = value ?? null;
        index += 1;
        break;
      case "--chrome":
        options.chromePath = value ?? null;
        index += 1;
        break;
      case "--help":
      case "-h":
        printHelp();
        process.exit(0);
        break;
      default:
        if (arg.startsWith("--suite=")) {
          options.suiteIds = arg
            .slice("--suite=".length)
            .split(",")
            .map((item) => item.trim().toUpperCase())
            .filter(Boolean);
        } else if (arg.startsWith("--report-dir=")) {
          options.reportDir = arg.slice("--report-dir=".length);
        } else if (arg.startsWith("--chrome=")) {
          options.chromePath = arg.slice("--chrome=".length);
        } else {
          throw new Error(`Unknown argument: ${arg}`);
        }
    }
  }
  return options;
}

function printHelp() {
  console.log(`Usage: node scripts/e2e/runner.js [options]

  --build                 Build dist/ and the embedded braid CLI first
  --suite S01,S03         Run only the named suites
  --report-dir <dir>      Report directory (default target/e2e-report/<run-id>)
  --self-contained        Inline screenshots as Base64 into index.html
  --fail-fast             Stop after the first failed case
  --keep-env              Keep the sandbox after the run
  --keep-on-fail          Keep the sandbox only when a case failed
  --headed                Show the managed Chromium window
  --live                  Use the operator's real provider CLIs
  --skip-freshness-check  Do not warn about stale build artifacts
  --chrome <path>         Chrome executable for host browser discovery (default BRAID_CHROME_PATH)
`);
}

/** Sends one bearer-authenticated JSON request to the host API. */
async function hostJson(baseUrl, token, method, urlPath, body) {
  const response = await fetch(`${baseUrl}${urlPath}`, {
    method,
    headers: {
      accept: "application/json",
      authorization: `Bearer ${token}`,
      ...(body === undefined ? {} : { "content-type": "application/json" }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(
      `${method} ${urlPath} failed: HTTP ${response.status} ${text}`,
    );
  }
  return text ? JSON.parse(text) : null;
}

/** Waits for Chromium's DevToolsActivePort file and reads its endpoint. */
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
  throw new Error(
    `Timed out waiting for ${portFile} from the managed Chromium.`,
  );
}

function git(argument) {
  const result = spawnSync("git", argument, {
    cwd: repoRoot,
    encoding: "utf8",
  });
  return result.status === 0 ? result.stdout.trim() : "";
}

function runIdOf(date) {
  const stamp = date
    .toISOString()
    .replace(/[-:]/g, "")
    .replace("T", "-")
    .replace(/\..*/, "");
  const random = Math.floor(Math.random() * 0xffff)
    .toString(16)
    .padStart(4, "0");
  return `${stamp}-${random}`;
}

function loadCoverage(repoRootPath) {
  const manifestPath = path.join(
    repoRootPath,
    "scripts",
    "e2e",
    "coverage-manifest.json",
  );
  if (!existsSync(manifestPath)) {
    return {
      manifestVersion: 0,
      features: [],
      total: 0,
      mapped: 0,
      missing: [],
    };
  }
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  const known = new Set(suites.map((suite) => suite.id));
  const features = [];
  const missing = [];
  for (const [feature, suiteIds] of Object.entries(manifest.features ?? {})) {
    const valid = (suiteIds ?? []).filter((id) => known.has(id));
    features.push({ feature, suiteIds: valid });
    if (valid.length === 0) missing.push(feature);
  }
  return {
    manifestVersion: manifest.version ?? 1,
    features,
    total: features.length,
    mapped: features.length - missing.length,
    missing,
  };
}

function formatDuration(ms) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  return `${minutes}m ${seconds % 60}s`;
}

async function writeArtifacts(report, reportDir, options) {
  const reportPath = path.join(reportDir, "report.json");
  writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
  const { writeReport } = await import("./html-reporter.js");
  const written = await writeReport(report, {
    reportDir,
    selfContained: options.selfContained,
  });
  return { reportPath, ...written };
}

function updateLatest(reportDir, latestDir) {
  rmSync(latestDir, { recursive: true, force: true });
  mkdirSync(path.dirname(latestDir), { recursive: true });
  cpSync(reportDir, latestDir, { recursive: true });
  return latestDir;
}

async function main() {
  const options = parseArgs(process.argv);
  const startedAt = new Date();
  const runId = runIdOf(startedAt);
  const reportRoot = path.join(repoRoot, "target", "e2e-report");
  const reportDir = path.resolve(
    options.reportDir ?? path.join(reportRoot, runId),
  );
  const screenshotsDir = path.join(reportDir, "screenshots");
  const logsDir = path.join(reportDir, "logs");
  for (const dir of [reportDir, screenshotsDir, logsDir]) {
    mkdirSync(dir, { recursive: true });
  }

  const selected = selectSuites(options.suiteIds);
  if (selected.length === 0) {
    throw new Error(`No suites matched ${options.suiteIds.join(",")}`);
  }
  console.log(
    `E2E run ${runId}: ${selected.map((suite) => suite.id).join(", ")}`,
  );

  let sandbox = null;
  let browser = null;
  let browserVersion = "";
  let primaryHost = null;
  let sandboxState = { cleaned: false, kept: false, root: "" };
  const suiteRecords = [];
  let runError = null;

  try {
    sandbox = await createSandbox({
      repoRoot,
      build: options.build,
      skipFreshnessCheck: options.skipFreshnessCheck,
      keepEnv: options.keepEnv,
      keepOnFail: options.keepOnFail,
      live: options.live,
      logDir: logsDir,
    });
    sandboxState.root = sandbox.root;
    console.log(`E2E sandbox: ${sandbox.root}`);

    const runnerToken = randomBytes(32).toString("hex");
    const browserEnv = {
      BRAID_AUTH_TOKEN: runnerToken,
      BRAID_BROWSER_LOOPBACK_CDP: "1",
    };
    if (options.chromePath) {
      if (!existsSync(options.chromePath)) {
        throw new Error(`Chrome not found: ${options.chromePath}`);
      }
      browserEnv.BRAID_BROWSER_CHROME_PATH = options.chromePath;
    }
    const host = await sandbox.startHost({
      name: "primary",
      extraEnv: browserEnv,
    });
    await host.ready();
    primaryHost = host;
    sandbox.primaryHost = primaryHost;
    console.log(`E2E host: ${primaryHost.baseUrl}`);

    const spaceResponse = await hostJson(
      primaryHost.baseUrl,
      runnerToken,
      "POST",
      "/api/browser/spaces",
      {
        project_id: null,
        name: "E2E Playwright",
        display_mode: options.headed ? "headful" : "headless",
      },
    );
    const space = spaceResponse.space;
    const sessionResponse = await hostJson(
      primaryHost.baseUrl,
      runnerToken,
      "POST",
      "/api/browser/sessions",
      { space_id: space.space_id, thread_id: null, url: "about:blank" },
    );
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
    browserVersion = browser.version();
    sandbox.e2eBrowser = {
      space,
      session,
      cdpUrl,
      profileDir,
      token: runnerToken,
    };
    console.log(`E2E browser: managed Chromium over ${cdpUrl}`);
    const shared = createRunState();
    shared.hosts.set("primary", primaryHost);

    for (const suite of selected) {
      try {
        const { runSuite } = await import("./suite-context.js");
        const record = await runSuite({
          suite,
          sandbox,
          browser,
          shared,
          options,
          screenshotsDir,
          log: (line) => console.log(line),
        });
        suiteRecords.push(record);
        console.log(
          `[${suite.id}] ${record.status.toUpperCase()} in ${formatDuration(record.durationMs)}`,
        );
        if (record.status === "failed") sandbox.failed = true;
      } catch (error) {
        sandbox.failed = true;
        suiteRecords.push({
          id: suite.id,
          title: suite.title,
          description: suite.description ?? "",
          feature: suite.feature ?? null,
          profile: suite.profile ?? "pure-browser",
          status: "failed",
          startedAt: new Date().toISOString(),
          durationMs: 0,
          cases: [
            {
              id: suite.cases[0]?.id ?? `${suite.id}-C01`,
              title: suite.title,
              tags: ["infrastructure"],
              status: "failed",
              startedAt: new Date().toISOString(),
              durationMs: 0,
              steps: [],
              screenshots: [],
              error: {
                message: String(error?.message ?? error),
                stack: String(error?.stack ?? error),
                pageErrors: [],
                consoleErrors: [],
                failedRequests: [],
                hostLogTail: primaryHost.logTail(20),
              },
            },
          ],
          screenshots: [],
        });
        console.error(
          `[${suite.id}] suite crashed: ${error?.message ?? error}`,
        );
        if (options.failFast) break;
      }
      if (
        options.failFast &&
        suiteRecords.some((record) => record.status === "failed")
      ) {
        break;
      }
    }
  } catch (error) {
    runError = error;
    sandbox?.killHostsSync();
  } finally {
    const managedBrowser = sandbox?.e2eBrowser;
    if (managedBrowser && primaryHost?.baseUrl) {
      await hostJson(
        primaryHost.baseUrl,
        managedBrowser.token,
        "DELETE",
        `/api/browser/spaces/${encodeURIComponent(managedBrowser.space.space_id)}`,
      ).catch(() => undefined);
    }
    if (sandbox) {
      const result = await sandbox.cleanup();
      sandboxState = {
        cleaned: result.cleaned,
        kept: result.kept,
        root: sandbox.root,
      };
      console.log(
        `E2E sandbox ${result.cleaned ? "removed" : `kept at ${sandbox.root}`}`,
      );
    }
  }

  const finishedAt = new Date();
  const coverage = loadCoverage(repoRoot);
  const environment = {
    repoRoot,
    branch: git(["rev-parse", "--abbrev-ref", "HEAD"]),
    sha: git(["rev-parse", "--short", "HEAD"]),
    node: process.version,
    chrome: browserVersion,
    browser: "managed-chromium",
    cdp: "loopback",
    playwright: playwrightVersion,
    platform: `${process.platform}-${process.arch}`,
    live: options.live,
    providers: options.live ? "live-cli" : "deterministic-fake",
    artifacts: sandbox
      ? {
          binary: sandbox.artifacts.binary,
          dist: sandbox.artifacts.distIndex,
          stage: sandbox.stageDir,
        }
      : {},
    sandbox: sandboxState,
    reportDir,
  };
  const report = assembleReport({
    runId,
    startedAt: startedAt.toISOString(),
    finishedAt: finishedAt.toISOString(),
    environment,
    coverage,
    suites: suiteRecords,
    selfContained: options.selfContained,
  });
  if (runError) {
    report.run.status = "failed";
    report.run.error = String(runError.stack ?? runError);
  }
  const problems = assertReport(report);
  void problems;
  const missingShots = missingScreenshotFiles(report, reportDir);
  if (missingShots.length > 0) {
    console.error(`Missing screenshots: ${missingShots.join(", ")}`);
    report.run.status = "failed";
  }
  const files = await writeArtifacts(report, reportDir, options);
  const latest = updateLatest(reportDir, path.join(reportRoot, "latest"));

  const { counts } = report.run;
  console.log("");
  console.log(`E2E ${report.run.status.toUpperCase()}`);
  console.log(
    `  suites ${counts.suites} · cases ${counts.passedCases}/${counts.cases} · steps ${counts.passedSteps}/${counts.steps} · screenshots ${counts.screenshots}`,
  );
  console.log(`  report  ${files.reportPath}`);
  console.log(`  html    ${files.indexPath}`);
  console.log(`  latest  ${latest}`);
  if (coverage.total > 0) {
    console.log(`  coverage ${coverage.mapped}/${coverage.total} features`);
  }
  if (runError) console.error(`  fatal: ${runError.message}`);
  const failed = report.run.status === "failed" || missingShots.length > 0;
  process.exitCode = failed ? 1 : 0;
  // The report is written; exit explicitly so the host-owned Chromium CDP
  // socket cannot keep this driver alive after the sandbox is gone.
  process.exit(failed ? 1 : 0);
}

main().catch((error) => {
  console.error(error?.stack ?? error);
  process.exitCode = 1;
});
