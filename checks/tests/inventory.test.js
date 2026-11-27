import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  collectStaticInventory,
  evaluateInventory,
  parseCargoTestList,
  parseVitestJsonReport,
} from "../../scripts/check-test-inventory.js";

function validManifest() {
  return {
    rust_workspace: { min_total: 232, max_ignored: 4 },
    rust_desktop: { min_total: 11, max_ignored: 0 },
    vitest_root: { min_total: 17, max_pending: 0 },
    vitest_client_runtime: { min_total: 23, max_pending: 0 },
    check_unit_test_files: [
      "verify.test.js",
      "changed.test.js",
      "registry.test.js",
      "docs.test.js",
      "suite.test.js",
      "suppressions.test.js",
      "inventory.test.js",
    ],
    fixtures: {
      "arch-boundaries": { min_cases: 2 },
      "tauri-command-registry": { min_cases: 9 },
      suppressions: { min_cases: 2 },
      "protocol-drift": { min_cases: 2 },
    },
    min_incidents: 1,
  };
}

function validObserved() {
  return {
    rust_workspace: { total: 232, ignored: 4 },
    rust_desktop: { total: 11, ignored: 0 },
    vitest_root: { total: 17, pending: 0 },
    vitest_client_runtime: { total: 23, pending: 0 },
    check_unit_test_files: [
      "verify.test.js",
      "changed.test.js",
      "registry.test.js",
      "docs.test.js",
      "suite.test.js",
      "suppressions.test.js",
      "inventory.test.js",
    ],
    fixtures: {
      "arch-boundaries": 2,
      "tauri-command-registry": 9,
      suppressions: 6,
      "protocol-drift": 2,
    },
    incidents: 1,
  };
}

test("matching full and fast inventories pass", () => {
  const full = evaluateInventory(validManifest(), validObserved());
  assert.equal(full.ok, true);
  assert.deepEqual(full.errors, []);

  const staticOnly = {
    check_unit_test_files: validObserved().check_unit_test_files,
    fixtures: validObserved().fixtures,
    incidents: validObserved().incidents,
  };
  const fast = evaluateInventory(validManifest(), staticOnly, { fast: true });
  assert.equal(fast.ok, true);
  assert.deepEqual(fast.errors, []);
});

test("empty unit test directory fails", () => {
  const observed = validObserved();
  observed.check_unit_test_files = [];
  const result = evaluateInventory(validManifest(), observed);
  assert.equal(result.ok, false);
  assert.ok(
    result.errors.some((error) => error.code === "empty-unit-test-dir"),
  );
});

test("missing required unit test file fails", () => {
  const observed = validObserved();
  observed.check_unit_test_files = observed.check_unit_test_files.filter(
    (name) => name !== "suppressions.test.js",
  );
  const result = evaluateInventory(validManifest(), observed);
  assert.equal(result.ok, false);
  assert.ok(
    result.errors.some(
      (error) =>
        error.code === "missing-unit-test-file" &&
        error.message.includes("suppressions.test.js"),
    ),
  );
});

test("Rust workspace and desktop test count drops fail", () => {
  const observed = validObserved();
  observed.rust_workspace.total = 231;
  observed.rust_desktop.total = 10;
  const result = evaluateInventory(validManifest(), observed);
  assert.equal(result.ok, false);
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "rust_workspace" &&
        error.code === "test-count-below-baseline",
    ),
  );
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "rust_desktop" &&
        error.code === "test-count-below-baseline",
    ),
  );
});

test("Rust ignored tests above baseline fail", () => {
  const observed = validObserved();
  observed.rust_workspace.ignored = 5;
  observed.rust_desktop.ignored = 1;
  const result = evaluateInventory(validManifest(), observed);
  assert.equal(result.ok, false);
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "rust_workspace" &&
        error.code === "ignored-tests-above-baseline",
    ),
  );
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "rust_desktop" &&
        error.code === "ignored-tests-above-baseline",
    ),
  );
});

test("Vitest total drops and numPendingTests > 0 fail", () => {
  const observed = validObserved();
  observed.vitest_root = { numTotalTests: 16, numPendingTests: 1 };
  observed.vitest_client_runtime = { total: 22, pending: 0, todo: 1 };
  const result = evaluateInventory(validManifest(), observed);
  assert.equal(result.ok, false);
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "vitest_root" &&
        error.code === "test-count-below-baseline",
    ),
  );
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "vitest_root" &&
        error.code === "pending-tests-above-baseline",
    ),
  );
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "vitest_client_runtime" &&
        error.code === "test-count-below-baseline",
    ),
  );
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "vitest_client_runtime" &&
        error.code === "pending-tests-above-baseline",
    ),
  );
});

test("reduced fixture cases and reduced incidents fail", () => {
  const observed = validObserved();
  observed.fixtures["tauri-command-registry"] = 8;
  delete observed.fixtures["protocol-drift"];
  observed.incidents = 0;
  const result = evaluateInventory(validManifest(), observed);
  assert.equal(result.ok, false);
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "fixtures.tauri-command-registry" &&
        error.code === "insufficient-fixture-cases",
    ),
  );
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "fixtures.protocol-drift" &&
        error.code === "insufficient-fixture-cases",
    ),
  );
  assert.ok(
    result.errors.some(
      (error) =>
        error.section === "incidents" &&
        error.code === "insufficient-incidents",
    ),
  );
});

test("Cargo list and Vitest JSON report parsers extract exact counts", () => {
  const cargoOutput = [
    "alpha::one: test",
    "alpha::two: test",
    "bench_case: benchmark",
    "2 tests, 1 benchmark",
  ].join("\n");
  assert.equal(parseCargoTestList(cargoOutput), 2);

  assert.deepEqual(
    parseVitestJsonReport({
      numTotalTests: 17,
      numPendingTests: 1,
      numTodoTests: 2,
      numFailedTests: 0,
    }),
    { total: 17, pending: 3, failed: 0 },
  );
});

test("collectStaticInventory counts unit files, fixture cases and incidents on disk", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "braid-inventory-"));
  try {
    fs.mkdirSync(path.join(dir, "checks", "tests"), { recursive: true });
    fs.writeFileSync(path.join(dir, "checks", "tests", "alpha.test.js"), "");
    fs.mkdirSync(path.join(dir, "checks", "fixtures", "demo"), {
      recursive: true,
    });
    fs.writeFileSync(
      path.join(dir, "checks", "fixtures", "demo", "cases.json"),
      JSON.stringify({ cases: [{ name: "one" }, { name: "two" }] }),
    );
    fs.mkdirSync(path.join(dir, "checks", "incidents", "2026-11-26-sample"), {
      recursive: true,
    });
    fs.writeFileSync(
      path.join(dir, "checks", "incidents", "2026-11-26-sample", "case.json"),
      "{}",
    );
    fs.mkdirSync(path.join(dir, "checks", "incidents", "empty-dir"), {
      recursive: true,
    });

    const observed = collectStaticInventory(dir);
    assert.deepEqual(observed, {
      check_unit_test_files: ["alpha.test.js"],
      fixtures: { demo: 2 },
      incidents: 1,
    });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("missing or malformed manifest sections and thresholds fail closed", () => {
  const emptyManifestResult = evaluateInventory({}, validObserved());
  assert.equal(emptyManifestResult.ok, false);
  for (const section of [
    "check_unit_test_files",
    "fixtures",
    "incidents",
    "rust_workspace",
    "rust_desktop",
    "vitest_root",
    "vitest_client_runtime",
  ]) {
    assert.ok(
      emptyManifestResult.errors.some(
        (error) =>
          error.section === section && error.code === "invalid-manifest",
      ),
      `expected invalid-manifest error for ${section}`,
    );
  }

  const badThresholds = validManifest();
  badThresholds.rust_workspace = { min_total: null, max_ignored: "4" };
  badThresholds.vitest_root = { min_total: -1, max_pending: undefined };
  const thresholdResult = evaluateInventory(badThresholds, validObserved());
  assert.equal(thresholdResult.ok, false);
  assert.ok(
    thresholdResult.errors.some(
      (error) =>
        error.section === "rust_workspace" && error.code === "invalid-manifest",
    ),
  );
  assert.ok(
    thresholdResult.errors.some(
      (error) =>
        error.section === "vitest_root" && error.code === "invalid-manifest",
    ),
  );

  const fastBadManifest = evaluateInventory(badThresholds, validObserved(), {
    fast: true,
  });
  assert.equal(fastBadManifest.ok, false);
  assert.ok(
    fastBadManifest.errors.some(
      (error) =>
        error.section === "rust_workspace" && error.code === "invalid-manifest",
    ),
  );
});
