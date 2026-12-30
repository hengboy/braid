import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  gitBlobHash,
  parseConsistencyRecord,
  validateNotesTree,
} from "../../scripts/check-notes.js";

const ENGLISH =
  "# Agent Note: Example\n\nStatus: implemented\n\n## Problem\n\nbody\n";
const CHINESE =
  "# Agent Note: 示例\n\nStatus: implemented\n\n## Problem\n\n正文\n";

function withTempProject(files, callback) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "braid-notes-"));
  try {
    for (const [relative, content] of Object.entries(files)) {
      const target = path.join(dir, relative);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, content);
    }
    return callback(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function record(base, englishHash, chineseHash) {
  return [
    "# consistency record",
    `${base}.md: ${englishHash}`,
    `${base}.zh.md: ${chineseHash}`,
  ].join("\n");
}

function triplet(base, englishHash, chineseHash) {
  const directory = `.ai-workflow/notes/implemented/architecture/${base}`;
  return {
    [`${directory}.md`]: ENGLISH,
    [`${directory}.zh.md`]: CHINESE,
    [`${directory}.i18n.yaml`]: record(base, englishHash, chineseHash),
  };
}

test("gitBlobHash matches git hash-object", () => {
  assert.equal(
    gitBlobHash("hello\n"),
    "ce013625030ba8dba906f756967f9e9ca394464a",
  );
});

test("parseConsistencyRecord ignores comments and blank lines", () => {
  const parsed = parseConsistencyRecord(
    "# header\n\nnote.md: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nnote.zh.md: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n",
  );
  assert.equal(parsed?.length, 2);
  assert.equal(parsed?.[0].name, "note.md");
  assert.equal(parseConsistencyRecord("note.md: not-a-hash"), null);
});

test("a complete triplet with matching hashes passes", () => {
  withTempProject(
    triplet("2026-12-09-example", gitBlobHash(ENGLISH), gitBlobHash(CHINESE)),
    (root) => {
      const result = validateNotesTree(
        path.join(root, ".ai-workflow", "notes"),
        root,
      );
      assert.equal(result.ok, true, JSON.stringify(result.findings));
    },
  );
});

test("a body edited after the pair was recorded is reported out of sync", () => {
  withTempProject(
    triplet(
      "2026-12-09-example",
      gitBlobHash(ENGLISH),
      gitBlobHash("stale chinese body\n"),
    ),
    (root) => {
      const result = validateNotesTree(
        path.join(root, ".ai-workflow", "notes"),
        root,
      );
      assert.equal(result.ok, false);
      assert.deepEqual(
        result.findings.map((finding) => finding.code),
        ["out-of-sync-note-pair"],
      );
    },
  );
});

test("a note without a Chinese sibling is reported", () => {
  withTempProject(
    {
      ".ai-workflow/notes/implemented/architecture/2026-12-09-example.md":
        ENGLISH,
    },
    (root) => {
      const result = validateNotesTree(
        path.join(root, ".ai-workflow", "notes"),
        root,
      );
      assert.equal(result.ok, false);
      assert.deepEqual(result.findings.map((finding) => finding.code).sort(), [
        "missing-consistency-record",
        "missing-note-translation",
      ]);
    },
  );
});

const CHECK_NOTES_SCRIPT = path.resolve(
  import.meta.dirname,
  "../../scripts/check-notes.js",
);

function runCheckNotes(root) {
  return spawnSync(process.execPath, [CHECK_NOTES_SCRIPT, "--root", root], {
    encoding: "utf8",
  });
}

test("a translation without an English body is reported as an orphan side", () => {
  withTempProject(
    {
      ".ai-workflow/notes/implemented/architecture/2026-12-09-example.zh.md":
        CHINESE,
    },
    (root) => {
      const result = validateNotesTree(
        path.join(root, ".ai-workflow", "notes"),
        root,
      );
      assert.equal(result.ok, false);
      assert.deepEqual(
        result.findings.map((finding) => finding.code),
        ["orphan-note-side"],
      );
    },
  );
});

test("a missing .ai-workflow/notes directory is skipped", () => {
  withTempProject({}, (root) => {
    const result = runCheckNotes(root);
    assert.equal(result.status, 0);
    assert.match(
      result.stdout,
      /notes-pairing: skipped \(\.ai-workflow\/notes not present\)/,
    );
  });
});

test("an existing .ai-workflow/notes directory without a lifecycle directory still fails", () => {
  withTempProject({}, (root) => {
    fs.mkdirSync(path.join(root, ".ai-workflow", "notes"), { recursive: true });
    const result = runCheckNotes(root);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /has no lifecycle directory/);
  });
});
