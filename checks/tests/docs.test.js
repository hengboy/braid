import assert from "node:assert/strict";
import test from "node:test";
import {
  checkDocumentationSurface,
  findBrokenDocLinks,
  findDuplicatedBaselines,
  findLinkedDocs,
} from "../../scripts/check-docs.js";

const MEMORY = "MEMORY.md";
const README = "README.md";
const README_ZH = "README.zh.md";
const ARCHITECTURE_NOTE =
  ".ai-workflow/notes/implemented/architecture/2026-11-25-braid-v2-core-architecture.md";

const FULL_ENTRY = "pnpm verify";
const FAST_ENTRY = "pnpm verify:fast";
const NOTE_FILENAME = "2026-11-26-deterministic-verification-layer.md";

// Every needle is present, with the full entry followed by a non-colon boundary.
function completeDocuments() {
  return {
    memory: `Run ${FULL_ENTRY} then ${FAST_ENTRY} here.\n`,
    readme: `Run ${FULL_ENTRY} then ${FAST_ENTRY} here.\n`,
    readmeZh: `运行 ${FULL_ENTRY} 然后 ${FAST_ENTRY}。\n`,
    architectureNote: `Use ${FULL_ENTRY}; see [note](${NOTE_FILENAME}).\n`,
  };
}

function missingEntries(result, document, needle) {
  return result.missing.filter(
    (entry) => entry.document === document && entry.needle === needle,
  );
}

function assertSingleMissing(result, document, needle) {
  assert.equal(
    missingEntries(result, document, needle).length,
    1,
    `expected one missing entry for ${document} / ${needle}; got ${JSON.stringify(result.missing)}`,
  );
}

function assertNoMissing(result, document, needle) {
  assert.equal(
    missingEntries(result, document, needle).length,
    0,
    `expected no missing entry for ${document} / ${needle}; got ${JSON.stringify(result.missing)}`,
  );
}

test("a document set containing every needle passes", () => {
  const result = checkDocumentationSurface(completeDocuments());
  assert.equal(result.ok, true);
  assert.deepEqual(result.missing, []);
});

test("removing pnpm verify:fast from MEMORY.md reports exactly one missing entry", () => {
  const documents = completeDocuments();
  documents.memory = `Run ${FULL_ENTRY} here.\n`;
  const result = checkDocumentationSurface(documents);
  assert.equal(result.ok, false);
  assertSingleMissing(result, MEMORY, FAST_ENTRY);
  assert.equal(result.missing.length, 1);
});

test("removing the full pnpm verify entry from README.zh.md while keeping pnpm verify:fast reports exactly one missing entry", () => {
  const documents = completeDocuments();
  documents.readmeZh = `Use ${FAST_ENTRY} for a quick pass.\n`;
  const result = checkDocumentationSurface(documents);
  assert.equal(result.ok, false);
  assertSingleMissing(result, README_ZH, FULL_ENTRY);
  assertNoMissing(result, README_ZH, FAST_ENTRY);
  assert.equal(result.missing.length, 1);
});

test("a prose copy of a test floor is reported as a duplicated baseline", () => {
  const duplicated = findDuplicatedBaselines(
    "at least 816 listed Rust workspace test entries, 489 root Vitest tests and 114 client-runtime tests",
  );
  assert.equal(duplicated.length, 3);
});

test("pointing at the manifest without repeating numbers reports no duplicated baseline", () => {
  assert.deepEqual(
    findDuplicatedBaselines(
      "Read the floors from checks/test-manifest.json instead of copying them into prose.",
    ),
    [],
  );
});

test("removing the new note filename from the architecture note reports its missing needle", () => {
  const documents = completeDocuments();
  documents.architectureNote = `Use ${FULL_ENTRY} for verification.\n`;
  const result = checkDocumentationSurface(documents);
  assert.equal(result.ok, false);
  assertSingleMissing(result, ARCHITECTURE_NOTE, NOTE_FILENAME);
  assertNoMissing(result, ARCHITECTURE_NOTE, FULL_ENTRY);
  assert.equal(result.missing.length, 1);
});

test("pnpm verify:fast alone does not satisfy the full pnpm verify entry", () => {
  const documents = completeDocuments();
  documents.readme = `${FAST_ENTRY}\n`;
  const result = checkDocumentationSurface(documents);
  assert.equal(result.ok, false);
  assertSingleMissing(result, README, FULL_ENTRY);
  assertNoMissing(result, README, FAST_ENTRY);
});

test("docs links are extracted once each and ignore other markdown paths", () => {
  assert.deepEqual(
    findLinkedDocs(
      "Read `docs/runtime-invariants.md` and `docs/workbench-contracts.md`; `MEMORY.md` and `README.md` are not docs links. Again `docs/runtime-invariants.md`.",
    ),
    ["docs/runtime-invariants.md", "docs/workbench-contracts.md"],
  );
});

test("a MEMORY.md link to a deleted document reports exactly one broken link", () => {
  const broken = findBrokenDocLinks(
    "Detail lives in `docs/runtime-invariants.md`; commands stay here.\n",
    (document) => document !== "docs/runtime-invariants.md",
  );
  assert.deepEqual(broken, ["docs/runtime-invariants.md"]);
});

test("a MEMORY.md without docs links reports no broken link", () => {
  assert.deepEqual(
    findBrokenDocLinks("Read `checks/README.md`.", () => false),
    [],
  );
});

test("an omitted optional architecture note is skipped when tracked documents are complete", () => {
  const documents = completeDocuments();
  delete documents.architectureNote;
  const result = checkDocumentationSurface(documents);
  assert.equal(result.ok, true);
  assert.deepEqual(result.missing, []);
});

test("an explicitly undefined optional architecture note is skipped when tracked documents are complete", () => {
  const result = checkDocumentationSurface({
    ...completeDocuments(),
    architectureNote: undefined,
  });
  assert.equal(result.ok, true);
  assert.deepEqual(result.missing, []);
});

test("skipping the optional architecture note still reports missing tracked needles", () => {
  const documents = completeDocuments();
  delete documents.architectureNote;
  documents.memory = `Run ${FULL_ENTRY} here.\n`;
  const result = checkDocumentationSurface(documents);
  assert.equal(result.ok, false);
  assertSingleMissing(result, MEMORY, FAST_ENTRY);
  assert.equal(result.missing.length, 1);
});

test("empty documents report every required needle for their document", () => {
  const result = checkDocumentationSurface({
    memory: "",
    readme: "",
    readmeZh: "",
    architectureNote: "",
  });
  assert.equal(result.ok, false);
  const expected = [
    [MEMORY, FULL_ENTRY],
    [MEMORY, FAST_ENTRY],
    [README, FULL_ENTRY],
    [README, FAST_ENTRY],
    [README_ZH, FULL_ENTRY],
    [README_ZH, FAST_ENTRY],
    [ARCHITECTURE_NOTE, FULL_ENTRY],
    [ARCHITECTURE_NOTE, NOTE_FILENAME],
  ];
  assert.equal(result.missing.length, expected.length);
  for (const [document, needle] of expected) {
    assertSingleMissing(result, document, needle);
  }
});
