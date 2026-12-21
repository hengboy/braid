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
  readdirSync,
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
      "logDir",
    ]) {
      assert.ok(
        existsSync(sandbox[key]),
        `sandbox.${key} does not exist: ${sandbox[key]}`,
      );
    }

    const config = readFileSync(
      path.join(sandbox.home, ".braid", "config.toml"),
      "utf8",
    );
    assert.ok(
      config.includes(
        `projects_directory = ${JSON.stringify(sandbox.projectsRoot)}`,
      ),
      `config.toml must keep the sandbox projects directory:\n${config}`,
    );
    assert.match(config, /^checkpoint_max_file_bytes = 1024$/m);

    const peerHome = sandbox.createHome("peer");
    const peerConfig = readFileSync(
      path.join(peerHome, ".braid", "config.toml"),
      "utf8",
    );
    assert.ok(
      peerConfig.includes(
        `projects_directory = ${JSON.stringify(path.join(peerHome, "projects"))}`,
      ),
      `peer config.toml must keep its own projects directory:\n${peerConfig}`,
    );
    assert.match(peerConfig, /^checkpoint_max_file_bytes = 1024$/m);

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

/** Every `.jsonl` file under one directory tree, sorted for stable assertions. */
function jsonlFiles(root) {
  const files = [];
  const walk = (dir) => {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith(".jsonl")) files.push(full);
    }
  };
  walk(root);
  return files.sort();
}

/** Reads one JSONL fixture as parsed records. */
function readJsonl(file) {
  return readFileSync(file, "utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
}

test("the sandbox seeds and writes real Claude Code and Codex history fixtures", async (t) => {
  const repoRoot = tempRoot(t);
  writeArtifacts(repoRoot);

  const sandbox = await createSandbox({
    repoRoot,
    skipFreshnessCheck: true,
    live: false,
  });
  try {
    const seededClaude = jsonlFiles(
      path.join(sandbox.home, ".claude", "projects"),
    );
    const seededCodex = jsonlFiles(
      path.join(sandbox.home, ".codex", "sessions"),
    );
    assert.equal(
      seededClaude.length,
      4,
      "the default HOME must hold three repo and one plain Claude sessions",
    );
    assert.equal(
      seededCodex.length,
      1,
      "the default HOME must hold one Codex rollout",
    );

    const freshHome = sandbox.createHome("history");
    sandbox.writeAgentHistory(freshHome);
    const claudeFiles = jsonlFiles(path.join(freshHome, ".claude", "projects"));
    const codexFiles = jsonlFiles(path.join(freshHome, ".codex", "sessions"));
    assert.equal(claudeFiles.length, 4);
    assert.equal(codexFiles.length, 1);

    const repoClaude = [];
    const plainClaude = [];
    const sessionIds = new Set();
    for (const file of claudeFiles) {
      const records = readJsonl(file);
      assert.equal(
        records.length,
        4,
        `${file} must hold two user/assistant turns`,
      );
      const first = records[0];
      assert.equal(first.type, "user");
      assert.equal(first.message.role, "user");
      assert.equal(typeof first.message.content, "string");
      assert.ok(
        Number.isFinite(Date.parse(first.timestamp)),
        `${file} must carry an ISO timestamp`,
      );
      assert.ok(
        !sessionIds.has(first.sessionId),
        `duplicate Claude session id ${first.sessionId}`,
      );
      sessionIds.add(first.sessionId);
      assert.equal(path.basename(file), `${first.sessionId}.jsonl`);
      const assistant = records[1];
      assert.equal(assistant.type, "assistant");
      assert.equal(assistant.message.role, "assistant");
      assert.equal(assistant.message.content[0].type, "text");
      assert.equal(assistant.sessionId, first.sessionId);
      assert.equal(assistant.cwd, first.cwd);
      if (first.cwd === sandbox.repoRoot) repoClaude.push(first);
      else if (first.cwd === sandbox.plainRoot) plainClaude.push(first);
      else assert.fail(`unexpected Claude cwd ${first.cwd}`);
    }
    assert.equal(repoClaude.length, 3);
    assert.equal(plainClaude.length, 1);
    const repoPrompts = new Set(
      repoClaude.map((record) => record.message.content),
    );
    for (let index = 1; index <= 3; index += 1) {
      assert.ok(
        repoPrompts.has(`E2E import hello ${index}`),
        `missing E2E import hello ${index}`,
      );
    }
    assert.ok(
      plainClaude[0].message.content.includes("E2E plain"),
      "the plain folder session must carry its own unique text",
    );

    const codexFile = codexFiles[0];
    assert.match(path.basename(codexFile), /^rollout-.*\.jsonl$/);
    assert.ok(
      codexFile.includes(
        `${path.sep}2026${path.sep}12${path.sep}20${path.sep}`,
      ),
      `Codex rollout must live under the dated sessions tree: ${codexFile}`,
    );
    const codexRecords = readJsonl(codexFile);
    assert.equal(codexRecords[0].type, "session_meta");
    assert.equal(codexRecords[0].payload.cwd, sandbox.repoRoot);
    assert.equal(codexRecords[0].payload.id, "e2e-codex-repo-4");
    assert.ok(
      Number.isFinite(Date.parse(codexRecords[0].payload.timestamp)),
      "Codex session_meta must carry an ISO timestamp",
    );
    const items = codexRecords.slice(1);
    assert.equal(items.length, 4, "Codex rollout must hold two turns");
    assert.equal(items[0].type, "response_item");
    assert.equal(items[0].payload.type, "message");
    assert.equal(items[0].payload.role, "user");
    assert.equal(items[0].payload.content[0].type, "input_text");
    assert.equal(items[0].payload.content[0].text, "E2E import hello 4");
    assert.equal(items[1].payload.role, "assistant");
    assert.equal(items[1].payload.content[0].type, "output_text");
    assert.equal(items[1].payload.content[0].text, "E2E imported answer 4");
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

  const agyShim = path.join(binDir, "agy");
  assert.ok(existsSync(agyShim), "missing agy shim");
  assert.notEqual(
    statSync(agyShim).mode & 0o111,
    0,
    "agy shim is not executable",
  );
  const agyContent = readFileSync(agyShim, "utf8");
  assert.ok(
    agyContent.split("\n")[0] === `#!${process.execPath}` ||
      agyContent.split("\n")[0] === "#!/usr/bin/env node",
    "agy shim must start with a node shebang pointing at process.execPath or env node",
  );
  const agySyntax = spawnSync(process.execPath, ["--check", agyShim], {
    encoding: "utf8",
  });
  assert.equal(agySyntax.status, 0, `agy shim syntax: ${agySyntax.stderr}`);
  const agyVersion = spawnSync(agyShim, ["--version"], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
  });
  assert.equal(agyVersion.status, 0, agyVersion.stderr);
  assert.match(agyVersion.stdout, /\d+\.\d+\.\d+/);
  const agyModels = spawnSync(agyShim, ["models"], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
  });
  assert.equal(agyModels.status, 0, agyModels.stderr);
  assert.match(agyModels.stdout, /gemini-4-neon/);
  const agyUsage = spawnSync(agyShim, ["usage", "--json"], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
  });
  assert.equal(agyUsage.status, 0, agyUsage.stderr);
  const quota = JSON.parse(agyUsage.stdout);
  assert.equal(quota.command.name, "usage");
  assert.equal(quota.command.data.groups.length, 2);
  const gemini = quota.command.data.groups.find(
    (group) => group.name === "Gemini Models",
  );
  const claudeAndGpt = quota.command.data.groups.find(
    (group) => group.name === "Claude and GPT models",
  );
  assert.ok(gemini && claudeAndGpt, "agy usage must return both quota groups");
  const geminiWeekly = gemini.buckets.find(
    (bucket) => bucket.window === "weekly",
  );
  const geminiFiveHour = gemini.buckets.find(
    (bucket) => bucket.window === "5h",
  );
  const thirdPartyWeekly = claudeAndGpt.buckets.find(
    (bucket) => bucket.window === "weekly",
  );
  const thirdPartyFiveHour = claudeAndGpt.buckets.find(
    (bucket) => bucket.window === "5h",
  );
  assert.equal(geminiWeekly?.remaining_fraction, 0.86);
  assert.equal(geminiFiveHour?.remaining_fraction, 0.64);
  assert.equal(thirdPartyWeekly?.remaining_fraction, 0.97);
  assert.equal(thirdPartyFiveHour?.remaining_fraction, 1);
  for (const bucket of [
    geminiWeekly,
    geminiFiveHour,
    thirdPartyWeekly,
    thirdPartyFiveHour,
  ]) {
    assert.ok(bucket, "agy usage bucket missing");
    assert.ok(
      Number.isFinite(Date.parse(bucket.reset_time)) &&
        Date.parse(bucket.reset_time) > Date.now(),
      `agy usage reset_time must be a future ISO timestamp for ${bucket.id}`,
    );
  }

  const claudeUsage = spawnSync(
    path.join(binDir, "claude"),
    ["-p", "/usage", "--output-format", "json", "--setting-sources", ""],
    { cwd: repoRoot, env, encoding: "utf8" },
  );
  assert.equal(claudeUsage.status, 0, claudeUsage.stderr);
  const claudeQuota = JSON.parse(claudeUsage.stdout);
  assert.equal(claudeQuota.type, "result");
  assert.equal(claudeQuota.subtype, "success");
  assert.equal(claudeQuota.local_command, "usage");
  assert.equal(claudeQuota.is_error, false);
  assert.equal(claudeQuota.num_turns, 0);
  assert.match(claudeQuota.result, /Current session\n41% used/);
  assert.match(claudeQuota.result, /Current week \(all models\)\n62% used/);
  const claudeVersion = spawnSync(path.join(binDir, "claude"), ["--version"], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
  });
  assert.equal(claudeVersion.status, 0, claudeVersion.stderr);
  assert.match(
    claudeVersion.stdout,
    /"type":"system"/,
    "non-usage claude invocations must still pass through to the fixture",
  );
});

test("fake codex app-server answers account/rateLimits/read without breaking initialize", () => {
  const fixture = path.join(
    REPO_ROOT,
    "crates",
    "braid-adapters",
    "tests",
    "fixtures",
    "fake_codex_app_server.mjs",
  );
  const input = `${[
    JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {},
    }),
    JSON.stringify({
      jsonrpc: "2.0",
      id: 2,
      method: "account/rateLimits/read",
      params: null,
    }),
    JSON.stringify({
      jsonrpc: "2.0",
      id: 3,
      method: "account/rateLimits/read",
      params: { accountId: null },
    }),
  ].join("\n")}\n`;
  const result = spawnSync(process.execPath, [fixture], {
    input,
    encoding: "utf8",
    timeout: 10_000,
  });
  assert.equal(result.status, 0, result.stderr);
  const frames = result.stdout
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
  const initialized = frames.find((frame) => frame.id === 1);
  assert.equal(initialized?.result?.userAgent, "fake-codex");
  const nowSec = Math.floor(Date.now() / 1000);
  for (const id of [2, 3]) {
    const frame = frames.find((candidate) => candidate.id === id);
    assert.ok(frame, `missing account/rateLimits/read response ${id}`);
    const { rateLimits, rateLimitsByLimitId } = frame.result;
    assert.equal(rateLimits.limitId, "codex");
    assert.equal(rateLimits.planType, "plus");
    assert.equal(rateLimits.primary.usedPercent, 16);
    assert.equal(rateLimits.primary.windowDurationMins, 300);
    assert.equal(rateLimits.secondary.usedPercent, 22);
    assert.equal(rateLimits.secondary.windowDurationMins, 10080);
    assert.ok(rateLimits.primary.resetsAt > nowSec);
    assert.ok(rateLimits.secondary.resetsAt > nowSec);
    assert.deepEqual(rateLimitsByLimitId.codex, rateLimits);
    assert.equal(typeof rateLimits.credits, "object");
  }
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
