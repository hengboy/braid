// Structural checks for the project-local verify-braid skill and feature map.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { checkVerificationSkill } from "../../verify-braid/check-skill.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..", "..", "..");
const DRIVER = path.join(
  REPO_ROOT,
  "scripts",
  "verify-braid",
  "control-braid.mjs",
);

function writeFixture(root, options = {}) {
  const skillDir = path.join(root, ".agents", "skills", "verify-braid");
  const featuresDir = path.join(skillDir, "references", "features");
  const claudeDir = path.join(root, ".claude", "skills", "verify-braid");
  const scriptDir = path.join(root, "scripts", "verify-braid");
  for (const dir of [featuresDir, claudeDir, scriptDir]) {
    mkdirSync(dir, { recursive: true });
  }
  const heading = options.badHeading ? "## Unexpected section" : "## Gotchas";
  writeFileSync(
    path.join(skillDir, "SKILL.md"),
    [
      "---",
      "name: verify-braid",
      'description: "Drive Braid in an isolated sandbox and capture evidence."',
      "---",
      "",
      "# Verify Braid",
      "",
      "Run `node scripts/verify-braid/control-braid.mjs --help` and read",
      "`references/features/README.md`.",
      "",
    ].join("\n"),
  );
  writeFileSync(
    path.join(claudeDir, "SKILL.md"),
    [
      "---",
      "name: verify-braid",
      'description: "Drive Braid in an isolated sandbox and capture evidence."',
      "---",
      "",
      "Read `.agents/skills/verify-braid/SKILL.md`.",
      "",
    ].join("\n"),
  );
  const driver = path.join(scriptDir, "control-braid.mjs");
  writeFileSync(driver, "#!/usr/bin/env node\n");
  chmodSync(driver, 0o755);
  const feature = options.feature ?? "fixture-feature.md";
  writeFileSync(
    path.join(featuresDir, feature),
    [
      "# Fixture feature",
      "",
      "## Sub-features",
      "",
      "- fixture: one behavior.",
      "",
      "## How to get to it (user POV)",
      "",
      "Open the fixture.",
      "",
      "## Driving it with verify-braid",
      "",
      "Run suite `S01`.",
      "",
      heading,
      "",
      "Note one trap.",
      "",
    ].join("\n"),
  );
  const links = options.badLink
    ? "[fixture](missing.md)"
    : `[fixture](${feature})`;
  writeFileSync(
    path.join(featuresDir, "README.md"),
    [
      "# Fixture map",
      "",
      "Entry contract: `Sub-features`, `How to get to it (user POV)`,",
      "`Driving it with verify-braid`, `Gotchas`.",
      "",
      `- ${links}`,
      ...(options.unknownSuite ? ["- run `S99`"] : []),
      "",
    ].join("\n"),
  );
}

function tempRoot(t) {
  const root = mkdtempSync(path.join(tmpdir(), "braid-verify-skill-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

test("the repository skill and feature map pass the structural contract", () => {
  const result = checkVerificationSkill({ root: REPO_ROOT });
  assert.deepEqual(result.problems, []);
  assert.equal(result.ok, true);
});

test("a missing required H2 is rejected", (t) => {
  const root = tempRoot(t);
  writeFixture(root, { badHeading: true });
  const result = checkVerificationSkill({ root, expectedSuiteIds: ["S01"] });
  assert.equal(result.ok, false);
  assert.ok(
    result.problems.some((problem) => problem.includes("H2 contract mismatch")),
  );
});

test("a broken README link and an unlinked feature are reported", (t) => {
  const root = tempRoot(t);
  writeFixture(root, { badLink: true });
  const result = checkVerificationSkill({ root, expectedSuiteIds: ["S01"] });
  assert.equal(result.ok, false);
  assert.ok(
    result.problems.some((problem) => problem.includes("links missing file")),
  );
  assert.ok(
    result.problems.some((problem) =>
      problem.includes("is not linked from README.md"),
    ),
  );
});

test("unknown and missing suite ids are both reported", (t) => {
  const root = tempRoot(t);
  writeFixture(root, { unknownSuite: true });
  const result = checkVerificationSkill({
    root,
    expectedSuiteIds: ["S01", "S02"],
  });
  assert.equal(result.ok, false);
  assert.ok(
    result.problems.some((problem) => problem.includes("unknown suite id S99")),
  );
  assert.ok(
    result.problems.some((problem) =>
      problem.includes("does not reference suite id S02"),
    ),
  );
});

test("control-braid exposes its command surface through --help", () => {
  const result = spawnSync(process.execPath, [DRIVER, "--help"], {
    cwd: REPO_ROOT,
    encoding: "utf8",
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(
    result.stdout,
    /Usage: node scripts\/verify-braid\/control-braid\.mjs/,
  );
  assert.match(result.stdout, /\bdoctor\b/);
  assert.match(result.stdout, /\bsnapshot\b/);
});
