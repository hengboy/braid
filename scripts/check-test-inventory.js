#!/usr/bin/env node
/**
 * Test inventory baseline guard.
 *
 * Ensures tests, fixtures and incident corpora are never silently dropped or
 * converted into ignored/pending tests. Supports `--fast` for static
 * filesystem inventory checks and full mode (default) that also queries live
 * Cargo and Vitest test counts.
 */

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const MAX_BUFFER = 64 * 1024 * 1024;

function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

function isNonNegativeInt(value) {
  return Number.isInteger(value) && value >= 0;
}

/**
 * Count tests printed by `cargo test -- --list`.
 *
 * @param {string} stdout
 * @returns {number}
 */
export function parseCargoTestList(stdout) {
  let count = 0;
  for (const rawLine of String(stdout ?? "").split(/\r?\n/)) {
    if (/:\s+test$/.test(rawLine.trim())) count += 1;
  }
  return count;
}

/**
 * Extract total, pending (including todo) and failed counts from Vitest's JSON
 * reporter payload.
 *
 * @param {unknown} report
 * @returns {{ total: number, pending: number, failed: number }}
 */
export function parseVitestJsonReport(report) {
  if (report === null || typeof report !== "object" || Array.isArray(report)) {
    throw new Error("Vitest JSON report must be an object");
  }
  const total = report.numTotalTests;
  const pending = report.numPendingTests ?? 0;
  const todo = report.numTodoTests ?? 0;
  const failed = report.numFailedTests ?? 0;
  if (
    !isNonNegativeInt(total) ||
    !isNonNegativeInt(pending) ||
    !isNonNegativeInt(todo) ||
    !isNonNegativeInt(failed)
  ) {
    throw new Error("Vitest JSON report is missing valid numeric test counts");
  }
  return { total, pending: pending + todo, failed };
}

function normalizeVitestObserved(suite) {
  if (suite === null || typeof suite !== "object" || Array.isArray(suite)) {
    return null;
  }
  const total = suite.total ?? suite.numTotalTests;
  const pendingBase = suite.pending ?? suite.numPendingTests;
  const todo = suite.todo ?? suite.numTodoTests ?? 0;
  if (
    !isNonNegativeInt(total) ||
    !isNonNegativeInt(pendingBase) ||
    !isNonNegativeInt(todo)
  ) {
    return null;
  }
  return { total, pending: pendingBase + todo };
}

/**
 * Evaluate observed repository test inventory against `checks/test-manifest.json`.
 *
 * @param {object} manifest
 * @param {object} observed
 * @param {{ fast?: boolean }} [options]
 * @returns {{ ok: boolean, errors: Array<{ section: string, code: string, message: string }> }}
 */
export function evaluateInventory(manifest, observed, options = {}) {
  const fast = options.fast === true;
  const errors = [];

  if (
    manifest === null ||
    typeof manifest !== "object" ||
    Array.isArray(manifest)
  ) {
    errors.push({
      section: "manifest",
      code: "invalid-manifest",
      message: "test manifest must be a JSON object",
    });
    return { ok: false, errors };
  }

  if (
    observed === null ||
    typeof observed !== "object" ||
    Array.isArray(observed)
  ) {
    errors.push({
      section: "observed",
      code: "invalid-observed",
      message: "observed inventory must be an object",
    });
    return { ok: false, errors };
  }

  const requiredUnitFiles = manifest.check_unit_test_files;
  if (
    !Array.isArray(requiredUnitFiles) ||
    requiredUnitFiles.length === 0 ||
    requiredUnitFiles.some(
      (name) => typeof name !== "string" || name.trim().length === 0,
    )
  ) {
    errors.push({
      section: "check_unit_test_files",
      code: "invalid-manifest",
      message:
        "manifest must declare check_unit_test_files as a non-empty array of file names",
    });
  } else {
    const unitFiles = observed.check_unit_test_files;
    if (!Array.isArray(unitFiles) || unitFiles.length === 0) {
      errors.push({
        section: "check_unit_test_files",
        code: "empty-unit-test-dir",
        message: "checks/tests contains no unit test files",
      });
    } else {
      const present = new Set(unitFiles);
      for (const requiredFile of requiredUnitFiles) {
        if (!present.has(requiredFile)) {
          errors.push({
            section: "check_unit_test_files",
            code: "missing-unit-test-file",
            message: `required unit test file missing from checks/tests: ${requiredFile}`,
          });
        }
      }
    }
  }

  const observedFixtures =
    observed.fixtures !== null &&
    typeof observed.fixtures === "object" &&
    !Array.isArray(observed.fixtures)
      ? observed.fixtures
      : {};
  if (
    manifest.fixtures === null ||
    typeof manifest.fixtures !== "object" ||
    Array.isArray(manifest.fixtures) ||
    Object.keys(manifest.fixtures).length === 0
  ) {
    errors.push({
      section: "fixtures",
      code: "invalid-manifest",
      message: "manifest must declare a non-empty fixtures baseline object",
    });
  } else {
    for (const [fixtureId, spec] of Object.entries(manifest.fixtures)) {
      const minCases = spec?.min_cases;
      if (!isNonNegativeInt(minCases)) {
        errors.push({
          section: `fixtures.${fixtureId}`,
          code: "invalid-manifest",
          message: `manifest fixture "${fixtureId}" must declare a non-negative integer min_cases`,
        });
        continue;
      }
      const actualCount = observedFixtures[fixtureId];
      if (!isNonNegativeInt(actualCount) || actualCount < minCases) {
        errors.push({
          section: `fixtures.${fixtureId}`,
          code: "insufficient-fixture-cases",
          message: `fixture "${fixtureId}" has ${actualCount ?? 0} case(s), below baseline ${minCases}`,
        });
      }
    }
  }

  if (!isNonNegativeInt(manifest.min_incidents)) {
    errors.push({
      section: "incidents",
      code: "invalid-manifest",
      message: "manifest must declare a non-negative integer min_incidents",
    });
  } else {
    const actualIncidents = observed.incidents;
    if (
      !isNonNegativeInt(actualIncidents) ||
      actualIncidents < manifest.min_incidents
    ) {
      errors.push({
        section: "incidents",
        code: "insufficient-incidents",
        message: `incident corpus has ${actualIncidents ?? 0} entry/entries, below baseline ${manifest.min_incidents}`,
      });
    }
  }

  for (const suiteKey of ["rust_workspace", "rust_desktop"]) {
    const baseline = manifest[suiteKey];
    if (
      baseline === null ||
      typeof baseline !== "object" ||
      Array.isArray(baseline) ||
      !isNonNegativeInt(baseline.min_total) ||
      !isNonNegativeInt(baseline.max_ignored)
    ) {
      errors.push({
        section: suiteKey,
        code: "invalid-manifest",
        message: `manifest ${suiteKey} must declare non-negative integer min_total and max_ignored`,
      });
      continue;
    }
    if (fast) continue;

    const actual = observed[suiteKey];
    if (
      actual === null ||
      typeof actual !== "object" ||
      !isNonNegativeInt(actual.total) ||
      !isNonNegativeInt(actual.ignored)
    ) {
      errors.push({
        section: suiteKey,
        code: "missing-suite-observation",
        message: `${suiteKey} observation must provide non-negative integer total and ignored counts`,
      });
      continue;
    }
    if (actual.total < baseline.min_total) {
      errors.push({
        section: suiteKey,
        code: "test-count-below-baseline",
        message: `${suiteKey} total tests ${actual.total} is below baseline ${baseline.min_total}`,
      });
    }
    if (actual.ignored > baseline.max_ignored) {
      errors.push({
        section: suiteKey,
        code: "ignored-tests-above-baseline",
        message: `${suiteKey} ignored tests ${actual.ignored} exceeds baseline ${baseline.max_ignored}`,
      });
    }
  }

  for (const suiteKey of ["vitest_root", "vitest_client_runtime"]) {
    const baseline = manifest[suiteKey];
    if (
      baseline === null ||
      typeof baseline !== "object" ||
      Array.isArray(baseline) ||
      !isNonNegativeInt(baseline.min_total) ||
      !isNonNegativeInt(baseline.max_pending)
    ) {
      errors.push({
        section: suiteKey,
        code: "invalid-manifest",
        message: `manifest ${suiteKey} must declare non-negative integer min_total and max_pending`,
      });
      continue;
    }
    if (fast) continue;

    const actual = normalizeVitestObserved(observed[suiteKey]);
    if (actual === null) {
      errors.push({
        section: suiteKey,
        code: "missing-suite-observation",
        message: `${suiteKey} observation must provide non-negative integer total and pending counts`,
      });
      continue;
    }
    if (actual.total < baseline.min_total) {
      errors.push({
        section: suiteKey,
        code: "test-count-below-baseline",
        message: `${suiteKey} total tests ${actual.total} is below baseline ${baseline.min_total}`,
      });
    }
    if (actual.pending > baseline.max_pending) {
      errors.push({
        section: suiteKey,
        code: "pending-tests-above-baseline",
        message: `${suiteKey} pending/todo tests ${actual.pending} exceeds baseline ${baseline.max_pending}`,
      });
    }
  }

  return { ok: errors.length === 0, errors };
}

export function collectStaticInventory(root) {
  const testsDir = path.join(root, "checks", "tests");
  let unitTestFiles = [];
  if (fs.existsSync(testsDir)) {
    unitTestFiles = fs
      .readdirSync(testsDir, { withFileTypes: true })
      .filter((entry) => entry.isFile())
      .map((entry) => entry.name)
      .sort();
  }

  const fixturesDir = path.join(root, "checks", "fixtures");
  const fixtures = {};
  if (fs.existsSync(fixturesDir)) {
    for (const entry of fs.readdirSync(fixturesDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const casesPath = path.join(fixturesDir, entry.name, "cases.json");
      if (!fs.existsSync(casesPath)) {
        fixtures[entry.name] = 0;
        continue;
      }
      try {
        const parsed = JSON.parse(fs.readFileSync(casesPath, "utf8"));
        fixtures[entry.name] = Array.isArray(parsed?.cases)
          ? parsed.cases.length
          : 0;
      } catch {
        fixtures[entry.name] = 0;
      }
    }
  }

  const incidentsDir = path.join(root, "checks", "incidents");
  let incidents = 0;
  if (fs.existsSync(incidentsDir)) {
    for (const entry of fs.readdirSync(incidentsDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      if (fs.existsSync(path.join(incidentsDir, entry.name, "case.json"))) {
        incidents += 1;
      }
    }
  }

  return {
    check_unit_test_files: unitTestFiles,
    fixtures,
    incidents,
  };
}

function runCommand(command, args, cwd) {
  const result = spawnSync(command, args, {
    cwd,
    encoding: "utf8",
    maxBuffer: MAX_BUFFER,
  });
  if (result.error) {
    throw new Error(
      `failed to run ${command} ${args.join(" ")}: ${messageOf(result.error)}`,
    );
  }
  if (result.status !== 0) {
    const stderr = (result.stderr ?? "").trim();
    const stdout = (result.stdout ?? "").trim();
    const detail = stderr || stdout;
    throw new Error(
      `${command} ${args.join(" ")} exited ${result.status}${detail ? `: ${detail.slice(-400)}` : ""}`,
    );
  }
  return result.stdout ?? "";
}

function collectCargoSuite(root, extraArgs) {
  const totalOut = runCommand(
    "cargo",
    ["test", ...extraArgs, "--locked", "--", "--list"],
    root,
  );
  const ignoredOut = runCommand(
    "cargo",
    ["test", ...extraArgs, "--locked", "--", "--list", "--ignored"],
    root,
  );
  return {
    total: parseCargoTestList(totalOut),
    ignored: parseCargoTestList(ignoredOut),
  };
}

function collectVitestSuite(root, filterArgs) {
  const outputPath = path.join(
    os.tmpdir(),
    `braid-vitest-${process.pid}-${crypto.randomUUID()}.json`,
  );
  try {
    runCommand(
      "pnpm",
      [
        ...filterArgs,
        "exec",
        "vitest",
        "run",
        "--reporter=json",
        "--outputFile",
        outputPath,
      ],
      root,
    );
    const parsed = JSON.parse(fs.readFileSync(outputPath, "utf8"));
    return parseVitestJsonReport(parsed);
  } finally {
    fs.rmSync(outputPath, { force: true });
  }
}

function parseCliArgs(argv) {
  const defaultRoot = path.resolve(import.meta.dirname, "..");
  const options = {
    fast: false,
    root: defaultRoot,
    manifest: null,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--fast") {
      options.fast = true;
    } else if (arg === "--root") {
      const value = argv[++index];
      if (!value) throw new Error("--root requires a directory path");
      options.root = path.resolve(value);
    } else if (arg === "--manifest") {
      const value = argv[++index];
      if (!value) throw new Error("--manifest requires a file path");
      options.manifest = path.resolve(value);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  options.manifest ??= path.join(options.root, "checks", "test-manifest.json");
  return options;
}

function formatSummary(observed, fast) {
  const fixtureTotal = Object.values(observed.fixtures).reduce(
    (sum, count) => sum + count,
    0,
  );
  const parts = [
    `unit_files=${observed.check_unit_test_files.length}`,
    `fixtures=${Object.keys(observed.fixtures).length}(${fixtureTotal} cases)`,
    `incidents=${observed.incidents}`,
  ];
  if (!fast) {
    parts.push(
      `rust_workspace=${observed.rust_workspace.total}(ignored:${observed.rust_workspace.ignored})`,
      `rust_desktop=${observed.rust_desktop.total}(ignored:${observed.rust_desktop.ignored})`,
      `vitest_root=${observed.vitest_root.total}(pending:${observed.vitest_root.pending})`,
      `vitest_client_runtime=${observed.vitest_client_runtime.total}(pending:${observed.vitest_client_runtime.pending})`,
    );
  }
  return parts.join(", ");
}

function main() {
  const options = parseCliArgs(process.argv.slice(2));
  const manifest = JSON.parse(fs.readFileSync(options.manifest, "utf8"));
  const observed = collectStaticInventory(options.root);

  if (!options.fast) {
    observed.rust_workspace = collectCargoSuite(options.root, []);
    observed.rust_desktop = collectCargoSuite(options.root, [
      "--manifest-path",
      "src-tauri/Cargo.toml",
    ]);
    observed.vitest_root = collectVitestSuite(options.root, []);
    observed.vitest_client_runtime = collectVitestSuite(options.root, [
      "--filter",
      "@braid/client-runtime",
    ]);
  }

  const verdict = evaluateInventory(manifest, observed, { fast: options.fast });
  const mode = options.fast ? "fast" : "full";
  if (!verdict.ok) {
    console.error(
      `check-test-inventory (${mode}): FAILED (${verdict.errors.length} problem(s))`,
    );
    for (const error of verdict.errors) {
      console.error(`  [${error.code}] ${error.message}`);
    }
    return 1;
  }

  console.log(
    `check-test-inventory (${mode}): OK (${formatSummary(observed, options.fast)})`,
  );
  return 0;
}

const isDirectExecution =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isDirectExecution) {
  try {
    process.exitCode = main();
  } catch (error) {
    console.error(`check-test-inventory: ${messageOf(error)}`);
    process.exitCode = 1;
  }
}
