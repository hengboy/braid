#!/usr/bin/env node
/**
 * Deterministic verification entry for the repository.
 *
 * The project root is the parent of the directory that holds this script.
 * Every check comes from `checks/registry.json`; this file only sequences
 * checks, validates the registry, computes diff scope and bounds output.
 */
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import {
  changedFilesEnv,
  mergeChangedFiles,
  parseChangedFiles,
} from "./lib/changed.js";
import { formatCommand, tailLines } from "./lib/output.js";

const scriptDir = import.meta.dirname;
const root = path.resolve(scriptDir, "..");
const registryPath = path.join(root, "checks", "registry.json");
const DEFAULT_TAIL = 80;
const COMMAND = "command";
const RULE = "rule";

class UsageError extends Error {}
class RegistryError extends Error {}
class DiffError extends Error {}

function requireValue(argv, index, flag) {
  const value = argv[index];
  if (value === undefined || value.startsWith("--")) {
    throw new UsageError(`${flag} requires a value`);
  }
  return value;
}

function parseOnly(value) {
  const ids = value
    .split(",")
    .map((id) => id.trim())
    .filter((id) => id.length > 0);
  if (ids.length === 0)
    throw new UsageError("--only requires at least one check id");
  return ids;
}

function parseTail(value) {
  if (!/^[1-9][0-9]*$/.test(value)) {
    throw new UsageError("--tail requires a positive integer line count");
  }
  return Number.parseInt(value, 10);
}

function parseArgs(argv) {
  const options = {
    fast: false,
    diff: false,
    json: false,
    keepGoing: false,
    list: false,
    only: null,
    diffBase: null,
    tail: DEFAULT_TAIL,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    switch (arg) {
      case "--fast":
        options.fast = true;
        break;
      case "--diff":
        options.diff = true;
        break;
      case "--json":
        options.json = true;
        break;
      case "--keep-going":
        options.keepGoing = true;
        break;
      case "--list":
        options.list = true;
        break;
      case "--only":
        options.only = parseOnly(requireValue(argv, ++i, "--only"));
        break;
      case "--diff-base":
        options.diffBase = requireValue(argv, ++i, "--diff-base");
        break;
      case "--tail":
        options.tail = parseTail(requireValue(argv, ++i, "--tail"));
        break;
      default:
        throw new UsageError(`unknown argument: ${arg}`);
    }
  }

  if (options.diffBase !== null) options.diff = true;
  return options;
}

function isIsoDate(value) {
  if (!/^[0-9]{4}-[0-9]{2}-[0-9]{2}$/.test(value)) return false;
  const parsed = new Date(`${value}T00:00:00Z`);
  return (
    !Number.isNaN(parsed.getTime()) &&
    parsed.toISOString().slice(0, 10) === value
  );
}

const RECURSIVE_SCRIPT = /(^|[\s/])scripts\/verify\.js(\s|$)/;
const RECURSIVE_PNPM =
  /\b(?:pnpm|npm|yarn)\b[^\n]*\bverify(?::(?:fast|diff))?\b/;

function isRecursiveCommand(command) {
  const joined = command.join(" ");
  if (RECURSIVE_SCRIPT.test(joined)) return true;
  if (RECURSIVE_PNPM.test(joined)) return true;
  const [binary, ...args] = command;
  if (binary === "pnpm" || binary === "npm" || binary === "yarn") {
    for (const arg of args) {
      if (arg === "verify" || arg === "verify:fast" || arg === "verify:diff")
        return true;
    }
  }
  return false;
}

function validateRegistry(registry) {
  if (
    registry === null ||
    typeof registry !== "object" ||
    Array.isArray(registry)
  ) {
    throw new RegistryError("registry must be a JSON object");
  }
  if (!Array.isArray(registry.checks)) {
    throw new RegistryError('registry must contain a "checks" array');
  }
  if (registry.checks.length === 0) {
    throw new RegistryError("registry must register at least one check");
  }

  const ids = new Set();
  for (const check of registry.checks) {
    if (check === null || typeof check !== "object" || Array.isArray(check)) {
      throw new RegistryError("every check must be a JSON object");
    }
    if (typeof check.id !== "string" || check.id.length === 0) {
      throw new RegistryError("every check needs a non-empty string id");
    }
    if (ids.has(check.id))
      throw new RegistryError(`duplicate check id: ${check.id}`);
    ids.add(check.id);

    if (check.kind !== COMMAND && check.kind !== RULE) {
      throw new RegistryError(
        `check ${check.id}: kind must be "command" or "rule"`,
      );
    }
    if (check.tier !== "fast" && check.tier !== "full") {
      throw new RegistryError(
        `check ${check.id}: tier must be "fast" or "full"`,
      );
    }

    for (const field of ["review_by", "frozen_until"]) {
      if (check[field] !== undefined && !isIsoDate(check[field])) {
        throw new RegistryError(
          `check ${check.id}: ${field} must be a YYYY-MM-DD date`,
        );
      }
    }
    if (check.diff !== undefined && typeof check.diff !== "boolean") {
      throw new RegistryError(`check ${check.id}: diff must be a boolean`);
    }
    if (
      check.max_blind_spots !== undefined &&
      (!Number.isInteger(check.max_blind_spots) || check.max_blind_spots < 0)
    ) {
      throw new RegistryError(
        `check ${check.id}: max_blind_spots must be a non-negative integer`,
      );
    }

    if (check.kind === COMMAND) {
      if (
        !Array.isArray(check.command) ||
        check.command.length === 0 ||
        check.command.some(
          (part) => typeof part !== "string" || part.length === 0,
        )
      ) {
        throw new RegistryError(
          `check ${check.id}: command must be a non-empty string array`,
        );
      }
      if (isRecursiveCommand(check.command)) {
        throw new RegistryError(
          `check ${check.id}: command must not re-enter the verification entry`,
        );
      }
    } else {
      if (typeof check.module !== "string" || check.module.length === 0) {
        throw new RegistryError(
          `check ${check.id}: rule checks need a module path`,
        );
      }
      if (isRecursiveCommand([check.module])) {
        throw new RegistryError(
          `check ${check.id}: rule module must not re-enter the verification entry`,
        );
      }
    }
  }
}

function loadRegistry() {
  let raw;
  try {
    raw = fs.readFileSync(registryPath, "utf8");
  } catch (error) {
    throw new RegistryError(`cannot read ${registryPath}: ${error.message}`);
  }

  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch (error) {
    throw new RegistryError(`registry is not valid JSON: ${error.message}`);
  }

  validateRegistry(parsed);
  return parsed.checks;
}

function selectChecks(checks, options) {
  const requested = options.only === null ? null : new Set(options.only);
  if (requested !== null) {
    const known = new Set(checks.map((check) => check.id));
    for (const id of requested) {
      if (!known.has(id)) throw new UsageError(`unknown check id: ${id}`);
    }
  }

  return checks.filter((check) => {
    if (options.fast && check.tier !== "fast") return false;
    if (requested !== null && !requested.has(check.id)) return false;
    return true;
  });
}

function todayUtc() {
  return new Date().toISOString().slice(0, 10);
}

function isFrozen(check, today) {
  return typeof check.frozen_until === "string" && check.frozen_until >= today;
}

function runGit(args) {
  const result = spawnSync("git", ["-c", "core.quotepath=false", ...args], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.error) {
    const reason =
      result.error.code === "ENOENT"
        ? "git executable not found"
        : result.error.message;
    throw new DiffError(`git ${args.join(" ")} failed: ${reason}`);
  }
  if (result.status !== 0) {
    const detail = (result.stderr ?? "").trim();
    throw new DiffError(
      `git ${args.join(" ")} exited ${result.status}${detail ? `: ${detail}` : ""}`,
    );
  }
  return result.stdout ?? "";
}

function readChangedFiles(options) {
  const base = options.diffBase ?? "HEAD";
  const tracked = parseChangedFiles(runGit(["diff", "--name-only", base]));
  const untracked = parseChangedFiles(
    runGit(["ls-files", "--others", "--exclude-standard"]),
  );
  return mergeChangedFiles(tracked, untracked);
}

function executeCommand(check, context) {
  const env = { ...process.env };
  if (check.diff === true && context.envValue !== null) {
    env.BRAID_VERIFY_CHANGED_FILES = context.envValue;
  } else {
    delete env.BRAID_VERIFY_CHANGED_FILES;
  }

  const [file, ...args] = check.command;
  const result = spawnSync(file, args, {
    cwd: root,
    encoding: "utf8",
    env,
    maxBuffer: 64 * 1024 * 1024,
  });

  const stdout = result.stdout ?? "";
  const stderr = result.stderr ?? "";
  let output = stdout + stderr;

  if (result.error) {
    const detail = `${result.error.code ?? "error"}: ${result.error.message}`;
    output =
      output.length > 0 && !output.endsWith("\n")
        ? `${output}\n${detail}`
        : `${output}${detail}`;
    return { ok: false, exitCode: null, command: check.command, output };
  }

  return {
    ok: result.status === 0,
    exitCode: result.status,
    command: check.command,
    output,
  };
}

function formatDiagnostic(item) {
  return typeof item === "string" ? item : JSON.stringify(item);
}

async function executeRule(check, context) {
  const label = [check.module];
  try {
    const moduleUrl = pathToFileURL(path.resolve(root, check.module)).href;
    const loaded = await import(moduleUrl);
    const run = loaded.default ?? loaded.run ?? loaded.verify;
    if (typeof run !== "function") {
      return {
        ok: false,
        exitCode: null,
        command: label,
        output: `rule module ${check.module} exports no callable function`,
        blindSpots: [],
      };
    }

    const result = await run({
      root,
      changedFiles: check.diff === true ? context.changedFiles : null,
    });
    const blindSpots =
      result !== null &&
      typeof result === "object" &&
      Array.isArray(result.blindSpots)
        ? result.blindSpots
        : [];
    const passed =
      result === true ||
      (result !== null && typeof result === "object" && result.ok === true);
    const exceededBlindSpots =
      check.max_blind_spots !== undefined &&
      blindSpots.length > check.max_blind_spots;

    if (passed && !exceededBlindSpots) {
      return {
        ok: true,
        exitCode: 0,
        command: label,
        output: "",
        blindSpots,
      };
    }

    const outputParts = [];
    if (!passed) {
      const findings =
        result !== null &&
        typeof result === "object" &&
        Array.isArray(result.findings)
          ? result.findings
          : [];
      const message =
        result !== null &&
        typeof result === "object" &&
        typeof result.message === "string"
          ? result.message
          : "";
      const ruleOutput =
        findings.length > 0
          ? findings.map(formatDiagnostic).join("\n")
          : message;
      if (ruleOutput.length > 0) outputParts.push(ruleOutput);
    }

    if (exceededBlindSpots) {
      outputParts.push(
        `blind spots exceeded limit (${blindSpots.length} > ${check.max_blind_spots})`,
        ...blindSpots.map(formatDiagnostic),
      );
    }

    return {
      ok: false,
      exitCode: 1,
      command: label,
      output: outputParts.join("\n"),
      blindSpots,
    };
  } catch (error) {
    return {
      ok: false,
      exitCode: 1,
      command: label,
      output: `rule threw: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`,
      blindSpots: [],
    };
  }
}

function executeCheck(check, context) {
  return check.kind === COMMAND
    ? executeCommand(check, context)
    : executeRule(check, context);
}

function reportFailure(check, outcome, durationMs, tail) {
  const exit = outcome.exitCode === null ? "" : `, exit ${outcome.exitCode}`;
  console.log(`FAIL   ${check.id} (${durationMs}ms${exit})`);
  // Cap the captured command output to at most `tail` trailing lines.
  const outputBudget = tail;
  console.log(`  $ ${formatCommand(outcome.command)}`);
  const lines = tailLines(outcome.output, outputBudget);
  if (lines.length === 0) {
    console.log("  (no output)");
    return;
  }
  console.log(`  output (last ${outputBudget} lines):`);
  for (const line of lines) console.log(`    ${line}`);
}

function printList(checks) {
  const today = todayUtc();
  for (const check of checks) {
    const state = isFrozen(check, today)
      ? `frozen until ${check.frozen_until}`
      : "active";
    console.log(`${check.id}\t${check.tier}\t${check.kind}\t${state}`);
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const checks = loadRegistry();

  if (options.list) {
    printList(checks);
    return 0;
  }

  const selected = selectChecks(checks, options);
  let changedFiles = null;
  let envValue = null;
  if (options.diff) {
    changedFiles = readChangedFiles(options);
    envValue = changedFilesEnv(changedFiles);
  }

  const today = todayUtc();
  const results = [];
  let failedCount = 0;

  if (!options.json) {
    const scope = options.fast ? " (fast tier)" : "";
    const diff = options.diff
      ? ` (diff base ${options.diffBase ?? "HEAD"})`
      : "";
    console.log(`verify: ${selected.length} check(s)${scope}${diff}`);
  }

  for (const check of selected) {
    if (isFrozen(check, today)) {
      results.push({
        id: check.id,
        status: "frozen",
        durationMs: 0,
        exitCode: null,
        blindSpots: 0,
      });
      if (!options.json)
        console.log(`FROZEN ${check.id} (frozen until ${check.frozen_until})`);
      continue;
    }

    const started = Date.now();
    const outcome = await executeCheck(check, { changedFiles, envValue });
    const durationMs = Date.now() - started;
    const blindSpotCount = Array.isArray(outcome.blindSpots)
      ? outcome.blindSpots.length
      : 0;
    results.push({
      id: check.id,
      status: outcome.ok ? "passed" : "failed",
      durationMs,
      exitCode: outcome.exitCode ?? null,
      blindSpots: blindSpotCount,
    });

    if (!options.json) {
      if (outcome.ok) {
        console.log(`PASS   ${check.id} (${durationMs}ms)`);
      } else {
        reportFailure(check, outcome, durationMs, options.tail);
      }
      if (blindSpotCount > 0) {
        console.log(`WARN   ${check.id}: ${blindSpotCount} blind spot(s)`);
      }
    }

    if (!outcome.ok) {
      failedCount += 1;
      if (!options.keepGoing) break;
    }
  }

  if (options.json) {
    const report = { ok: failedCount === 0, checks: results };
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  } else {
    const passed = results.filter(
      (record) => record.status === "passed",
    ).length;
    const frozen = results.filter(
      (record) => record.status === "frozen",
    ).length;
    console.log("");
    console.log(
      `Summary: ${passed} passed, ${failedCount} failed, ${frozen} frozen, ` +
        `${results.length} executed of ${selected.length} selected`,
    );
  }

  return failedCount === 0 ? 0 : 1;
}

try {
  process.exitCode = await main();
} catch (error) {
  if (error instanceof UsageError) {
    console.error(`verify: ${error.message}`);
  } else if (error instanceof RegistryError) {
    console.error(`verify: invalid registry: ${error.message}`);
  } else if (error instanceof DiffError) {
    console.error(`verify: diff input unavailable: ${error.message}`);
  } else {
    console.error(
      `verify: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`,
    );
  }
  process.exitCode = 2;
}
