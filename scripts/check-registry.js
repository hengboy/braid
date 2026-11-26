#!/usr/bin/env node
/**
 * Validates the declarative check registry: required metadata, unique
 * identifiers, UTC review and freeze dates, recursive commands, fixture
 * ownership and the single continuous-integration gate step.
 */

import fs from "node:fs";
import path from "node:path";

const REQUIRED_FIELDS = [
  "id",
  "kind",
  "tier",
  "covers",
  "blind",
  "owner",
  "invariant",
  "review_by",
];

const RECURSIVE_SCRIPT = /(^|[\s/])scripts\/verify\.js(\s|$)/;
const RECURSIVE_PNPM =
  /\b(?:pnpm|npm|yarn)\b[^\n]*\bverify(?::(?:fast|diff))?\b/;

const GATE_COMMAND = /^pnpm\s+verify$/;
const DIRECT_GATE_COMMANDS = [
  /\bcargo\s+(test|clippy|fmt)\b/,
  /\bpnpm\s+(test|build|typecheck|lint)\b/,
  /\bbiome\b/,
  /\bscripts\/verify[.-][^\s]*/,
  /\bnode\s+--test\b/,
  /\bpnpm\s+verify:(?:fast|diff)\b/,
];

class UsageError extends Error {}

function utcToday() {
  return new Date().toISOString().slice(0, 10);
}

function isIsoDate(value) {
  if (typeof value !== "string" || !/^[0-9]{4}-[0-9]{2}-[0-9]{2}$/.test(value))
    return false;
  const parsed = new Date(`${value}T00:00:00Z`);
  return (
    !Number.isNaN(parsed.getTime()) &&
    parsed.toISOString().slice(0, 10) === value
  );
}

function isRecursive(parts) {
  const joined = parts.join(" ");
  if (RECURSIVE_SCRIPT.test(joined)) return true;
  if (RECURSIVE_PNPM.test(joined)) return true;
  const [binary, ...args] = parts;
  if (binary === "pnpm" || binary === "npm" || binary === "yarn") {
    return args.some(
      (arg) =>
        arg === "verify" || arg === "verify:fast" || arg === "verify:diff",
    );
  }
  return false;
}

function stripInlineComment(value) {
  return value.replace(/\s+#.*$/, "").trim();
}

/**
 * Collect every `run:` value in a workflow file, expanding block scalars so a
 * multi-line shell step is inspected as one command.
 */
function extractRunCommands(text) {
  const lines = String(text).split("\n");
  const commands = [];
  for (let index = 0; index < lines.length; index += 1) {
    const match = /^(\s*)(?:-\s+)?run:\s*(.*)$/.exec(lines[index]);
    if (match === null) continue;
    const indent = match[1].length;
    const value = stripInlineComment(match[2]);
    if (!/^[|>]/.test(value)) {
      commands.push(value);
      continue;
    }
    const block = [];
    let next = index + 1;
    for (; next < lines.length; next += 1) {
      const line = lines[next];
      if (line.trim() === "") {
        block.push("");
        continue;
      }
      const lineIndent = line.length - line.trimStart().length;
      if (lineIndent <= indent) break;
      block.push(line.trim());
    }
    commands.push(block.join("\n").trim());
    index = next - 1;
  }
  return commands;
}

/**
 * Compare the registry, fixture ownership and CI text against the declared
 * metadata contract. Pure: reads nothing and reports one record per problem.
 *
 * @param {{ registry: unknown, today?: string, fixtureIds?: string[], ciText?: string | null }} input
 * @returns {{ ok: boolean, errors: Array<{ id: string, field: string, message: string }> }}
 */
export function validateRegistry({
  registry,
  today = utcToday(),
  fixtureIds = [],
  ciText = null,
} = {}) {
  const errors = [];
  const add = (id, field, message) => {
    errors.push({ id, field, message });
  };

  if (
    registry === null ||
    typeof registry !== "object" ||
    Array.isArray(registry)
  ) {
    add("registry", "checks", "registry must be a JSON object");
    return { ok: false, errors };
  }
  if (!Array.isArray(registry.checks)) {
    add("registry", "checks", 'registry must contain a "checks" array');
    return { ok: false, errors };
  }
  if (registry.checks.length === 0) {
    add("registry", "checks", "registry must register at least one check");
  }

  const seen = new Set();
  const registered = new Set();
  const ruleIds = [];

  for (const check of registry.checks) {
    if (check === null || typeof check !== "object" || Array.isArray(check)) {
      add("registry", "checks", "every check must be a JSON object");
      continue;
    }
    if (typeof check.id !== "string" || check.id.trim().length === 0) {
      add("registry", "id", "every check needs a non-empty string id");
      continue;
    }
    const id = check.id;
    if (seen.has(id)) {
      add(id, "id", `duplicate check id "${id}"`);
      continue;
    }
    seen.add(id);
    registered.add(id);

    for (const field of REQUIRED_FIELDS) {
      if (field === "id") continue;
      const value = check[field];
      if (typeof value !== "string" || value.trim().length === 0) {
        add(id, field, `${field} must be a non-empty string`);
      }
    }

    if (check.kind !== "command" && check.kind !== "rule") {
      add(id, "kind", 'kind must be "command" or "rule"');
    }
    if (check.tier !== "fast" && check.tier !== "full") {
      add(id, "tier", 'tier must be "fast" or "full"');
    }

    if (typeof check.review_by === "string" && check.review_by.length > 0) {
      if (!isIsoDate(check.review_by)) {
        add(id, "review_by", "review_by must be a YYYY-MM-DD date");
      } else if (check.review_by < today) {
        add(
          id,
          "review_by",
          `review_by ${check.review_by} is before today ${today}`,
        );
      }
    }

    if (check.frozen_until !== undefined) {
      if (!isIsoDate(check.frozen_until)) {
        add(id, "frozen_until", "frozen_until must be a YYYY-MM-DD date");
      } else if (check.frozen_until < today) {
        add(
          id,
          "frozen_until",
          `frozen_until ${check.frozen_until} is before today ${today}`,
        );
      }
    }

    if (check.diff !== undefined && typeof check.diff !== "boolean") {
      add(id, "diff", "diff must be a boolean");
    }

    if (check.kind === "command") {
      const command = check.command;
      if (
        !Array.isArray(command) ||
        command.length === 0 ||
        command.some((part) => typeof part !== "string" || part.length === 0)
      ) {
        add(id, "command", "command must be a non-empty string array");
      } else if (isRecursive(command)) {
        add(id, "command", "command must not re-enter the verification entry");
      }
    } else if (check.kind === "rule") {
      ruleIds.push(id);
      if (typeof check.module !== "string" || check.module.length === 0) {
        add(id, "module", "rule checks need a module path");
      } else if (isRecursive([check.module])) {
        add(id, "module", "module must not re-enter the verification entry");
      }
    }
  }

  const fixtures = Array.isArray(fixtureIds) ? fixtureIds : [];
  for (const fixtureId of fixtures) {
    if (!registered.has(fixtureId)) {
      add(
        fixtureId,
        "fixtures",
        `fixture directory "checks/fixtures/${fixtureId}" has no registered check`,
      );
    }
  }
  for (const id of ruleIds) {
    if (!fixtures.includes(id)) {
      add(id, "fixtures", `rule check "${id}" has no fixture directory`);
    }
  }

  if (ciText !== null && ciText !== undefined) {
    const commands = extractRunCommands(ciText);
    const gates = commands.filter((command) => GATE_COMMAND.test(command));
    if (gates.length !== 1) {
      add(
        "registry",
        "ci",
        `CI must contain exactly one "run: pnpm verify" step; found ${gates.length}`,
      );
    }
    for (const command of commands) {
      if (GATE_COMMAND.test(command)) continue;
      if (DIRECT_GATE_COMMANDS.some((pattern) => pattern.test(command))) {
        add(
          "registry",
          "ci",
          `CI must not run a direct gate command: ${command.split("\n")[0]}`,
        );
      }
    }
  }

  return { ok: errors.length === 0, errors };
}

function parseArgs(argv) {
  let today = utcToday();
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--today") {
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        throw new UsageError("--today requires a YYYY-MM-DD date");
      }
      if (!isIsoDate(value)) {
        throw new UsageError(`--today must be a YYYY-MM-DD date: ${value}`);
      }
      today = value;
      index += 1;
    } else {
      throw new UsageError(`unknown argument: ${arg}`);
    }
  }
  return { today };
}

function listFixtureIds(root) {
  const directory = path.join(root, "checks", "fixtures");
  let entries;
  try {
    entries = fs.readdirSync(directory, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
}

function main() {
  const root = path.resolve(import.meta.dirname, "..");
  const options = parseArgs(process.argv.slice(2));
  const registryPath = path.join(root, "checks", "registry.json");

  let registry;
  try {
    registry = JSON.parse(fs.readFileSync(registryPath, "utf8"));
  } catch (error) {
    console.error(
      `check-registry: cannot read ${registryPath}: ${error instanceof Error ? error.message : String(error)}`,
    );
    return 1;
  }

  let ciText;
  try {
    ciText = fs.readFileSync(
      path.join(root, ".github", "workflows", "ci.yml"),
      "utf8",
    );
  } catch (error) {
    console.error(
      `check-registry: cannot read .github/workflows/ci.yml: ${error instanceof Error ? error.message : String(error)}`,
    );
    return 1;
  }

  const fixtureIds = listFixtureIds(root);
  const result = validateRegistry({
    registry,
    today: options.today,
    fixtureIds,
    ciText,
  });

  for (const error of result.errors) {
    console.log(`check-registry: ${error.id} ${error.field}: ${error.message}`);
  }
  if (!result.ok) {
    console.error(`check-registry: ${result.errors.length} metadata error(s)`);
    return 1;
  }

  console.log(
    `check-registry: OK (${registry.checks.length} checks, ${fixtureIds.length} fixture directories)`,
  );
  return 0;
}

if (
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === import.meta.filename
) {
  try {
    process.exitCode = main();
  } catch (error) {
    if (error instanceof UsageError) {
      console.error(`check-registry: ${error.message}`);
      process.exitCode = 2;
    } else {
      console.error(
        `check-registry: ${error instanceof Error ? error.stack : String(error)}`,
      );
      process.exitCode = 1;
    }
  }
}
