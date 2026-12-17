// Unit coverage for the sandbox factory, the provider shims, the static
// coverage gate and the report contract. Nothing here launches a browser or a
// real braid host.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { createSandbox } from "../env.js";
import { createFakeProviders } from "../fake-providers.js";
import { REPORT_SCHEMA, validateReport } from "../report-schema.js";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..", "..", "..");

const CODEX_FIXTURE = [
  "// Minimal stand-in; the real fixture lives in the repository.",
  "function handleTurnStart(id, params) {",
  "  return { id, params };",
  "}",
  "export { handleTurnStart };",
  "",
].join("\n");

const CLAUDE_FIXTURE = [
  "// Minimal stand-in; the real fixture lives in the repository.",
  'process.stdout.write(\'{"type":"system"}\\n\');',
  "",
].join("\n");

const FAKE_BRAID = [
  "#!/bin/sh",
  'echo "braid listening on http://127.0.0.1:4949"',
  'echo "pairing code: TESTCODE"',
  "sleep 300",
  "",
].join("\n");

/** Creates a temp root that is always removed. */
function tempRoot(t) {
  const root = mkdtempSync(path.join(tmpdir(), "braid-e2e-unit-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

/** Writes the provider fixture files `createFakeProviders` insists on. */
function writeFixtures(repoRoot) {
  const fixtureDir = path.join(
    repoRoot,
    "crates",
    "braid-adapters",
    "tests",
    "fixtures",
  );
  mkdirSync(fixtureDir, { recursive: true });
  writeFileSync(
    path.join(fixtureDir, "fake_codex_app_server.mjs"),
    CODEX_FIXTURE,
  );
  writeFileSync(path.join(fixtureDir, "fake_claude_cli.mjs"), CLAUDE_FIXTURE);
}

/** Writes the artifacts `locateArtifacts` looks for. */
function writeArtifacts(repoRoot) {
  mkdirSync(path.join(repoRoot, "dist"), { recursive: true });
  writeFileSync(
    path.join(repoRoot, "dist", "index.html"),
    "<!doctype html><title>e2e</title>\n",
  );
  const binDir = path.join(repoRoot, "target", "debug");
  mkdirSync(binDir, { recursive: true });
  const binary = path.join(binDir, "braid");
  writeFileSync(binary, FAKE_BRAID);
  chmodSync(binary, 0o755);
  writeFixtures(repoRoot);
}

function git(args, cwd) {
  const result = spawnSync("git", args, { cwd, encoding: "utf8" });
  assert.equal(
    result.status,
    0,
    `git ${args.join(" ")} failed in ${cwd}: ${result.stderr}`,
  );
  return result.stdout.trim();
}

test("createSandbox builds an isolated, disposable environment", async (t) => {
  const repoRoot = tempRoot(t);
  writeArtifacts(repoRoot);

  const sandbox = await createSandbox({
    repoRoot,
    skipFreshnessCheck: true,
    live: false,
  });
  const sandboxRoot = sandbox.root;
  try {
    for (const key of [
      "home",
      "projectsRoot",
      "repoRoot",
      "plainRoot",
      "originRoot",
      "stageDir",
      "binary",
      "controlDir",
      "binDir",
      "presetShare",
      "logDir",
    ]) {
      assert.ok(
        existsSync(sandbox[key]),
        `sandbox.${key} does not exist: ${sandbox[key]}`,
      );
    }
    assert.ok(
      sandbox.presetShare.startsWith(sandbox.root),
      "presetShare must live under the canonical sandbox root",
    );
    assert.ok(
      existsSync(path.join(sandbox.presetShare, "README.txt")),
      "presetShare must contain a sample file",
    );

    const config = readFileSync(
      path.join(sandbox.home, ".braid", "config.toml"),
      "utf8",
    );
    assert.ok(
      config.includes(
        `allowed_project_roots = [${JSON.stringify(sandbox.home)}, ${JSON.stringify(sandbox.projectsRoot)}]`,
      ),
      `config.toml must allow exactly the sandbox roots:\n${config}`,
    );
    assert.match(config, /^checkpoint_max_file_bytes = 1024$/m);
    assert.equal(
      config
        .split("\n")
        .find((line) => line.startsWith("allowed_project_roots"))
        .split('"').length,
      5,
      "allowed_project_roots must hold exactly two roots",
    );
    assert.match(config, /^\[isolation\]$/m);
    assert.match(config, /^enabled = true$/m);
    assert.ok(
      config.includes(
        `quick_presets = [{ id = "e2e-preset", label = "E2E Preset", path = ${JSON.stringify(sandbox.presetShare)} }]`,
      ),
      `config.toml must register the e2e-preset preset:\n${config}`,
    );
    assert.ok(
      config.indexOf("[isolation]") >
        config.indexOf("checkpoint_max_file_bytes"),
      "the [isolation] table must follow every top-level key",
    );

    const peerHome = sandbox.createHome("peer");
    const peerConfig = readFileSync(
      path.join(peerHome, ".braid", "config.toml"),
      "utf8",
    );
    assert.ok(
      peerConfig.includes(
        `allowed_project_roots = [${JSON.stringify(peerHome)}, ${JSON.stringify(sandbox.projectsRoot)}]`,
      ),
      `peer config.toml must allow the peer home and sandbox projects root:\n${peerConfig}`,
    );
    assert.ok(
      peerConfig.includes(
        `projects_directory = ${JSON.stringify(path.join(peerHome, "projects"))}`,
      ),
      `peer config.toml must keep its own projects directory:\n${peerConfig}`,
    );
    assert.match(peerConfig, /^\[isolation\]$/m);
    assert.match(peerConfig, /^enabled = true$/m);
    assert.ok(
      peerConfig.indexOf("[isolation]") >
        peerConfig.indexOf("checkpoint_max_file_bytes"),
      "the peer [isolation] table must follow every top-level key",
    );

    assert.equal(
      git(["rev-parse", "--abbrev-ref", "HEAD"], sandbox.repoRoot),
      "main",
    );
    assert.ok(
      Number(git(["rev-list", "--count", "HEAD"], sandbox.repoRoot)) >= 1,
    );
    assert.ok(
      existsSync(path.join(sandbox.originRoot, "HEAD")),
      "bare origin is missing",
    );

    const plain = spawnSync("git", ["rev-parse", "--is-inside-work-tree"], {
      cwd: sandbox.plainRoot,
      encoding: "utf8",
    });
    assert.notEqual(
      plain.status,
      0,
      "projects/e2e-plain must not be a git repo",
    );

    assert.ok(existsSync(sandbox.binary), "staged binary is missing");
    assert.equal(
      statSync(sandbox.binary).mode & 0o111,
      0o111,
      "staged binary must be executable",
    );
    assert.equal(
      existsSync(path.join(sandbox.stageDir, "dist")),
      false,
      "the staged binary must not ship a sibling dist/",
    );

    const result = await sandbox.cleanup();
    assert.deepEqual(result, { cleaned: true, kept: false });
    assert.equal(
      existsSync(sandboxRoot),
      false,
      "cleanup must remove the root",
    );
  } finally {
    await sandbox.cleanup();
  }
});

test("fake providers expose deterministic, writable shims", async (t) => {
  const repoRoot = tempRoot(t);
  writeFixtures(repoRoot);
  const binDir = path.join(repoRoot, "bin");
  const controlDir = path.join(repoRoot, "control");
  const logDir = path.join(repoRoot, "logs");
  for (const dir of [binDir, controlDir, logDir]) {
    mkdirSync(dir, { recursive: true });
  }

  const providers = createFakeProviders({
    repoRoot,
    binDir,
    controlDir,
    logDir,
    live: false,
  });

  assert.ok(
    providers.childPath.startsWith(`${binDir}:`),
    `childPath must start with the shim dir, got ${providers.childPath}`,
  );
  assert.ok(
    providers.stateFile.startsWith(
      path.join(binDir, "fake-providers") + path.sep,
    ),
    `provider state must live under binDir, got ${providers.stateFile}`,
  );
  assert.ok(
    providers.ghCallsFile.startsWith(logDir + path.sep),
    `gh call log must stay in logDir, got ${providers.ghCallsFile}`,
  );

  const fixturesDir = path.join(binDir, "fake-providers");
  for (const name of [
    "fake_codex_app_server.mjs",
    "fake_claude_cli.mjs",
    "fake_codex_delayed.mjs",
  ]) {
    assert.ok(
      existsSync(path.join(fixturesDir, name)),
      `missing copied ${name} under binDir`,
    );
  }
  assert.ok(
    readFileSync(
      path.join(fixturesDir, "fake_codex_delayed.mjs"),
      "utf8",
    ).includes("async function handleTurnStart"),
    "the delayed codex fixture must be derived from the source fixture",
  );

  providers.setCodexMode("approval");
  assert.equal(
    JSON.parse(readFileSync(providers.stateFile, "utf8")).codexMode,
    "approval",
  );
  assert.throws(() => providers.setCodexMode("nope"), /unknown codexMode/);

  const shimContents = new Map();
  for (const name of ["codex", "claude", "gh"]) {
    const shim = path.join(binDir, name);
    assert.ok(existsSync(shim), `missing ${name} shim`);
    assert.notEqual(
      statSync(shim).mode & 0o111,
      0,
      `${name} shim is not executable`,
    );
    const content = readFileSync(shim, "utf8");
    assert.ok(
      content.split("\n")[0] === `#!${process.execPath}` ||
        content.split("\n")[0] === "#!/usr/bin/env node",
      `${name} shim must start with a node shebang pointing at process.execPath or env node`,
    );
    assert.ok(
      content.includes(JSON.stringify(providers.stateFile)),
      `${name} shim must reference the state file under binDir`,
    );
    assert.ok(
      !content.includes(JSON.stringify(controlDir)),
      `${name} shim must not reference controlDir`,
    );
    assert.ok(
      !content.includes(
        JSON.stringify(path.join(repoRoot, "crates", "braid-adapters")),
      ),
      `${name} shim must not reference repository fixtures`,
    );
    const syntax = spawnSync(process.execPath, ["--check", shim], {
      encoding: "utf8",
    });
    assert.equal(syntax.status, 0, `${name} shim syntax: ${syntax.stderr}`);
    shimContents.set(name, content);
  }
  for (const name of ["fake_codex_app_server.mjs", "fake_codex_delayed.mjs"]) {
    assert.ok(
      shimContents
        .get("codex")
        .includes(JSON.stringify(path.join(fixturesDir, name))),
      `codex shim must reference copied ${name} under binDir`,
    );
  }
  assert.ok(
    shimContents
      .get("claude")
      .includes(JSON.stringify(path.join(fixturesDir, "fake_claude_cli.mjs"))),
    "claude shim must reference its copied fixture under binDir",
  );
  assert.ok(
    shimContents.get("gh").includes(JSON.stringify(providers.ghCallsFile)),
    "gh shim must reference ghCallsFile",
  );

  const env = { ...process.env, PATH: providers.childPath };
  const ok = spawnSync(path.join(binDir, "gh"), ["pr", "list"], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
  });
  assert.equal(ok.status, 0, ok.stderr);
  const rows = JSON.parse(ok.stdout);
  assert.ok(
    Array.isArray(rows) && rows.length > 0,
    "gh pr list must return rows",
  );
  assert.ok(
    readFileSync(providers.ghCallsFile, "utf8").includes("pr list"),
    "the gh shim must log its invocation",
  );

  providers.setGhMode("fail");
  const failed = spawnSync(path.join(binDir, "gh"), ["pr", "list"], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
  });
  assert.equal(failed.status, 1);
});

test("the coverage manifest maps every feature directory", () => {
  const result = spawnSync(
    process.execPath,
    ["scripts/check-e2e-coverage.js"],
    { cwd: REPO_ROOT, encoding: "utf8" },
  );
  assert.equal(result.status, 0, result.stderr || result.stdout);
  assert.match(result.stdout, /features mapped \d+\/\d+/);
  assert.match(result.stdout, /suites \d+, cases \d+, steps \d+/);
});

/** Smallest report the v1 contract accepts. */
function minimalReport() {
  return {
    schema: REPORT_SCHEMA,
    generatedAt: "2026-01-01T00:00:00.000Z",
    run: { id: "unit-run", status: "passed", counts: {} },
    environment: { sandbox: { cleaned: true } },
    coverage: { total: 1, mapped: 1 },
    suites: [
      {
        id: "S01",
        status: "passed",
        durationMs: 1,
        cases: [
          {
            id: "S01-C01",
            status: "passed",
            steps: [
              {
                id: "S01-C01-S01",
                status: "passed",
                screenshot: "screenshots/S01-C01-S01.png",
              },
            ],
          },
        ],
        screenshots: [
          { id: "S01-C01-S01", path: "screenshots/S01-C01-S01.png" },
        ],
      },
    ],
  };
}

test("validateReport accepts a minimal report and rejects drift", () => {
  assert.deepEqual(validateReport(minimalReport()), []);

  const duplicateCase = minimalReport();
  duplicateCase.suites[0].cases.push({
    ...duplicateCase.suites[0].cases[0],
    steps: [],
  });
  assert.ok(
    validateReport(duplicateCase).some((problem) =>
      problem.includes("duplicate case id: S01-C01"),
    ),
    "a duplicate case id must be rejected",
  );

  const escapedShot = minimalReport();
  escapedShot.suites[0].cases[0].steps[0].screenshot = "/tmp/escape.png";
  assert.ok(
    validateReport(escapedShot).some((problem) =>
      problem.includes("must live under screenshots/"),
    ),
    "a screenshot outside screenshots/ must be rejected",
  );
});
