#!/usr/bin/env node
// Compatibility entry point for the historical browser E2E command.
//
// The fixed suite runner owns argument parsing, the isolated temp workspace,
// provider shims and the `braid-e2e-report.v1` report; this file only forwards
// argv so existing `pnpm test:e2e -- ...` invocations keep working.

import { spawnSync } from "node:child_process";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const runner = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "e2e",
  "runner.js",
);

const result = spawnSync(process.execPath, [runner, ...process.argv.slice(2)], {
  stdio: "inherit",
  env: process.env,
});

if (result.error) {
  console.error(result.error.message);
  process.exit(1);
}
process.exit(result.status ?? 1);
