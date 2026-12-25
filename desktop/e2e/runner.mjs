#!/usr/bin/env node
// Electron E2E runner: runs the core, proxy, native and upgrade suites in
// isolated HOME sandboxes and writes a machine-readable report.

import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { ensureBuild, repoRoot } from "./harness.mjs";

function parseArgs(argv) {
  const options = {
    build: false,
    suiteIds: [],
    keepEnv: false,
    reportDir: null,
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
      case "--keep-env":
        options.keepEnv = true;
        break;
      case "--suite":
        options.suiteIds = String(value ?? "")
          .split(",")
          .map((item) => item.trim().toLowerCase())
          .filter(Boolean);
        index += 1;
        break;
      case "--report-dir":
        options.reportDir = value ?? null;
        index += 1;
        break;
      default:
        if (arg.startsWith("--suite=")) {
          options.suiteIds = arg
            .slice("--suite=".length)
            .split(",")
            .map((item) => item.trim().toLowerCase())
            .filter(Boolean);
        } else if (arg.startsWith("--report-dir=")) {
          options.reportDir = arg.slice("--report-dir=".length);
        } else {
          throw new Error(`Unknown argument: ${arg}`);
        }
    }
  }
  return options;
}

const SUITES = {
  core: "./core.spec.mjs",
  proxy: "./proxy.spec.mjs",
  native: "./native.spec.mjs",
  upgrade: "./upgrade.spec.mjs",
};

async function main() {
  const options = parseArgs(process.argv);
  const selected =
    options.suiteIds.length > 0 ? options.suiteIds : Object.keys(SUITES);
  for (const id of selected) {
    if (!SUITES[id]) {
      throw new Error(`Unknown Electron E2E suite: ${id}`);
    }
  }
  const artifacts = ensureBuild({ build: options.build });
  const runId = new Date()
    .toISOString()
    .replace(/[-:]/g, "")
    .replace(/\..*/, "");
  const reportDir = path.resolve(
    options.reportDir ?? path.join(repoRoot, "target", "electron-e2e-report", runId),
  );
  mkdirSync(reportDir, { recursive: true });

  const results = [];
  let failed = false;
  for (const id of selected) {
    const startedAt = Date.now();
    let status = "passed";
    let error = null;
    try {
      const module = await import(SUITES[id]);
      const checks = await module.run({
        ...artifacts,
        keepEnv: options.keepEnv,
        reportDir,
      });
      results.push({
        suite: id,
        status,
        durationMs: Date.now() - startedAt,
        checks,
      });
      console.log(`[${id}] PASSED (${checks.length} checks)`);
    } catch (cause) {
      status = "failed";
      failed = true;
      error = cause instanceof Error ? cause.stack ?? cause.message : String(cause);
      results.push({
        suite: id,
        status,
        durationMs: Date.now() - startedAt,
        checks: [],
        error,
      });
      console.error(`[${id}] FAILED\n${error}`);
    }
  }
  const report = {
    schema: "braid-electron-e2e-report.v1",
    runId,
    status: failed ? "failed" : "passed",
    artifacts: {
      appMain: artifacts.appMain,
      sidecar: artifacts.sidecar,
      electron: artifacts.electronBinary,
    },
    results,
  };
  writeFileSync(
    path.join(reportDir, "report.json"),
    `${JSON.stringify(report, null, 2)}\n`,
  );
  console.log(`Electron E2E ${report.status.toUpperCase()}`);
  console.log(`  report ${path.join(reportDir, "report.json")}`);
  process.exit(failed ? 1 : 0);
}

main().catch((error) => {
  console.error(error?.stack ?? error);
  process.exit(1);
});
