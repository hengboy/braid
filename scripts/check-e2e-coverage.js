// Static coverage gate for the browser E2E suites.
//
// The manifest is the only hand-written statement of which feature directory a
// suite covers. Everything else is derived from the registry and the suite
// sources, so a new feature directory, a renamed suite or a mistyped step id
// fails here long before a browser is launched.

import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

import { suites } from "./e2e/registry.js";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..");
const FEATURES_DIR = path.join(REPO_ROOT, "src", "features");
const MANIFEST_PATH = path.join(HERE, "e2e", "coverage-manifest.json");
const SUITES_DIR = path.join(HERE, "e2e", "suites");

const SUITE_ID = /^S\d{2}$/;
const CASE_ID = /^S\d{2}-C\d{2}$/;
const STEP_ID = /^S\d{2}-C\d{2}-S\d{2}$/;
// Only plain string literals; template literals are ignored on purpose because
// a computed step id cannot be checked without running the suite.
const STEP_LITERAL = /ctx\.step\(\s*(["'])([^"'\\]*)\1/g;

const problems = [];

function fail(message) {
  problems.push(message);
}

/** Every immediate child directory of src/features, as manifest keys. */
function featureDirectories() {
  return readdirSync(FEATURES_DIR, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => `src/features/${entry.name}`)
    .sort();
}

function readManifest() {
  const manifest = JSON.parse(readFileSync(MANIFEST_PATH, "utf8"));
  if (manifest.version !== 1) {
    fail(`MANIFEST version must be 1, received ${manifest.version}`);
  }
  for (const key of ["suites", "cases", "screenshots"]) {
    const value = manifest.minimums?.[key];
    if (typeof value !== "number" || !Number.isInteger(value) || value < 0) {
      fail(`MANIFEST minimums.${key} must be a non-negative integer`);
    }
  }
  if (!manifest.features || typeof manifest.features !== "object") {
    fail("MANIFEST features must be an object");
    return { manifest: { version: 1, minimums: {}, features: {} }, ok: false };
  }
  return { manifest, ok: true };
}

/** Checks the feature mapping against the directories that exist on disk. */
function checkFeatures(manifest) {
  const onDisk = featureDirectories();
  const mapped = Object.keys(manifest.features);
  const onDiskSet = new Set(onDisk);
  const mappedSet = new Set(mapped);
  for (const feature of onDisk) {
    if (!mappedSet.has(feature)) fail(`MISSING ${feature}`);
  }
  for (const feature of mapped) {
    if (!onDiskSet.has(feature)) fail(`UNKNOWN ${feature}`);
  }
  const registryIds = new Set(suites.map((suite) => suite.id));
  const coveredSuites = new Set();
  for (const [feature, ids] of Object.entries(manifest.features)) {
    if (!Array.isArray(ids) || ids.length === 0) {
      fail(`EMPTY ${feature} must map to at least one suite id`);
      continue;
    }
    for (const id of ids) {
      if (!registryIds.has(id))
        fail(`UNKNOWN suite ${id} mapped under ${feature}`);
      else coveredSuites.add(id);
    }
  }
  for (const id of registryIds) {
    if (!coveredSuites.has(id)) fail(`UNMAPPED ${id} appears in no feature`);
  }
  return {
    total: onDisk.length,
    mapped: onDisk.filter((f) => mappedSet.has(f)).length,
  };
}

/** Checks the Electron E2E suite files and their minimum check floor. */
function checkDesktopSuites(manifest) {
  const desktopDir = path.join(REPO_ROOT, "desktop", "e2e");
  const declared = manifest.desktop;
  if (!declared || typeof declared !== "object") {
    fail("MANIFEST desktop must declare the Electron E2E suite floor");
    return;
  }
  const listed = Array.isArray(declared.suites) ? declared.suites : [];
  if (listed.length === 0) {
    fail("MANIFEST desktop.suites must list Electron suites");
  }
  for (const suite of listed) {
    const file = path.join(desktopDir, `${suite}.spec.mjs`);
    if (!readFileSync(file, "utf8").includes("export async function run")) {
      fail(`DESKTOP suite ${suite} has no run export at ${file}`);
    }
  }
  const runner = readFileSync(path.join(desktopDir, "runner.mjs"), "utf8");
  for (const suite of listed) {
    if (!new RegExp(`\\b${suite}\\s*:`).test(runner)) {
      fail(
        `DESKTOP suite ${suite} is not registered in desktop/e2e/runner.mjs`,
      );
    }
  }
  const minimum = declared.minimums?.suites;
  if (typeof minimum !== "number" || listed.length < minimum) {
    fail(
      `MINIMUM desktop suites is ${listed.length}, below the manifest floor ${minimum}`,
    );
  }
}

/** Checks suite ordering, uniqueness and case id grammar. */
function checkSuites() {
  const seenSuites = new Set();
  const seenCases = new Set();
  let caseCount = 0;
  suites.forEach((suite, index) => {
    if (!SUITE_ID.test(suite.id ?? "")) {
      fail(`BAD suite id ${suite.id}`);
      return;
    }
    if (seenSuites.has(suite.id)) fail(`DUPLICATE suite id ${suite.id}`);
    seenSuites.add(suite.id);
    const expectedSuite = `S${String(index + 1).padStart(2, "0")}`;
    if (suite.id !== expectedSuite) {
      fail(
        `ORDER suite ${index + 1} is ${suite.id}, expected ${expectedSuite}`,
      );
    }
    const cases = Array.isArray(suite.cases) ? suite.cases : [];
    if (cases.length === 0) fail(`NO-CASES suite ${suite.id} declares no case`);
    cases.forEach((testCase, caseIndex) => {
      caseCount += 1;
      const id = testCase.id ?? "";
      if (!CASE_ID.test(id)) {
        fail(`BAD case id ${id} in suite ${suite.id}`);
        return;
      }
      if (!id.startsWith(`${suite.id}-`)) {
        fail(`FOREIGN case ${id} declared inside suite ${suite.id}`);
      }
      if (seenCases.has(id)) fail(`DUPLICATE case id ${id}`);
      seenCases.add(id);
      const expectedCase = `${suite.id}-C${String(caseIndex + 1).padStart(2, "0")}`;
      if (id !== expectedCase) {
        fail(
          `ORDER case ${caseIndex + 1} of ${suite.id} is ${id}, expected ${expectedCase}`,
        );
      }
    });
  });
  return caseCount;
}

/** Finds the source file that declares `suiteId`. */
function suiteSource(suiteId, fileNames) {
  const matches = fileNames.filter((name) =>
    name.startsWith(`${suiteId.toLowerCase()}-`),
  );
  if (matches.length !== 1) {
    fail(
      `SOURCE suite ${suiteId} matches ${matches.length} files in scripts/e2e/suites`,
    );
    return null;
  }
  return path.join(SUITES_DIR, matches[0]);
}

/**
 * Collects `ctx.step("S01-C01-S01")` literals per suite source. Steps are
 * created at runtime, so the sources are the only static witness of their ids.
 */
function checkSteps() {
  const fileNames = readdirSync(SUITES_DIR).filter((name) =>
    name.endsWith(".js"),
  );
  const seenSteps = new Set();
  const suiteIds = new Set(suites.map((suite) => suite.id));
  let stepCount = 0;
  for (const suite of suites) {
    const file = suiteSource(suite.id, fileNames);
    if (!file) continue;
    const declarations = new Set(
      (suite.cases ?? []).map((testCase) => testCase.id),
    );
    const source = readFileSync(file, "utf8");
    for (const match of source.matchAll(STEP_LITERAL)) {
      const id = match[2];
      stepCount += 1;
      if (!STEP_ID.test(id)) {
        fail(`BAD step id "${id}" in ${path.basename(file)}`);
        continue;
      }
      const suiteOf = id.split("-")[0];
      const caseOf = id.split("-").slice(0, 2).join("-");
      if (!suiteIds.has(suiteOf) || suiteOf !== suite.id) {
        fail(`FOREIGN step ${id} declared inside suite ${suite.id}`);
      }
      if (!declarations.has(caseOf)) {
        fail(`ORPHAN step ${id} matches no declared case`);
      }
      if (seenSteps.has(id)) fail(`DUPLICATE step id ${id}`);
      seenSteps.add(id);
    }
  }
  return stepCount;
}

/** Enforces the manifest floors so removing coverage is always a visible edit. */
function checkMinimums(minimums, totals) {
  for (const [key, actual] of [
    ["suites", totals.suites],
    ["cases", totals.cases],
    ["screenshots", totals.steps],
  ]) {
    const minimum = minimums[key];
    if (typeof minimum !== "number" || actual < minimum) {
      fail(`MINIMUM ${key} is ${actual}, below the manifest floor ${minimum}`);
    }
  }
}

const { manifest, ok } = readManifest();
const features = ok ? checkFeatures(manifest) : { total: 0, mapped: 0 };
const caseCount = checkSuites();
checkDesktopSuites(manifest);
const stepCount = checkSteps();
checkMinimums(manifest.minimums ?? {}, {
  suites: suites.length,
  cases: caseCount,
  steps: stepCount,
});

if (problems.length > 0) {
  console.error(`E2E coverage check failed (${problems.length} problems):`);
  for (const problem of problems) console.error(`  ${problem}`);
}
console.log(`features mapped ${features.mapped}/${features.total}`);
console.log(
  `suites ${suites.length}, cases ${caseCount}, steps ${stepCount}, problems ${problems.length}`,
);
process.exit(problems.length === 0 ? 0 : 1);
