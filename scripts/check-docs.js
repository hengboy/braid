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

// MEMORY.md links the on-demand detail documents. A rename or deletion must
// fail here instead of leaving the map pointing at nothing.
const DOC_LINK_PATTERN = /`(docs\/[^`\s]+\.md)`/g;

const DOCUMENTS = [
  { key: "memory", file: MEMORY },
  { key: "readme", file: README },
  { key: "readmeZh", file: README_ZH },
  // Lives under the gitignored .ai-workflow tree, so fresh clones and isolated
  // worktrees may not have it; an existing copy is still checked strictly.
  { key: "architectureNote", file: ARCHITECTURE_NOTE, optional: true },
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

function isOptionalDocument(key) {
  return DOCUMENTS.some(
    (entry) => entry.key === key && entry.optional === true,
  );
}

export function checkDocumentationSurface(documents = {}) {
  const missing = [];
  for (const requirement of REQUIREMENTS) {
    if (
      isOptionalDocument(requirement.key) &&
      documents[requirement.key] === undefined
    ) {
      continue;
    }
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

/**
 * Repo-relative `docs/*.md` paths the memory text links, deduplicated and
 * sorted so the reported order never depends on prose order.
 *
 * @param {string} memoryText
 * @returns {string[]}
 */
export function findLinkedDocs(memoryText) {
  const text = typeof memoryText === "string" ? memoryText : "";
  const found = new Set();
  for (const match of text.matchAll(DOC_LINK_PATTERN)) found.add(match[1]);
  return [...found].sort();
}

/**
 * Linked documents that do not exist. The predicate keeps the unit tests off
 * the real tree.
 *
 * @param {string} memoryText
 * @param {(document: string) => boolean} exists
 * @returns {string[]}
 */
export function findBrokenDocLinks(memoryText, exists) {
  return findLinkedDocs(memoryText).filter((document) => !exists(document));
}

function main() {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const documents = {};
  const unreadable = [];
  let skippedOptional = 0;
  for (const entry of DOCUMENTS) {
    try {
      documents[entry.key] = fs.readFileSync(
        path.join(root, entry.file),
        "utf8",
      );
    } catch (error) {
      const code =
        error instanceof Error && error.code ? error.code : "unknown";
      if (entry.optional === true && code === "ENOENT") {
        skippedOptional += 1;
        continue;
      }
      unreadable.push({
        document: entry.file,
        code,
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
  const brokenLinks = findBrokenDocLinks(documents.memory, (document) =>
    fs.existsSync(path.join(root, document)),
  );
  for (const document of brokenLinks) {
    console.log(`check-docs: ${MEMORY} links a missing "${document}"`);
  }

  let checkedDocuments = 0;
  let needles = 0;
  for (const requirement of REQUIREMENTS) {
    if (
      isOptionalDocument(requirement.key) &&
      documents[requirement.key] === undefined
    ) {
      continue;
    }
    checkedDocuments += 1;
    needles += requirement.needles.length;
  }
  if (
    unreadable.length > 0 ||
    !result.ok ||
    duplicated.length > 0 ||
    brokenLinks.length > 0
  ) {
    console.error(
      `check-docs: FAILED (${result.missing.length} missing, ${unreadable.length} unreadable, ${duplicated.length} duplicated baseline, ${brokenLinks.length} broken link)`,
    );
    return 1;
  }

  const optionalSuffix =
    skippedOptional > 0 ? `, ${skippedOptional} optional missing` : "";
  console.log(
    `check-docs: OK (${checkedDocuments} documents, ${needles} needles${optionalSuffix})`,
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
