import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  changedFilesEnv,
  mergeChangedFiles,
  parseChangedFiles,
} from "../../scripts/lib/changed.js";

const sourceRoot = path.resolve(import.meta.dirname, "../..");

function utcDate(offsetDays) {
  return new Date(Date.now() + offsetDays * 86400000)
    .toISOString()
    .slice(0, 10);
}

function commandCheck(id, command, extra = {}) {
  return {
    id,
    kind: "command",
    tier: "fast",
    command,
    covers: "changed-file selection",
    blind: "Does not execute any underlying gate command.",
    owner: "test",
    invariant: "The fixture check reports the environment it receives.",
    review_by: utcDate(30),
    ...extra,
  };
}

function cleanGitEnv(extra = {}) {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith("GIT_")) {
      delete env[key];
    }
  }
  return { ...env, ...extra };
}

function combined(result) {
  return `${result.stdout ?? ""}${result.stderr ?? ""}`;
}

function git(repo, ...args) {
  const result = spawnSync("git", args, {
    cwd: repo,
    encoding: "utf8",
    env: cleanGitEnv(),
  });
  assert.equal(result.status, 0, `git ${args.join(" ")}: ${combined(result)}`);
  return result.stdout.trim();
}

function fixture(t) {
  const parent = fs.mkdtempSync(path.join(os.tmpdir(), "braid-changed-"));
  t.after(() => fs.rmSync(parent, { recursive: true, force: true }));
  const repo = path.join(parent, "repo");

  fs.mkdirSync(path.join(repo, "scripts"), { recursive: true });
  fs.cpSync(
    path.join(sourceRoot, "scripts", "verify.js"),
    path.join(repo, "scripts", "verify.js"),
  );
  fs.cpSync(
    path.join(sourceRoot, "scripts", "lib"),
    path.join(repo, "scripts", "lib"),
    {
      recursive: true,
    },
  );

  const capture = [
    'const fs = require("node:fs");',
    "const value = process.env.BRAID_VERIFY_CHANGED_FILES;",
    'fs.writeFileSync(process.env.BRAID_VERIFY_MARKER, value === undefined ? "<unset>" : value);',
  ].join("\n");
  fs.mkdirSync(path.join(repo, "checks"), { recursive: true });
  fs.writeFileSync(
    path.join(repo, "checks", "registry.json"),
    JSON.stringify({
      checks: [
        commandCheck("diff-env", [process.execPath, "-e", capture], {
          diff: true,
        }),
        commandCheck("unscoped-env", [process.execPath, "-e", capture]),
      ],
    }),
  );

  fs.writeFileSync(path.join(repo, "a.txt"), "a\n");
  fs.writeFileSync(path.join(repo, "b.txt"), "b\n");
  git(repo, "init", "-q");
  git(repo, "config", "user.email", "verify@example.invalid");
  git(repo, "config", "user.name", "Verify Fixture");
  git(repo, "add", "scripts", "checks", "a.txt", "b.txt");
  git(repo, "-c", "commit.gpgsign=false", "commit", "-q", "-m", "初始提交");
  fs.writeFileSync(path.join(repo, "a.txt"), "committed a\n");
  git(repo, "add", "a.txt");
  git(repo, "-c", "commit.gpgsign=false", "commit", "-q", "-m", "修改 a");
  fs.writeFileSync(path.join(repo, "b.txt"), "unstaged b\n");
  fs.writeFileSync(path.join(repo, "c.txt"), "untracked c\n");

  return {
    parent,
    repo,
    run(markerName, ...args) {
      const marker = path.join(parent, markerName);
      const result = spawnSync(
        process.execPath,
        ["scripts/verify.js", ...args],
        {
          cwd: repo,
          encoding: "utf8",
          env: cleanGitEnv({ BRAID_VERIFY_MARKER: marker }),
        },
      );
      assert.equal(result.status, 0, combined(result));
      return fs.readFileSync(marker, "utf8");
    },
  };
}

test("parseChangedFiles drops blanks, normalizes separators and collapses duplicates", () => {
  assert.deepEqual(
    parseChangedFiles("src\\a.js\n\n src\\a.js \r\n\tsrc/b.js\n"),
    ["src/a.js", "src/b.js"],
  );
  assert.deepEqual(parseChangedFiles(""), []);
});

test("mergeChangedFiles unions sorted groups", () => {
  assert.deepEqual(
    mergeChangedFiles(["b.txt", "a.txt"], ["a.txt", "c.txt"], []),
    ["a.txt", "b.txt", "c.txt"],
  );
});

test("changedFilesEnv has one path per line and no trailing newline", () => {
  assert.equal(changedFilesEnv(["a.txt", "b.txt"]), "a.txt\nb.txt");
  assert.equal(changedFilesEnv([]), "");
});

test("default diff scope includes unstaged and untracked files", (t) => {
  const app = fixture(t);
  assert.deepEqual(
    app
      .run("default-marker", "--diff", "--only", "diff-env")
      .split("\n")
      .sort(),
    ["b.txt", "c.txt"],
  );
});

test("an explicit diff base also includes files changed in that commit", (t) => {
  const app = fixture(t);
  assert.deepEqual(
    app
      .run("base-marker", "--diff-base", "HEAD~1", "--only", "diff-env")
      .split("\n")
      .sort(),
    ["a.txt", "b.txt", "c.txt"],
  );
});

test("a check without diff scope receives no changed-file variable", (t) => {
  const app = fixture(t);
  assert.equal(
    app.run("unscoped-marker", "--diff", "--only", "unscoped-env"),
    "<unset>",
  );
});

test("diff scope includes staged new and modified files", (t) => {
  const app = fixture(t);
  fs.writeFileSync(path.join(app.repo, "a.txt"), "staged modified a\n");
  fs.writeFileSync(path.join(app.repo, "staged-new.txt"), "staged new\n");
  git(app.repo, "add", "a.txt", "staged-new.txt");

  assert.deepEqual(
    app.run("staged-marker", "--diff", "--only", "diff-env").split("\n").sort(),
    ["a.txt", "b.txt", "c.txt", "staged-new.txt"],
  );
});

test("diff scope preserves non-ASCII paths without quoting or octal escapes", (t) => {
  const app = fixture(t);
  const trackedNonAscii = "目录/已修改.txt";
  const stagedNonAscii = "目录/已暂存.txt";
  const untrackedNonAscii = "目录/未跟踪.txt";

  fs.mkdirSync(path.join(app.repo, "目录"), { recursive: true });
  fs.writeFileSync(path.join(app.repo, trackedNonAscii), "initial\n");
  git(app.repo, "add", trackedNonAscii);
  git(
    app.repo,
    "-c",
    "commit.gpgsign=false",
    "commit",
    "-q",
    "-m",
    "添加中文路径",
  );

  fs.writeFileSync(path.join(app.repo, trackedNonAscii), "modified\n");
  fs.writeFileSync(path.join(app.repo, stagedNonAscii), "staged\n");
  git(app.repo, "add", stagedNonAscii);
  fs.writeFileSync(path.join(app.repo, untrackedNonAscii), "untracked\n");

  const changed = app
    .run("non-ascii-marker", "--diff", "--only", "diff-env")
    .split("\n")
    .sort();
  assert.deepEqual(
    changed,
    [
      "b.txt",
      "c.txt",
      trackedNonAscii,
      stagedNonAscii,
      untrackedNonAscii,
    ].sort(),
  );
});

test("temporary git fixture does not leak into outer repo under hook GIT_* env", (t) => {
  const outerRepo = fs.mkdtempSync(path.join(os.tmpdir(), "braid-outer-git-"));
  t.after(() => fs.rmSync(outerRepo, { recursive: true, force: true }));

  git(outerRepo, "init", "-q");
  git(outerRepo, "config", "user.email", "outer@example.invalid");
  git(outerRepo, "config", "user.name", "Outer Repo");
  fs.writeFileSync(path.join(outerRepo, "README.md"), "outer\n");
  git(outerRepo, "add", "README.md");
  git(
    outerRepo,
    "-c",
    "commit.gpgsign=false",
    "commit",
    "-q",
    "-m",
    "外层初始提交",
  );
  const headSha = git(outerRepo, "rev-parse", "HEAD");

  // Clear NODE_TEST_CONTEXT so the nested node --test actually executes the child test.
  const childEnv = cleanGitEnv({
    GIT_DIR: path.join(outerRepo, ".git"),
    GIT_INDEX_FILE: path.join(outerRepo, ".git", "index"),
  });
  delete childEnv.NODE_TEST_CONTEXT;

  const child = spawnSync(
    process.execPath,
    [
      "--test",
      "--test-name-pattern",
      "^default diff scope includes unstaged and untracked files$",
      "checks/tests/changed.test.js",
    ],
    {
      cwd: sourceRoot,
      encoding: "utf8",
      env: childEnv,
    },
  );

  const childOutput = combined(child);
  assert.equal(child.status, 0, childOutput);
  assert.match(childOutput, /pass 1/, childOutput);
  assert.equal(
    git(outerRepo, "config", "--local", "--get", "core.bare"),
    "false",
    "outer repo core.bare must stay false",
  );
  assert.notEqual(
    git(outerRepo, "config", "--local", "--get", "user.email"),
    "verify@example.invalid",
    "outer repo user.email must not be overwritten by fixture",
  );
  assert.equal(
    git(outerRepo, "rev-parse", "HEAD"),
    headSha,
    "outer repo HEAD SHA must stay unchanged",
  );
});
