#!/usr/bin/env node
/**
 * Validates the declarative check registry: required metadata, required check
 * identities, owner and date governance, unit-test coverage, package scripts,
 * pre-commit hook wiring, and CI/canary workflow integrity.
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

const DEFAULT_ALLOWED_OWNERS = ["backend", "frontend", "documentation"];
const MAX_REVIEW_DAYS = 365;
const MAX_FREEZE_DAYS = 30;
const MS_PER_DAY = 86_400_000;

const REQUIRED_PACKAGE_SCRIPTS = {
  verify: "node scripts/verify.js",
  "verify:fast": "node scripts/verify.js --fast",
  "verify:diff": "node scripts/verify.js --diff",
  "hooks:install": "git config core.hooksPath .githooks",
};

const REQUIRED_CI_TRIGGERS = ["push", "pull_request", "merge_group"];

const RECURSIVE_SCRIPT = /(^|[\s/])scripts\/verify\.js(\s|$)/;
const RECURSIVE_PNPM =
  /\b(?:pnpm|npm|yarn)\b[^\n]*\bverify(?::(?:fast|diff))?\b/;

const GATE_COMMAND = /^pnpm\s+verify$/;
const CHECK_ORDER_REQUIREMENTS = [
  {
    before: "build-frontend",
    after: "test-rust",
    message:
      'check "build-frontend" must run before "test-rust" so cargo test embeds the built web client',
  },
];
const DIRECT_GATE_COMMANDS = [
  /\bcargo\s+(?:(?:\+\S+|--\S+(?:\s+\S+)?)\s+)*(?:test|clippy|fmt)\b/,
  /\bpnpm\b[^\n]*\b(?:test|build|typecheck|lint)\b/,
  /\bpnpm\b[^\n]*\bverify(?::[^\s]+)?\b/,
  /\bbiome\b/,
  /\bvitest\b/,
  /\btsc\b/,
  /\bscripts\/verify[^\s]*/,
  /\bscripts\/check-[^\s]*\.js\b/,
  /\bnode\b[^\n]*--test\b/,
];

const CANARY_REQUIRED_COMMANDS = [
  { label: "pnpm build", pattern: /\bpnpm\b[^\n]*\bbuild\b/ },
  { label: "cargo test", pattern: /\bcargo\s+test\b/ },
  { label: "biome", pattern: /\bbiome\b/ },
  { label: "check-registry.js", pattern: /\bcheck-registry\.js\b/ },
  { label: "check-suite.js", pattern: /\bcheck-suite\.js\b/ },
  { label: "node --test", pattern: /\bnode\b[^\n]*--test\b/ },
];

const CANARY_FORBIDDEN_COMMANDS = [
  /\bpnpm\b[^\n]*\bverify(?::[^\s]+)?\b/,
  /\bscripts\/verify\.js\b/,
];

const HOOK_VERIFY_FAST =
  /(?:^|&&|\|\||;)\s*(?:exec\s+)?pnpm\s+verify:fast(?:\s|$)/;

const HOOK_VERIFY_FULL = /(?:^|&&|\|\||;)\s*(?:exec\s+)?pnpm\s+verify(?:\s|$)/;

const RUNNER_SDK_PATHS = [
  "/usr/local/lib/android",
  "/usr/share/dotnet",
  "/opt/hostedtoolcache/CodeQL",
];

class UsageError extends Error {}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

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

function addDays(isoDate, days) {
  return new Date(Date.parse(`${isoDate}T00:00:00Z`) + days * MS_PER_DAY)
    .toISOString()
    .slice(0, 10);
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

function arraysEqual(left, right) {
  if (!Array.isArray(left) || !Array.isArray(right)) return false;
  if (left.length !== right.length) return false;
  for (let index = 0; index < left.length; index += 1) {
    if (left[index] !== right[index]) return false;
  }
  return true;
}

/**
 * Strip YAML comments outside quoted strings while preserving leading
 * indentation so block nesting remains intact.
 */
function stripYamlLineComment(line) {
  let inSingle = false;
  let inDouble = false;
  for (let index = 0; index < line.length; index += 1) {
    const ch = line[index];
    if (inSingle) {
      if (ch === "'") {
        if (line[index + 1] === "'") {
          index += 1;
        } else {
          inSingle = false;
        }
      }
      continue;
    }
    if (inDouble) {
      if (ch === "\\") {
        index += 1;
      } else if (ch === '"') {
        inDouble = false;
      }
      continue;
    }
    if (ch === "'") {
      inSingle = true;
    } else if (ch === '"') {
      inDouble = true;
    } else if (ch === "#" && (index === 0 || /\s/.test(line[index - 1]))) {
      return line.slice(0, index);
    }
  }
  return line;
}

function unquoteYamlScalar(raw) {
  const trimmed = String(raw).trim();
  if (trimmed.length >= 2 && trimmed.startsWith('"') && trimmed.endsWith('"')) {
    return trimmed.slice(1, -1).replace(/\\"/g, '"').replace(/\\\\/g, "\\");
  }
  if (trimmed.length >= 2 && trimmed.startsWith("'") && trimmed.endsWith("'")) {
    return trimmed.slice(1, -1).replace(/''/g, "'");
  }
  return trimmed;
}

function isBlockScalarHeader(value) {
  return /^[|>][+-]?\d*$/.test(value.trim());
}

function consumeBlockScalar(rawLines, startIndex, parentIndent) {
  const block = [];
  let index = startIndex;
  for (; index < rawLines.length; index += 1) {
    const line = rawLines[index];
    if (line.trim() === "") {
      block.push("");
      continue;
    }
    const lineIndent = line.length - line.trimStart().length;
    if (lineIndent <= parentIndent) break;
    block.push(line.trim());
  }
  return {
    value: block.join("\n").trim(),
    nextIndex: index,
  };
}

function stripShellComments(script) {
  const lines = String(script).replace(/\r\n?/g, "\n").split("\n");
  const active = [];
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed === "" || trimmed.startsWith("#")) continue;
    const uncommented = stripYamlLineComment(line).trim();
    if (uncommented.length > 0) {
      active.push(uncommented);
    }
  }
  return active.join("\n");
}

function lineIndentOf(line) {
  return line.length - line.trimStart().length;
}

function parseKeyValue(trimmed) {
  const match = /^(['"]?)([A-Za-z0-9_.-]+)\1\s*:(.*)$/.exec(trimmed);
  if (match === null) return null;
  return { key: match[2], rest: match[3].trim() };
}

function parseOnInlineTriggers(rest, triggers) {
  const value = rest.trim();
  if (value.startsWith("[") && value.endsWith("]")) {
    const inner = value.slice(1, -1);
    for (const part of inner.split(",")) {
      const name = unquoteYamlScalar(part);
      if (name.length > 0) triggers.add(name);
    }
    return;
  }
  if (value.startsWith("{") && value.endsWith("}")) {
    const inner = value.slice(1, -1);
    let depth = 0;
    let token = "";
    for (let i = 0; i <= inner.length; i += 1) {
      const ch = inner[i];
      if (ch === "{" || ch === "[") depth += 1;
      else if (ch === "}" || ch === "]") depth = Math.max(0, depth - 1);
      if (i === inner.length || (ch === "," && depth === 0)) {
        const kv = parseKeyValue(token.trim());
        if (kv !== null) triggers.add(kv.key);
        token = "";
      } else {
        token += ch;
      }
    }
    return;
  }
  const single = unquoteYamlScalar(value);
  if (single.length > 0) triggers.add(single);
}

function parseDefaultsBlock(rawLines, startIndex, defaultsIndent) {
  const runProps = new Map();
  let index = startIndex;
  while (index < rawLines.length) {
    const cleaned = stripYamlLineComment(rawLines[index]);
    const trimmed = cleaned.trim();
    if (trimmed === "") {
      index += 1;
      continue;
    }
    const indent = lineIndentOf(cleaned);
    if (indent <= defaultsIndent) break;
    const kv = parseKeyValue(trimmed);
    if (kv !== null && kv.key === "run") {
      const runIndent = indent;
      index += 1;
      while (index < rawLines.length) {
        const subCleaned = stripYamlLineComment(rawLines[index]);
        const subTrimmed = subCleaned.trim();
        if (subTrimmed === "") {
          index += 1;
          continue;
        }
        const subIndent = lineIndentOf(subCleaned);
        if (subIndent <= runIndent) break;
        const subKv = parseKeyValue(subTrimmed);
        if (subKv !== null) {
          if (isBlockScalarHeader(subKv.rest)) {
            const block = consumeBlockScalar(rawLines, index + 1, subIndent);
            runProps.set(subKv.key, block.value);
            index = block.nextIndex;
            continue;
          }
          runProps.set(subKv.key, unquoteYamlScalar(subKv.rest));
        }
        index += 1;
      }
      continue;
    }
    index += 1;
  }
  return { runProps, nextIndex: index };
}

function parseMappingBlock(rawLines, startIndex, parentIndent) {
  const map = new Map();
  let index = startIndex;
  let entryIndent = null;
  while (index < rawLines.length) {
    const cleaned = stripYamlLineComment(rawLines[index]);
    const trimmed = cleaned.trim();
    if (trimmed === "") {
      index += 1;
      continue;
    }
    const indent = lineIndentOf(cleaned);
    if (indent <= parentIndent) break;
    if (entryIndent === null) entryIndent = indent;
    if (indent > entryIndent) {
      index += 1;
      continue;
    }
    const kv = parseKeyValue(trimmed);
    if (kv !== null) {
      if (isBlockScalarHeader(kv.rest)) {
        const block = consumeBlockScalar(rawLines, index + 1, indent);
        map.set(kv.key, block.value);
        index = block.nextIndex;
        continue;
      }
      map.set(kv.key, unquoteYamlScalar(kv.rest));
    }
    index += 1;
  }
  return { map, nextIndex: index };
}

function skipNestedBlock(rawLines, startIndex, parentIndent) {
  let index = startIndex;
  while (index < rawLines.length) {
    const cleaned = stripYamlLineComment(rawLines[index]);
    const trimmed = cleaned.trim();
    if (trimmed === "") {
      index += 1;
      continue;
    }
    if (lineIndentOf(cleaned) <= parentIndent) break;
    index += 1;
  }
  return index;
}

function parseStepsBlock(rawLines, startIndex, stepsKeyIndent) {
  const steps = [];
  let index = startIndex;
  let dashIndent = null;

  while (index < rawLines.length) {
    const cleaned = stripYamlLineComment(rawLines[index]);
    const trimmed = cleaned.trim();
    if (trimmed === "") {
      index += 1;
      continue;
    }
    const indent = lineIndentOf(cleaned);
    const isDash = /^-(?:\s|$)/.test(trimmed);
    if (indent < stepsKeyIndent || (indent === stepsKeyIndent && !isDash)) {
      break;
    }
    if (!isDash) {
      index += 1;
      continue;
    }
    if (dashIndent === null) dashIndent = indent;
    if (indent !== dashIndent) {
      index += 1;
      continue;
    }

    const step = { props: new Map(), withProps: new Map() };
    steps.push(step);

    const afterDash = trimmed.slice(1).trim();
    let stepPropIndent = null;
    if (afterDash.length > 0) {
      const dashPrefix = cleaned.slice(indent).match(/^-\s*/)[0];
      stepPropIndent = indent + dashPrefix.length;
      const kv = parseKeyValue(afterDash);
      if (kv !== null) {
        if (kv.key === "with" && kv.rest === "") {
          const parsed = parseMappingBlock(rawLines, index + 1, stepPropIndent);
          step.withProps = parsed.map;
          index = parsed.nextIndex;
        } else if (isBlockScalarHeader(kv.rest)) {
          const block = consumeBlockScalar(rawLines, index + 1, stepPropIndent);
          step.props.set(kv.key, block.value);
          index = block.nextIndex;
        } else {
          step.props.set(kv.key, unquoteYamlScalar(kv.rest));
          if (kv.rest === "") {
            index = skipNestedBlock(rawLines, index + 1, stepPropIndent);
          } else {
            index += 1;
          }
        }
      } else {
        index += 1;
      }
    } else {
      index += 1;
    }

    while (index < rawLines.length) {
      const subCleaned = stripYamlLineComment(rawLines[index]);
      const subTrimmed = subCleaned.trim();
      if (subTrimmed === "") {
        index += 1;
        continue;
      }
      const subIndent = lineIndentOf(subCleaned);
      if (subIndent <= dashIndent) break;
      if (stepPropIndent === null) stepPropIndent = subIndent;
      if (subIndent > stepPropIndent) {
        index += 1;
        continue;
      }
      const kv = parseKeyValue(subTrimmed);
      if (kv === null) {
        index += 1;
        continue;
      }
      if (kv.key === "with" && kv.rest === "") {
        const parsed = parseMappingBlock(rawLines, index + 1, subIndent);
        step.withProps = parsed.map;
        index = parsed.nextIndex;
        continue;
      }
      if (isBlockScalarHeader(kv.rest)) {
        const block = consumeBlockScalar(rawLines, index + 1, subIndent);
        step.props.set(kv.key, block.value);
        index = block.nextIndex;
        continue;
      }
      step.props.set(kv.key, unquoteYamlScalar(kv.rest));
      if (kv.rest === "") {
        index = skipNestedBlock(rawLines, index + 1, subIndent);
      } else {
        index += 1;
      }
    }
  }

  return { steps, nextIndex: index };
}

/**
 * Parse the structural workflow elements needed for CI and canary validation:
 * top-level `on:` triggers, top-level `defaults.run`, and every job with its
 * direct properties, `defaults.run`, and `steps`.
 */
function parseWorkflow(text) {
  const rawLines = String(text).replace(/\r\n?/g, "\n").split("\n");
  const triggers = new Set();
  const topDefaultsRun = new Map();
  const jobs = [];

  let index = 0;
  while (index < rawLines.length) {
    const cleaned = stripYamlLineComment(rawLines[index]);
    const trimmed = cleaned.trim();
    if (trimmed === "") {
      index += 1;
      continue;
    }
    const indent = lineIndentOf(cleaned);
    if (indent !== 0) {
      index += 1;
      continue;
    }
    const kv = parseKeyValue(trimmed);
    if (kv === null) {
      index += 1;
      continue;
    }

    if (kv.key === "on") {
      if (kv.rest.length > 0) {
        parseOnInlineTriggers(kv.rest, triggers);
        index += 1;
        continue;
      }
      index += 1;
      let childIndent = null;
      while (index < rawLines.length) {
        const subCleaned = stripYamlLineComment(rawLines[index]);
        const subTrimmed = subCleaned.trim();
        if (subTrimmed === "") {
          index += 1;
          continue;
        }
        const subIndent = lineIndentOf(subCleaned);
        if (subIndent === 0) break;
        if (childIndent === null) childIndent = subIndent;
        if (subIndent === childIndent) {
          if (/^-\s+/.test(subTrimmed)) {
            const name = unquoteYamlScalar(subTrimmed.slice(1));
            if (name.length > 0) triggers.add(name);
          } else {
            const subKv = parseKeyValue(subTrimmed);
            if (subKv !== null) triggers.add(subKv.key);
          }
        }
        index += 1;
      }
      continue;
    }

    if (kv.key === "defaults" && kv.rest === "") {
      const parsed = parseDefaultsBlock(rawLines, index + 1, 0);
      for (const [k, v] of parsed.runProps) topDefaultsRun.set(k, v);
      index = parsed.nextIndex;
      continue;
    }

    if (kv.key === "jobs" && kv.rest === "") {
      index += 1;
      let jobIndent = null;
      while (index < rawLines.length) {
        const jobCleaned = stripYamlLineComment(rawLines[index]);
        const jobTrimmed = jobCleaned.trim();
        if (jobTrimmed === "") {
          index += 1;
          continue;
        }
        const jIndent = lineIndentOf(jobCleaned);
        if (jIndent === 0) break;
        if (jobIndent === null) jobIndent = jIndent;
        if (jIndent > jobIndent) {
          index += 1;
          continue;
        }
        const jobKv = parseKeyValue(jobTrimmed);
        if (jobKv === null) {
          index += 1;
          continue;
        }
        const job = {
          id: jobKv.key,
          props: new Map(),
          defaultsRun: new Map(),
          steps: [],
        };
        jobs.push(job);
        index += 1;

        let propIndent = null;
        while (index < rawLines.length) {
          const propCleaned = stripYamlLineComment(rawLines[index]);
          const propTrimmed = propCleaned.trim();
          if (propTrimmed === "") {
            index += 1;
            continue;
          }
          const pIndent = lineIndentOf(propCleaned);
          if (pIndent <= jobIndent) break;
          if (propIndent === null) propIndent = pIndent;
          if (pIndent > propIndent) {
            index += 1;
            continue;
          }
          const propKv = parseKeyValue(propTrimmed);
          if (propKv === null) {
            index += 1;
            continue;
          }
          if (propKv.key === "steps") {
            const parsed = parseStepsBlock(rawLines, index + 1, pIndent);
            job.steps = parsed.steps;
            index = parsed.nextIndex;
            continue;
          }
          if (propKv.key === "defaults" && propKv.rest === "") {
            const parsed = parseDefaultsBlock(rawLines, index + 1, pIndent);
            job.defaultsRun = parsed.runProps;
            index = parsed.nextIndex;
            continue;
          }
          if (isBlockScalarHeader(propKv.rest)) {
            const block = consumeBlockScalar(rawLines, index + 1, pIndent);
            job.props.set(propKv.key, block.value);
            index = block.nextIndex;
            continue;
          }
          job.props.set(propKv.key, unquoteYamlScalar(propKv.rest));
          if (propKv.rest === "") {
            index = skipNestedBlock(rawLines, index + 1, pIndent);
          } else {
            index += 1;
          }
        }
      }
      continue;
    }

    if (isBlockScalarHeader(kv.rest)) {
      const block = consumeBlockScalar(rawLines, index + 1, 0);
      index = block.nextIndex;
      continue;
    }
    index += 1;
  }

  return { triggers, topDefaultsRun, jobs };
}

function isContinueOnErrorBypass(value) {
  if (value === undefined) return false;
  return value.trim().toLowerCase() !== "false";
}

function isLocalAction(uses) {
  return typeof uses === "string" && /^\.\//.test(uses.trim());
}

/**
 * A step before the gate counts as freeing runner disk only when its active
 * `run` text removes files, names a known preinstalled runner SDK path and
 * reports the free space left afterwards.
 */
function freesRunnerDiskBeforeGate(job, gateStepIndex) {
  return job.steps.slice(0, gateStepIndex).some((step) => {
    const rawRun = step.props.get("run");
    if (rawRun === undefined) return false;
    const activeRun = stripShellComments(rawRun);
    if (activeRun.length === 0) return false;
    return (
      /\brm\s+-rf\b/.test(activeRun) &&
      RUNNER_SDK_PATHS.some((sdkPath) => activeRun.includes(sdkPath)) &&
      /\bdf\s+-h\b/.test(activeRun)
    );
  });
}

function validateCiWorkflow(ciText, add) {
  const workflow = parseWorkflow(ciText);

  for (const trigger of REQUIRED_CI_TRIGGERS) {
    if (!workflow.triggers.has(trigger)) {
      add("registry", "ci", `CI "on" block must declare "${trigger}"`);
    }
  }

  const gateEntries = [];

  for (const job of workflow.jobs) {
    const jobUses = job.props.get("uses");
    if (isLocalAction(jobUses)) {
      add(
        "registry",
        "ci",
        `CI job "${job.id}" must not reference a local workflow: ${jobUses}`,
      );
    }

    for (const [stepIndex, step] of job.steps.entries()) {
      const uses = step.props.get("uses");
      if (isLocalAction(uses)) {
        add(
          "registry",
          "ci",
          `CI must not reference a local composite action: ${uses}`,
        );
      }

      if (
        typeof uses === "string" &&
        /^dtolnay\/rust-toolchain(?:@|$)/i.test(uses.trim())
      ) {
        const componentsRaw = step.withProps.get("components") ?? "";
        const components = new Set(
          componentsRaw
            .split(/[\s,]+/)
            .map((token) => token.trim())
            .filter(Boolean),
        );
        if (!components.has("clippy") || !components.has("rustfmt")) {
          add(
            "registry",
            "ci",
            'dtolnay/rust-toolchain step must declare components including "clippy" and "rustfmt"',
          );
        }
      }

      const rawRun = step.props.get("run");
      if (rawRun === undefined) continue;
      const trimmedRun = rawRun.trim();
      const activeRun = stripShellComments(trimmedRun);

      if (GATE_COMMAND.test(trimmedRun)) {
        gateEntries.push({ job, step, stepIndex });
        continue;
      }

      if (
        activeRun.length > 0 &&
        DIRECT_GATE_COMMANDS.some((pattern) => pattern.test(activeRun))
      ) {
        add(
          "registry",
          "ci",
          `CI must not run a direct gate command: ${activeRun.split("\n")[0]}`,
        );
      }
    }
  }

  if (gateEntries.length !== 1) {
    add(
      "registry",
      "ci",
      `CI must contain exactly one "run: pnpm verify" step; found ${gateEntries.length}`,
    );
  }

  for (const { job, step, stepIndex } of gateEntries) {
    if (isContinueOnErrorBypass(step.props.get("continue-on-error"))) {
      add(
        "registry",
        "ci",
        'the "pnpm verify" step must not set continue-on-error',
      );
    }
    if (step.props.has("if")) {
      add("registry", "ci", 'the "pnpm verify" step must not declare "if"');
    }
    if (step.props.has("shell")) {
      add("registry", "ci", 'the "pnpm verify" step must not override "shell"');
    }
    if (step.props.has("working-directory")) {
      add(
        "registry",
        "ci",
        'the "pnpm verify" step must not override "working-directory"',
      );
    }

    if (isContinueOnErrorBypass(job.props.get("continue-on-error"))) {
      add(
        "registry",
        "ci",
        `job "${job.id}" running "pnpm verify" must not set continue-on-error`,
      );
    }
    if (job.props.has("if")) {
      add(
        "registry",
        "ci",
        `job "${job.id}" running "pnpm verify" must not declare "if"`,
      );
    }
    if (
      job.props.has("shell") ||
      job.defaultsRun.has("shell") ||
      workflow.topDefaultsRun.has("shell")
    ) {
      add(
        "registry",
        "ci",
        `job "${job.id}" running "pnpm verify" must not override "shell"`,
      );
    }
    if (
      job.props.has("working-directory") ||
      job.defaultsRun.has("working-directory") ||
      workflow.topDefaultsRun.has("working-directory")
    ) {
      add(
        "registry",
        "ci",
        `job "${job.id}" running "pnpm verify" must not override "working-directory"`,
      );
    }

    if (!freesRunnerDiskBeforeGate(job, stepIndex)) {
      add("registry", "ci", 'CI must free runner disk before "pnpm verify"');
    }
  }
}

function validateCanaryWorkflow(canaryCiText, add) {
  if (typeof canaryCiText !== "string" || canaryCiText.trim().length === 0) {
    add(
      "registry",
      "canary_ci",
      "verify-canary.yml must be a non-empty workflow file",
    );
    return;
  }

  const workflow = parseWorkflow(canaryCiText);

  for (const trigger of REQUIRED_CI_TRIGGERS) {
    if (!workflow.triggers.has(trigger)) {
      add(
        "registry",
        "canary_ci",
        `canary workflow "on" block must declare "${trigger}"`,
      );
    }
  }

  const activeRuns = [];

  for (const job of workflow.jobs) {
    if (isContinueOnErrorBypass(job.props.get("continue-on-error"))) {
      add(
        "registry",
        "canary_ci",
        `canary job "${job.id}" must not set continue-on-error`,
      );
    }
    if (job.props.has("if")) {
      add(
        "registry",
        "canary_ci",
        `canary job "${job.id}" must not declare "if"`,
      );
    }
    const jobUses = job.props.get("uses");
    if (isLocalAction(jobUses)) {
      add(
        "registry",
        "canary_ci",
        `canary job "${job.id}" must not reference a local workflow: ${jobUses}`,
      );
    }

    for (const step of job.steps) {
      const uses = step.props.get("uses");
      if (isLocalAction(uses)) {
        add(
          "registry",
          "canary_ci",
          `canary workflow must not reference a local composite action: ${uses}`,
        );
      }
      if (isContinueOnErrorBypass(step.props.get("continue-on-error"))) {
        add(
          "registry",
          "canary_ci",
          `canary step in job "${job.id}" must not set continue-on-error`,
        );
      }
      if (step.props.has("if")) {
        add(
          "registry",
          "canary_ci",
          `canary step in job "${job.id}" must not declare "if"`,
        );
      }

      const rawRun = step.props.get("run");
      if (rawRun === undefined) continue;
      const activeRun = stripShellComments(rawRun);
      if (activeRun.length === 0) continue;
      activeRuns.push(activeRun);

      if (
        CANARY_FORBIDDEN_COMMANDS.some((pattern) => pattern.test(activeRun))
      ) {
        add(
          "registry",
          "canary_ci",
          `canary workflow must not depend on pnpm verify: ${activeRun.split("\n")[0]}`,
        );
      }
    }
  }

  const combinedRuns = activeRuns.join("\n");
  for (const requirement of CANARY_REQUIRED_COMMANDS) {
    if (!requirement.pattern.test(combinedRuns)) {
      add(
        "registry",
        "canary_ci",
        `canary workflow must directly execute "${requirement.label}"`,
      );
    }
  }

  const buildIndex = activeRuns.findIndex((run) =>
    /\bpnpm\b[^\n]*\bbuild\b/.test(run),
  );
  const cargoTestIndex = activeRuns.findIndex((run) =>
    /\bcargo\s+test\b/.test(run),
  );
  if (
    buildIndex !== -1 &&
    cargoTestIndex !== -1 &&
    buildIndex > cargoTestIndex
  ) {
    add(
      "registry",
      "canary_ci",
      'canary workflow must build the web client before "cargo test" so the compiled binary embeds it',
    );
  }
}

function validatePackageScripts(packageJson, add) {
  if (!isPlainObject(packageJson) || !isPlainObject(packageJson.scripts)) {
    add(
      "registry",
      "package",
      'package.json must be a JSON object with a "scripts" object',
    );
    return;
  }
  for (const [name, expected] of Object.entries(REQUIRED_PACKAGE_SCRIPTS)) {
    const actual = packageJson.scripts[name];
    if (actual !== expected) {
      add(
        "registry",
        "package",
        `package.json scripts["${name}"] must be ${JSON.stringify(expected)}; found ${JSON.stringify(actual)}`,
      );
    }
  }
}

function validatePreCommitHook(hookText, hookExecutable, add) {
  if (hookText !== null && hookText !== undefined) {
    if (typeof hookText !== "string" || hookText.trim().length === 0) {
      add(
        "registry",
        "hook",
        ".githooks/pre-commit must exist and be non-empty",
      );
    } else {
      const activeLines = stripShellComments(hookText).split("\n");
      const invokesFast = activeLines.some((line) =>
        HOOK_VERIFY_FAST.test(line),
      );
      if (!invokesFast) {
        add(
          "registry",
          "hook",
          '.githooks/pre-commit must invoke "pnpm verify:fast" in a non-comment line',
        );
      }
    }
  }

  if (hookExecutable !== null && hookExecutable !== undefined) {
    if (hookExecutable !== true) {
      add("registry", "hook", ".githooks/pre-commit must be executable");
    }
  }
}

function validatePrePushHook(prePushText, prePushExecutable, add) {
  if (prePushText !== null && prePushText !== undefined) {
    if (typeof prePushText !== "string" || prePushText.trim().length === 0) {
      add(
        "registry",
        "pre_push_hook",
        ".githooks/pre-push must exist and be non-empty",
      );
    } else {
      const activeLines = stripShellComments(prePushText).split("\n");
      const invokesFull = activeLines.some((line) =>
        HOOK_VERIFY_FULL.test(line),
      );
      if (!invokesFull) {
        const invokesFast = activeLines.some((line) =>
          HOOK_VERIFY_FAST.test(line),
        );
        add(
          "registry",
          "pre_push_hook",
          invokesFast
            ? '.githooks/pre-push must run the full gate, not "pnpm verify:fast"'
            : '.githooks/pre-push must invoke "pnpm verify" in a non-comment line',
        );
      }
    }
  }

  if (prePushExecutable !== null && prePushExecutable !== undefined) {
    if (prePushExecutable !== true) {
      add("registry", "pre_push_hook", ".githooks/pre-push must be executable");
    }
  }
}

function resolveAllowedOwners(required, add) {
  if (required === null || required === undefined) {
    return new Set(DEFAULT_ALLOWED_OWNERS);
  }
  if (!isPlainObject(required)) {
    add("required", "required", "required manifest must be a JSON object");
    return new Set(DEFAULT_ALLOWED_OWNERS);
  }
  if (required.allowed_owners === undefined) {
    return new Set(DEFAULT_ALLOWED_OWNERS);
  }
  if (
    !Array.isArray(required.allowed_owners) ||
    required.allowed_owners.length === 0 ||
    required.allowed_owners.some(
      (owner) => typeof owner !== "string" || owner.trim().length === 0,
    )
  ) {
    add(
      "required",
      "allowed_owners",
      "required.allowed_owners must be a non-empty array of strings",
    );
    return new Set(DEFAULT_ALLOWED_OWNERS);
  }
  return new Set(required.allowed_owners);
}

function validateRequiredChecks(required, checksById, add) {
  if (!isPlainObject(required)) return;

  if (
    !Array.isArray(required.required_checks) ||
    required.required_checks.length === 0
  ) {
    add(
      "required",
      "required_checks",
      "required.required_checks must be a non-empty array",
    );
    return;
  }

  for (const expected of required.required_checks) {
    if (
      !isPlainObject(expected) ||
      typeof expected.id !== "string" ||
      expected.id.trim().length === 0
    ) {
      add(
        "required",
        "required_checks",
        "every required check entry must be an object with a non-empty id",
      );
      continue;
    }

    const actual = checksById.get(expected.id);
    if (actual === undefined) {
      add(
        expected.id,
        "required",
        `required check "${expected.id}" is missing from registry`,
      );
      continue;
    }

    if (actual.kind !== expected.kind) {
      add(
        expected.id,
        "kind",
        `required check "${expected.id}" must have kind "${expected.kind}"`,
      );
    }
    if (actual.tier !== expected.tier) {
      add(
        expected.id,
        "tier",
        `required check "${expected.id}" must have tier "${expected.tier}"`,
      );
    }

    if (expected.kind === "command") {
      if (
        !Array.isArray(expected.command) ||
        expected.command.length === 0 ||
        !arraysEqual(actual.command, expected.command)
      ) {
        add(
          expected.id,
          "command",
          `required check "${expected.id}" command does not match required manifest`,
        );
      }
    } else if (expected.kind === "rule") {
      if (
        typeof expected.module !== "string" ||
        expected.module.length === 0 ||
        actual.module !== expected.module
      ) {
        add(
          expected.id,
          "module",
          `required check "${expected.id}" module does not match required manifest`,
        );
      }
    } else {
      add(
        expected.id,
        "required",
        `required check "${expected.id}" has unsupported kind "${expected.kind}"`,
      );
    }
  }
}

function validateUnitTestFiles(unitTestFiles, required, add) {
  if (unitTestFiles === null || unitTestFiles === undefined) return;
  if (
    !Array.isArray(unitTestFiles) ||
    unitTestFiles.length === 0 ||
    unitTestFiles.some(
      (file) => typeof file !== "string" || file.trim().length === 0,
    )
  ) {
    add(
      "registry",
      "unit_tests",
      "checks/tests must contain at least one unit test file",
    );
    return;
  }

  if (isPlainObject(required) && required.required_unit_tests !== undefined) {
    if (
      !Array.isArray(required.required_unit_tests) ||
      required.required_unit_tests.length === 0 ||
      required.required_unit_tests.some(
        (file) => typeof file !== "string" || file.trim().length === 0,
      )
    ) {
      add(
        "required",
        "required_unit_tests",
        "required.required_unit_tests must be a non-empty array of filenames",
      );
      return;
    }

    const present = new Set(unitTestFiles);
    for (const file of required.required_unit_tests) {
      if (!present.has(file)) {
        add(
          "registry",
          "unit_tests",
          `required unit test file "${file}" is missing from checks/tests`,
        );
      }
    }
  }
}

/**
 * Compare the registry, required manifest, fixture ownership, unit test files,
 * package scripts, pre-commit and pre-push hooks and CI/canary workflows against
 * the declared metadata and wiring contract. Pure: reads nothing from disk.
 *
 * @param {{
 *   registry: unknown,
 *   today?: string,
 *   fixtureIds?: string[],
 *   ciText?: string | null,
 *   required?: unknown,
 *   packageJson?: unknown,
 *   hookText?: string | null,
 *   hookExecutable?: boolean | null,
 *   prePushText?: string | null,
 *   prePushExecutable?: boolean | null,
 *   canaryCiText?: string | null,
 *   unitTestFiles?: string[] | null,
 * }} input
 * @returns {{ ok: boolean, errors: Array<{ id: string, field: string, message: string }> }}
 */
export function validateRegistry({
  registry,
  today = utcToday(),
  fixtureIds = [],
  ciText = null,
  required = null,
  packageJson = null,
  hookText = null,
  hookExecutable = null,
  prePushText = null,
  prePushExecutable = null,
  canaryCiText = null,
  unitTestFiles = null,
} = {}) {
  const errors = [];
  const add = (id, field, message) => {
    errors.push({ id, field, message });
  };

  if (!isPlainObject(registry)) {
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

  const allowedOwners = resolveAllowedOwners(required, add);
  const maxReviewBy = isIsoDate(today) ? addDays(today, MAX_REVIEW_DAYS) : null;
  const maxFrozenUntil = isIsoDate(today)
    ? addDays(today, MAX_FREEZE_DAYS)
    : null;

  const seen = new Set();
  const checksById = new Map();
  const ruleIds = [];

  for (const check of registry.checks) {
    if (!isPlainObject(check)) {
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
    checksById.set(id, check);

    for (const field of REQUIRED_FIELDS) {
      if (field === "id") continue;
      const value = check[field];
      if (typeof value !== "string" || value.trim().length === 0) {
        add(id, field, `${field} must be a non-empty string`);
      }
    }

    if (
      typeof check.owner === "string" &&
      check.owner.trim().length > 0 &&
      !allowedOwners.has(check.owner)
    ) {
      add(
        id,
        "owner",
        `owner "${check.owner}" is not in allowed owners (${[...allowedOwners].join(", ")})`,
      );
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
      } else if (maxReviewBy !== null && check.review_by > maxReviewBy) {
        add(
          id,
          "review_by",
          `review_by ${check.review_by} exceeds maximum horizon ${maxReviewBy} (${MAX_REVIEW_DAYS} days from ${today})`,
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
      } else if (
        maxFrozenUntil !== null &&
        check.frozen_until > maxFrozenUntil
      ) {
        add(
          id,
          "frozen_until",
          `frozen_until ${check.frozen_until} exceeds maximum ${MAX_FREEZE_DAYS}-day freeze limit ${maxFrozenUntil}`,
        );
      }

      if (
        typeof check.freeze_reason !== "string" ||
        check.freeze_reason.trim().length === 0
      ) {
        add(
          id,
          "freeze_reason",
          "frozen checks must provide a non-empty freeze_reason",
        );
      }
      if (
        typeof check.freeze_owner !== "string" ||
        check.freeze_owner.trim().length === 0 ||
        !allowedOwners.has(check.freeze_owner)
      ) {
        add(
          id,
          "freeze_owner",
          `frozen checks must provide a freeze_owner in allowed owners (${[...allowedOwners].join(", ")})`,
        );
      }
    }

    if (check.diff !== undefined && typeof check.diff !== "boolean") {
      add(id, "diff", "diff must be a boolean");
    }

    if (
      check.max_blind_spots !== undefined &&
      (typeof check.max_blind_spots !== "number" ||
        !Number.isInteger(check.max_blind_spots) ||
        check.max_blind_spots < 0)
    ) {
      add(
        id,
        "max_blind_spots",
        "max_blind_spots must be a non-negative integer",
      );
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

  const positions = new Map();
  registry.checks.forEach((check, index) => {
    if (
      isPlainObject(check) &&
      typeof check.id === "string" &&
      !positions.has(check.id)
    ) {
      positions.set(check.id, index);
    }
  });
  for (const requirement of CHECK_ORDER_REQUIREMENTS) {
    const before = positions.get(requirement.before);
    const after = positions.get(requirement.after);
    if (before !== undefined && after !== undefined && before > after) {
      add(requirement.after, "order", requirement.message);
    }
  }

  if (required !== null && required !== undefined) {
    validateRequiredChecks(required, checksById, add);
  }

  const fixtures = Array.isArray(fixtureIds) ? fixtureIds : [];
  for (const fixtureId of fixtures) {
    if (!checksById.has(fixtureId)) {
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

  validateUnitTestFiles(unitTestFiles, required, add);

  if (packageJson !== null && packageJson !== undefined) {
    validatePackageScripts(packageJson, add);
  }

  if (
    (hookText !== null && hookText !== undefined) ||
    (hookExecutable !== null && hookExecutable !== undefined)
  ) {
    validatePreCommitHook(hookText, hookExecutable, add);
  }

  if (
    (prePushText !== null && prePushText !== undefined) ||
    (prePushExecutable !== null && prePushExecutable !== undefined)
  ) {
    validatePrePushHook(prePushText, prePushExecutable, add);
  }

  if (ciText !== null && ciText !== undefined) {
    validateCiWorkflow(ciText, add);
  }

  if (canaryCiText !== null && canaryCiText !== undefined) {
    validateCanaryWorkflow(canaryCiText, add);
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

function listUnitTestFiles(root) {
  const directory = path.join(root, "checks", "tests");
  let entries;
  try {
    entries = fs.readdirSync(directory, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries
    .filter((entry) => entry.isFile() && entry.name.endsWith(".test.js"))
    .map((entry) => entry.name)
    .sort();
}

function readRequiredText(filePath, label) {
  try {
    return { ok: true, value: fs.readFileSync(filePath, "utf8") };
  } catch (error) {
    console.error(
      `check-registry: cannot read ${label}: ${error instanceof Error ? error.message : String(error)}`,
    );
    return { ok: false, value: null };
  }
}

function readRequiredJson(filePath, label) {
  const text = readRequiredText(filePath, label);
  if (!text.ok) return text;
  try {
    return { ok: true, value: JSON.parse(text.value) };
  } catch (error) {
    console.error(
      `check-registry: cannot parse ${label}: ${error instanceof Error ? error.message : String(error)}`,
    );
    return { ok: false, value: null };
  }
}

function isFileExecutable(filePath) {
  try {
    const stat = fs.statSync(filePath);
    return stat.isFile() && (stat.mode & 0o111) !== 0;
  } catch {
    return false;
  }
}

function main() {
  const root = path.resolve(import.meta.dirname, "..");
  const options = parseArgs(process.argv.slice(2));

  const registryFile = readRequiredJson(
    path.join(root, "checks", "registry.json"),
    "checks/registry.json",
  );
  if (!registryFile.ok) return 1;

  const requiredFile = readRequiredJson(
    path.join(root, "checks", "required.json"),
    "checks/required.json",
  );
  if (!requiredFile.ok) return 1;

  const packageFile = readRequiredJson(
    path.join(root, "package.json"),
    "package.json",
  );
  if (!packageFile.ok) return 1;

  const hookPath = path.join(root, ".githooks", "pre-commit");
  const hookFile = readRequiredText(hookPath, ".githooks/pre-commit");
  if (!hookFile.ok) return 1;
  const hookExecutable = isFileExecutable(hookPath);

  const prePushPath = path.join(root, ".githooks", "pre-push");
  const prePushExists = fs.existsSync(prePushPath);
  const prePushFile = prePushExists
    ? readRequiredText(prePushPath, ".githooks/pre-push")
    : { ok: true, value: null };
  if (!prePushFile.ok) return 1;
  const prePushExecutable = prePushExists
    ? isFileExecutable(prePushPath)
    : null;

  const ciFile = readRequiredText(
    path.join(root, ".github", "workflows", "ci.yml"),
    ".github/workflows/ci.yml",
  );
  if (!ciFile.ok) return 1;

  const canaryFile = readRequiredText(
    path.join(root, ".github", "workflows", "verify-canary.yml"),
    ".github/workflows/verify-canary.yml",
  );
  if (!canaryFile.ok) return 1;

  const fixtureIds = listFixtureIds(root);
  const unitTestFiles = listUnitTestFiles(root);
  const result = validateRegistry({
    registry: registryFile.value,
    today: options.today,
    fixtureIds,
    ciText: ciFile.value,
    required: requiredFile.value,
    packageJson: packageFile.value,
    hookText: hookFile.value,
    hookExecutable,
    prePushText: prePushFile.value,
    prePushExecutable,
    canaryCiText: canaryFile.value,
    unitTestFiles,
  });

  for (const error of result.errors) {
    console.log(`check-registry: ${error.id} ${error.field}: ${error.message}`);
  }
  if (!result.ok) {
    console.error(`check-registry: ${result.errors.length} metadata error(s)`);
    return 1;
  }

  console.log(
    `check-registry: OK (${registryFile.value.checks.length} checks, ${fixtureIds.length} fixture directories, ${unitTestFiles.length} unit test files)`,
  );
  return 0;
}

function isDirectEntry() {
  if (process.argv[1] === undefined) return false;
  try {
    return (
      fs.realpathSync(process.argv[1]) === fs.realpathSync(import.meta.filename)
    );
  } catch {
    return path.resolve(process.argv[1]) === import.meta.filename;
  }
}

if (isDirectEntry()) {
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
