#!/usr/bin/env node
/**
 * Self-test suite for the check library. It materializes declarative fixtures
 * in temporary directories, runs command checks and rule modules, compares the
 * exact finding multiset, enforces both fixture directions per active rule and
 * replays the recorded incident corpus.
 */

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const root = path.resolve(import.meta.dirname, "..");
const registryPath = path.join(root, "checks", "registry.json");
const fixturesDir = path.join(root, "checks", "fixtures");
const incidentsDir = path.join(root, "checks", "incidents");
const MAX_BUFFER = 64 * 1024 * 1024;

function utcToday() {
  return new Date().toISOString().slice(0, 10);
}

function isFrozen(check, today) {
  return typeof check.frozen_until === "string" && check.frozen_until >= today;
}

function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

function loadRegistry() {
  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(registryPath, "utf8"));
  } catch (error) {
    throw new Error(`cannot read ${registryPath}: ${messageOf(error)}`);
  }
  if (
    parsed === null ||
    typeof parsed !== "object" ||
    !Array.isArray(parsed.checks)
  ) {
    throw new Error('registry must be an object with a "checks" array');
  }
  const byId = new Map();
  for (const check of parsed.checks) {
    if (
      check !== null &&
      typeof check === "object" &&
      typeof check.id === "string" &&
      !byId.has(check.id)
    ) {
      byId.set(check.id, check);
    }
  }
  return { checks: parsed.checks, byId };
}

function listFixtureIds() {
  let entries;
  try {
    entries = fs.readdirSync(fixturesDir, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
}

function listIncidentDirectories() {
  let entries;
  try {
    entries = fs.readdirSync(incidentsDir, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
}

function validateFilesShape(files, problems) {
  if (files === null || typeof files !== "object" || Array.isArray(files)) {
    problems.push("files must be an object mapping relative paths to content");
    return;
  }
  for (const [relative, content] of Object.entries(files)) {
    if (typeof content !== "string") {
      problems.push(`files["${relative}"] must be a string`);
    }
  }
}

function validateStringArray(value, field, problems, allowEmpty = false) {
  if (
    !Array.isArray(value) ||
    (!allowEmpty && value.length === 0) ||
    value.some((item) => typeof item !== "string")
  ) {
    const shape = allowEmpty
      ? "an array of strings"
      : "a non-empty array of strings";
    problems.push(`${field} must be ${shape}`);
  }
}

export function validateCaseShape(entry) {
  const problems = [];
  if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
    return ["case must be a JSON object"];
  }
  if (typeof entry.name !== "string" || entry.name.trim().length === 0) {
    problems.push("name must be a non-empty string");
  }
  validateFilesShape(entry.files, problems);
  if (entry.changed !== undefined) {
    validateStringArray(entry.changed, "changed", problems, true);
  }
  if (entry.argv !== undefined) {
    validateStringArray(entry.argv, "argv", problems);
  }
  const expect = entry.expect;
  if (expect === null || typeof expect !== "object" || Array.isArray(expect)) {
    problems.push("expect must be an object");
    return problems;
  }
  if (expect.exit === undefined && expect.findings === undefined) {
    problems.push("expect must declare exit and/or findings");
  }
  if (expect.exit !== undefined && !Number.isInteger(expect.exit)) {
    problems.push("expect.exit must be an integer");
  }
  if (expect.findings !== undefined) {
    validateStringArray(expect.findings, "expect.findings", problems, true);
  }
  return problems;
}

export function validateIncidentShape(entry) {
  const problems = [];
  if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
    return ["case.json must be a JSON object"];
  }
  if (typeof entry.name !== "string" || entry.name.trim().length === 0) {
    problems.push("name must be a non-empty string");
  }
  if (typeof entry.check !== "string" || entry.check.trim().length === 0) {
    problems.push("check must be a non-empty check id");
  }
  validateFilesShape(entry.files, problems);
  if (entry.changed !== undefined) {
    validateStringArray(entry.changed, "changed", problems, true);
  }
  if (entry.argv !== undefined) {
    validateStringArray(entry.argv, "argv", problems);
  }
  const expect = entry.expect;
  if (expect === null || typeof expect !== "object" || Array.isArray(expect)) {
    problems.push("expect must be an object");
    return problems;
  }
  if (expect.exit === undefined && expect.findings === undefined) {
    problems.push("expect must declare exit and/or findings");
  }
  if (
    expect.exit !== undefined &&
    (!Number.isInteger(expect.exit) || expect.exit === 0)
  ) {
    problems.push("expect.exit must be a non-zero integer");
  }
  if (expect.findings !== undefined) {
    validateStringArray(expect.findings, "expect.findings", problems, false);
  }
  return problems;
}

function materialize(files, label) {
  const caseDir = fs.mkdtempSync(path.join(os.tmpdir(), "braid-suite-"));
  const base = path.resolve(caseDir);
  for (const [relative, content] of Object.entries(files)) {
    const target = path.resolve(base, relative);
    if (target !== base && !target.startsWith(`${base}${path.sep}`)) {
      throw new Error(
        `${label}: file path escapes the case directory: ${relative}`,
      );
    }
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
  }
  return caseDir;
}

function expandArgument(value, caseDir) {
  return value.replaceAll("{{root}}", root).replaceAll("{{case}}", caseDir);
}

function collectFindingCodes(result) {
  if (result === null || typeof result !== "object") return [];
  const findings = Array.isArray(result.findings) ? result.findings : [];
  return findings.map((finding) => {
    if (typeof finding === "string") return finding;
    if (
      finding !== null &&
      typeof finding === "object" &&
      typeof finding.code === "string"
    ) {
      return finding.code;
    }
    return "<unnamed-finding>";
  });
}

function runCommandCheck(command, caseDir) {
  const argv = command.map((arg) => expandArgument(String(arg), caseDir));
  const result = spawnSync(argv[0], argv.slice(1), {
    cwd: caseDir,
    encoding: "utf8",
    maxBuffer: MAX_BUFFER,
  });
  if (result.error) {
    return {
      exit: null,
      findings: [],
      error: `command failed to run: ${result.error.code ?? "error"}: ${result.error.message}`,
    };
  }
  if (result.status === null) {
    return {
      exit: null,
      findings: [],
      error: `command did not exit normally (${result.signal ?? "unknown"})`,
    };
  }
  return { exit: result.status, findings: [], error: null };
}

async function runRuleCheck(check, caseDir, changedFiles) {
  if (typeof check.module !== "string" || check.module.length === 0) {
    return {
      exit: null,
      findings: [],
      error: `rule ${check.id} has no module path`,
    };
  }
  try {
    const moduleUrl = pathToFileURL(path.resolve(root, check.module)).href;
    const loaded = await import(moduleUrl);
    const run = loaded.default ?? loaded.run ?? loaded.verify;
    if (typeof run !== "function") {
      return {
        exit: null,
        findings: [],
        error: `rule module ${check.module} exports no callable function`,
      };
    }
    const result = await run({ root: caseDir, changedFiles });
    const passed =
      result === true ||
      (result !== null && typeof result === "object" && result.ok === true);
    return {
      exit: passed ? 0 : 1,
      findings: collectFindingCodes(result),
      error: null,
    };
  } catch (error) {
    return {
      exit: null,
      findings: [],
      error: `rule threw: ${messageOf(error)}`,
    };
  }
}

async function executeCheck(check, spec, caseDir) {
  if (check.kind === "command") {
    const command = spec.argv ?? check.command;
    if (!Array.isArray(command) || command.length === 0) {
      return {
        exit: null,
        findings: [],
        error: `check ${check.id} has no command to run`,
      };
    }
    return runCommandCheck(command, caseDir);
  }
  if (check.kind === "rule") {
    return runRuleCheck(check, caseDir, spec.changed ?? null);
  }
  return {
    exit: null,
    findings: [],
    error: `check ${check.id} has unsupported kind ${String(check.kind)}`,
  };
}

function compareExpectation(expect, actual) {
  const problems = [];
  if (actual.error !== null) problems.push(actual.error);
  if (expect.exit !== undefined && actual.exit !== expect.exit) {
    problems.push(
      `exit ${actual.exit === null ? "unavailable" : actual.exit} != expected ${expect.exit}`,
    );
  }
  if (expect.findings !== undefined) {
    const expected = [...expect.findings].sort();
    const actualCodes = [...actual.findings].sort();
    const same =
      expected.length === actualCodes.length &&
      expected.every((code, index) => code === actualCodes[index]);
    if (!same) {
      problems.push(
        `findings [${actualCodes.join(", ")}] != expected [${expected.join(", ")}]`,
      );
    }
  }
  return problems;
}

function missingFindingCodes(expected, actual) {
  const counts = new Map();
  for (const code of actual) {
    counts.set(code, (counts.get(code) ?? 0) + 1);
  }
  const missing = [];
  for (const code of expected) {
    const remaining = counts.get(code) ?? 0;
    if (remaining <= 0) missing.push(code);
    else counts.set(code, remaining - 1);
  }
  return missing;
}

function directionProblems(checkId, cases) {
  const problems = [];
  const withFindings = cases.filter(
    (entry) =>
      Array.isArray(entry.expect?.findings) && entry.expect.findings.length > 0,
  );
  const withClean = cases.filter(
    (entry) =>
      Array.isArray(entry.expect?.findings) &&
      entry.expect.findings.length === 0,
  );
  if (withFindings.length === 0) {
    problems.push(`${checkId}: no case expects findings`);
  }
  if (withClean.length === 0) {
    problems.push(`${checkId}: no case expects an empty finding set`);
  }
  return problems;
}

async function runCase(check, entry) {
  const label = `${check.id} / ${entry.name}`;
  let caseDir = null;
  try {
    caseDir = materialize(entry.files, label);
    const actual = await executeCheck(check, entry, caseDir);
    return compareExpectation(entry.expect, actual);
  } catch (error) {
    return [messageOf(error)];
  } finally {
    if (caseDir !== null) {
      fs.rmSync(caseDir, { recursive: true, force: true });
    }
  }
}

async function runIncident(check, incident) {
  let caseDir = null;
  try {
    caseDir = materialize(incident.files, `incident ${incident.name}`);
    const actual = await executeCheck(check, incident, caseDir);
    if (actual.error !== null) return [actual.error];
    const problems = [];
    if (
      incident.expect.exit !== undefined &&
      actual.exit !== incident.expect.exit
    ) {
      problems.push(
        `exit ${actual.exit === null ? "unavailable" : actual.exit} != expected ${incident.expect.exit}`,
      );
    }
    if (incident.expect.findings !== undefined) {
      const missing = missingFindingCodes(
        incident.expect.findings,
        actual.findings,
      );
      if (missing.length > 0) {
        problems.push(`missing finding(s) ${missing.join(", ")}`);
      }
    }
    return problems;
  } catch (error) {
    return [messageOf(error)];
  } finally {
    if (caseDir !== null) {
      fs.rmSync(caseDir, { recursive: true, force: true });
    }
  }
}

export async function runSuite() {
  const { checks, byId } = loadRegistry();
  const today = utcToday();
  const failures = [];
  const counts = {
    passed: 0,
    failed: 0,
    frozen: 0,
    incidentsPassed: 0,
    incidents: 0,
  };

  const fixtureIds = listFixtureIds();
  for (const fixtureId of fixtureIds) {
    if (!byId.has(fixtureId)) {
      failures.push(
        `unknown check "${fixtureId}": checks/fixtures/${fixtureId} has no registered check`,
      );
    }
  }

  for (const check of checks) {
    if (
      check === null ||
      typeof check !== "object" ||
      typeof check.id !== "string"
    ) {
      continue;
    }
    const casesPath = path.join(fixturesDir, check.id, "cases.json");
    const hasCases = fs.existsSync(casesPath);

    if (isFrozen(check, today)) {
      console.log(`FROZEN ${check.id} (frozen until ${check.frozen_until})`);
      counts.frozen += 1;
      continue;
    }
    if (!hasCases) {
      if (check.kind === "rule") {
        failures.push(`${check.id}: rule check has no cases file`);
      }
      continue;
    }

    let parsed;
    try {
      parsed = JSON.parse(fs.readFileSync(casesPath, "utf8"));
    } catch (error) {
      failures.push(`${check.id}: cannot read cases.json: ${messageOf(error)}`);
      continue;
    }
    if (
      parsed === null ||
      typeof parsed !== "object" ||
      !Array.isArray(parsed.cases)
    ) {
      failures.push(
        `${check.id}: cases.json must be an object with a cases array`,
      );
      continue;
    }

    const validCases = [];
    for (const [index, entry] of parsed.cases.entries()) {
      const label =
        entry !== null &&
        typeof entry === "object" &&
        typeof entry.name === "string"
          ? entry.name
          : `case ${index + 1}`;
      const problems = validateCaseShape(entry);
      if (problems.length > 0) {
        counts.failed += 1;
        failures.push(`${check.id} / ${label}: ${problems.join("; ")}`);
        continue;
      }
      validCases.push(entry);
    }

    if (check.kind === "rule") {
      failures.push(...directionProblems(check.id, validCases));
    }

    for (const entry of validCases) {
      const problems = await runCase(check, entry);
      if (problems.length > 0) {
        counts.failed += 1;
        failures.push(`${check.id} / ${entry.name}: ${problems.join("; ")}`);
      } else {
        counts.passed += 1;
        console.log(`PASS   ${check.id} / ${entry.name}`);
      }
    }
  }

  for (const directory of listIncidentDirectories()) {
    const casePath = path.join(incidentsDir, directory, "case.json");
    if (!fs.existsSync(casePath)) {
      failures.push(`incident ${directory}: missing case.json`);
      continue;
    }
    let incident;
    try {
      incident = JSON.parse(fs.readFileSync(casePath, "utf8"));
    } catch (error) {
      failures.push(`incident ${directory}: invalid JSON: ${messageOf(error)}`);
      continue;
    }
    const problems = validateIncidentShape(incident);
    if (problems.length > 0) {
      failures.push(`incident ${directory}: ${problems.join("; ")}`);
      continue;
    }
    const check = byId.get(incident.check);
    if (check === undefined) {
      failures.push(`incident ${directory}: unknown check "${incident.check}"`);
      continue;
    }
    if (isFrozen(check, today)) {
      console.log(`FROZEN ${check.id} (incident ${incident.name})`);
      counts.frozen += 1;
      continue;
    }

    counts.incidents += 1;
    const incidentProblems = await runIncident(check, incident);
    if (incidentProblems.length > 0) {
      counts.failed += 1;
      failures.push(
        `${check.id} / incident ${incident.name}: ${incidentProblems.join("; ")}`,
      );
    } else {
      counts.incidentsPassed += 1;
      console.log(`PASS   ${check.id} / incident ${incident.name}`);
    }
  }

  const summary =
    `${counts.passed} case(s) passed, ${counts.failed} failed, ` +
    `${counts.frozen} frozen, ${counts.incidentsPassed}/${counts.incidents} incident(s) matched`;

  console.log("");
  if (failures.length > 0) {
    console.log(`check-suite: FAILED (${failures.length} problem(s))`);
    for (const failure of failures) console.log(`  ${failure}`);
    console.log(`check-suite: ${summary}`);
    return 1;
  }
  console.log(`check-suite: OK (${summary})`);
  return 0;
}

if (
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === import.meta.filename
) {
  try {
    process.exitCode = await runSuite();
  } catch (error) {
    console.error(`check-suite: ${messageOf(error)}`);
    process.exitCode = 1;
  }
}
