#!/usr/bin/env node
/**
 * Asserts that the durable documentation surface keeps naming the verification
 * entry points: the full and fast gates in MEMORY and both READMEs, the full
 * gate in the architecture note, and the verification note link beside it.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const MEMORY = "MEMORY.md";
const README = "README.md";
const README_ZH = "README.zh.md";
const ARCHITECTURE_NOTE =
  ".ai-workflow/notes/implemented/architecture/2026-11-25-braid-v2-core-architecture.md";

const FULL_ENTRY = "pnpm verify";
const FAST_ENTRY = "pnpm verify:fast";
const NOTE_FILENAME = "2026-11-26-deterministic-verification-layer.md";

// Test floors live only in checks/test-manifest.json. A prose copy drifts as
// soon as a suite grows, which previously needed a follow-up calibration commit.
const DUPLICATED_BASELINE_PATTERNS = [
  /at least \d+ listed Rust workspace/i,
  /\b\d+ root Vitest tests/i,
  /\b\d+ client-runtime tests/i,
];

const DOCUMENTS = [
  { key: "memory", file: MEMORY },
  { key: "readme", file: README },
  { key: "readmeZh", file: README_ZH },
  { key: "architectureNote", file: ARCHITECTURE_NOTE },
];

const REQUIREMENTS = [
  { document: MEMORY, key: "memory", needles: [FULL_ENTRY, FAST_ENTRY] },
  { document: README, key: "readme", needles: [FULL_ENTRY, FAST_ENTRY] },
  { document: README_ZH, key: "readmeZh", needles: [FULL_ENTRY, FAST_ENTRY] },
  {
    document: ARCHITECTURE_NOTE,
    key: "architectureNote",
    needles: [FULL_ENTRY, NOTE_FILENAME],
  },
];

/**
 * Whether the text names the needle. The full entry must not be satisfied by
 * the longer `pnpm verify:fast` or `pnpm verify:diff` spelling, so an
 * occurrence immediately followed by a colon does not count.
 */
function hasNeedle(text, needle) {
  if (needle !== FULL_ENTRY) return text.includes(needle);
  let index = text.indexOf(needle);
  while (index !== -1) {
    if (text[index + needle.length] !== ":") return true;
    index = text.indexOf(needle, index + 1);
  }
  return false;
}

/**
 * Compare the documentation surface against the required needles. Pure: reads
 * nothing and reports missing entries in document then needle order.
 *
 * @param {{ memory?: string, readme?: string, readmeZh?: string, architectureNote?: string }} documents
 * @returns {{ ok: boolean, missing: Array<{ document: string, needle: string }> }}
 */
export function findDuplicatedBaselines(memoryText) {
  const text = typeof memoryText === "string" ? memoryText : "";
  const matches = [];
  for (const pattern of DUPLICATED_BASELINE_PATTERNS) {
    const match = pattern.exec(text);
    if (match !== null) matches.push(match[0]);
  }
  return matches;
}

export function checkDocumentationSurface(documents = {}) {
  const missing = [];
  for (const requirement of REQUIREMENTS) {
    const text = documents[requirement.key];
    const content = typeof text === "string" ? text : "";
    for (const needle of requirement.needles) {
      if (!hasNeedle(content, needle)) {
        missing.push({ document: requirement.document, needle });
      }
    }
  }
  return { ok: missing.length === 0, missing };
}

function main() {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const documents = {};
  const unreadable = [];
  for (const entry of DOCUMENTS) {
    try {
      documents[entry.key] = fs.readFileSync(
        path.join(root, entry.file),
        "utf8",
      );
    } catch (error) {
      unreadable.push({
        document: entry.file,
        code: error instanceof Error && error.code ? error.code : "unknown",
      });
    }
  }

  const result = checkDocumentationSurface(documents);
  for (const entry of result.missing) {
    console.log(`check-docs: ${entry.document} is missing "${entry.needle}"`);
  }
  for (const entry of unreadable) {
    console.log(`check-docs: ${entry.document} is unreadable (${entry.code})`);
  }
  const duplicated = findDuplicatedBaselines(documents.memory);
  for (const match of duplicated) {
    console.log(
      `check-docs: ${MEMORY} repeats a test floor "${match}"; read it from checks/test-manifest.json`,
    );
  }

  const needles = REQUIREMENTS.reduce(
    (total, requirement) => total + requirement.needles.length,
    0,
  );
  if (unreadable.length > 0 || !result.ok || duplicated.length > 0) {
    console.error(
      `check-docs: FAILED (${result.missing.length} missing, ${unreadable.length} unreadable, ${duplicated.length} duplicated baseline)`,
    );
    return 1;
  }

  console.log(
    `check-docs: OK (${DOCUMENTS.length} documents, ${needles} needles)`,
  );
  return 0;
}

/**
 * Whether this module was started as a script. Real paths are compared so a
 * symlinked checkout still runs the command instead of exiting silently.
 */
function isDirectRun(entry) {
  if (entry === undefined) return false;
  try {
    return (
      fs.realpathSync(path.resolve(entry)) ===
      fs.realpathSync(import.meta.filename)
    );
  } catch {
    return false;
  }
}

if (isDirectRun(process.argv[1])) {
  process.exitCode = main();
}
