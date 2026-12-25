import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import electronIpcContract from "../rules/electron-ipc-contract.js";

const sourceRoot = path.resolve(import.meta.dirname, "../..");

function utcDate(offsetDays) {
  return new Date(Date.now() + offsetDays * 86400000)
    .toISOString()
    .slice(0, 10);
}

function ruleEntry(id, extra = {}) {
  return {
    id,
    kind: "rule",
    tier: "fast",
    module: `checks/rules/${id}.js`,
    covers: "synthetic rule coverage",
    blind: "No other check is exercised in this fixture.",
    owner: "backend",
    invariant: "The rule reports bad-marker whenever a file contains BAD.",
    review_by: utcDate(30),
    ...extra,
  };
}

function commandEntry(id, command, extra = {}) {
  return {
    id,
    kind: "command",
    tier: "fast",
    command,
    covers: "synthetic command coverage",
    blind: "No other check is exercised in this fixture.",
    owner: "backend",
    invariant: "The command exits non-zero when a defect is present.",
    review_by: utcDate(30),
    ...extra,
  };
}

const SAMPLE_RULE_SOURCE = [
  'import fs from "node:fs";',
  'import path from "node:path";',
  "export default async function run({ root }) {",
  '  const file = path.join(root, "input.txt");',
  "  const text = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';",
  '  if (text.includes("BAD")) {',
  '    return { ok: false, findings: [{ code: "bad-marker", path: "input.txt", line: 1, message: "found BAD" }] };',
  "  }",
  "  return { ok: true, findings: [] };",
  "}",
  "",
].join("\n");

const NOOP_RULE_SOURCE = [
  "export default async function run() {",
  "  return { ok: true, findings: [] };",
  "}",
  "",
].join("\n");

function suiteFixture(
  t,
  { checks, rules = {}, fixtures = {}, incidents = {} },
) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "braid-check-suite-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));

  fs.mkdirSync(path.join(root, "scripts"), { recursive: true });
  fs.cpSync(
    path.join(sourceRoot, "scripts", "check-suite.js"),
    path.join(root, "scripts", "check-suite.js"),
  );
  fs.cpSync(
    path.join(sourceRoot, "scripts", "lib", "check-util.js"),
    path.join(root, "scripts", "lib", "check-util.js"),
  );

  fs.mkdirSync(path.join(root, "checks"), { recursive: true });
  fs.writeFileSync(
    path.join(root, "checks", "registry.json"),
    JSON.stringify({ checks }, null, 2),
  );

  for (const [id, source] of Object.entries(rules)) {
    const file = path.join(root, "checks", "rules", `${id}.js`);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, source);
  }

  for (const [id, cases] of Object.entries(fixtures)) {
    const file = path.join(root, "checks", "fixtures", id, "cases.json");
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, JSON.stringify({ cases }, null, 2));
  }

  for (const [slug, incident] of Object.entries(incidents)) {
    const file = path.join(root, "checks", "incidents", slug, "case.json");
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, JSON.stringify(incident, null, 2));
  }

  return {
    root,
    run() {
      return spawnSync(process.execPath, ["scripts/check-suite.js"], {
        cwd: root,
        encoding: "utf8",
      });
    },
  };
}

function combined(result) {
  return `${result.stdout ?? ""}${result.stderr ?? ""}`;
}

test("tampering an active rule bad fixture to pass exits 1 and names the rule and case", (t) => {
  const ruleId = "sample-rule";
  const caseName = "bad input fails";
  const app = suiteFixture(t, {
    checks: [ruleEntry(ruleId)],
    rules: { [ruleId]: SAMPLE_RULE_SOURCE },
    fixtures: {
      [ruleId]: [
        {
          name: "clean input passes",
          files: { "input.txt": "GOOD\n" },
          expect: { exit: 0, findings: [] },
        },
        {
          name: caseName,
          files: { "input.txt": "TAMPERED_TO_PASS\n" },
          expect: { exit: 1, findings: ["bad-marker"] },
        },
      ],
    },
  });

  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 1, output);
  assert.ok(output.includes(ruleId), `expected output to name ${ruleId}`);
  assert.ok(output.includes(caseName), `expected output to name ${caseName}`);
});

test("disabling or removing a rule causes its incident replay to exit 1", (t) => {
  const ruleId = "sample-rule";
  const incidentName = "escaped bad marker";

  const gutted = suiteFixture(t, {
    checks: [ruleEntry(ruleId)],
    rules: { [ruleId]: NOOP_RULE_SOURCE },
    fixtures: {
      [ruleId]: [
        {
          name: "clean input passes",
          files: { "input.txt": "GOOD\n" },
          expect: { exit: 0, findings: [] },
        },
        {
          name: "bad input fails",
          files: { "input.txt": "BAD\n" },
          expect: { exit: 1, findings: ["bad-marker"] },
        },
      ],
    },
    incidents: {
      "2026-11-27-escaped-bad": {
        name: incidentName,
        check: ruleId,
        files: { "input.txt": "BAD\n" },
        expect: { findings: ["bad-marker"] },
      },
    },
  });

  const guttedResult = gutted.run();
  const guttedOutput = combined(guttedResult);
  assert.equal(guttedResult.status, 1, guttedOutput);
  assert.ok(
    guttedOutput.includes(incidentName),
    `expected output to name ${incidentName}`,
  );

  const removed = suiteFixture(t, {
    checks: [],
    incidents: {
      "2026-11-27-escaped-bad": {
        name: incidentName,
        check: ruleId,
        files: { "input.txt": "BAD\n" },
        expect: { findings: ["bad-marker"] },
      },
    },
  });

  const removedResult = removed.run();
  const removedOutput = combined(removedResult);
  assert.equal(removedResult.status, 1, removedOutput);
  assert.ok(
    removedOutput.includes(ruleId),
    `expected output to name removed check ${ruleId}`,
  );
});

test("a frozen check and its incident report FROZEN and do not fail the suite", (t) => {
  const ruleId = "frozen-rule";
  const incidentName = "frozen incident";
  const app = suiteFixture(t, {
    checks: [ruleEntry(ruleId, { frozen_until: utcDate(1) })],
    rules: {
      [ruleId]: 'throw new Error("frozen rule must never be imported");\n',
    },
    fixtures: {
      [ruleId]: [
        {
          name: "would fail if executed",
          files: { "input.txt": "GOOD\n" },
          expect: { exit: 1, findings: ["bad-marker"] },
        },
      ],
    },
    incidents: {
      "2026-11-27-frozen-incident": {
        name: incidentName,
        check: ruleId,
        files: { "input.txt": "BAD\n" },
        expect: { findings: ["bad-marker"] },
      },
    },
  });

  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 0, output);
  assert.ok(
    output.includes(`FROZEN ${ruleId} (frozen until`),
    `expected FROZEN check line: ${output}`,
  );
  assert.ok(
    output.includes(`FROZEN ${ruleId} (incident ${incidentName})`),
    `expected FROZEN incident line: ${output}`,
  );
});

test("command incidents pass when expect.exit matches and fail on mismatch", (t) => {
  const checkId = "command-gate";
  const incidentName = "command detects defect";
  const checkScript =
    'const fs = require("node:fs"); process.exit(fs.readFileSync("flag.txt", "utf8").includes("FAIL") ? 1 : 0);';

  const matching = suiteFixture(t, {
    checks: [commandEntry(checkId, [process.execPath, "-e", checkScript])],
    incidents: {
      "2026-11-27-command-defect": {
        name: incidentName,
        check: checkId,
        files: { "flag.txt": "FAIL\n" },
        expect: { exit: 1 },
      },
    },
  });

  const matchingResult = matching.run();
  const matchingOutput = combined(matchingResult);
  assert.equal(matchingResult.status, 0, matchingOutput);
  assert.ok(
    matchingOutput.includes(`PASS   ${checkId} / incident ${incidentName}`),
    matchingOutput,
  );

  const mismatched = suiteFixture(t, {
    checks: [commandEntry(checkId, [process.execPath, "-e", checkScript])],
    incidents: {
      "2026-11-27-command-defect": {
        name: incidentName,
        check: checkId,
        files: { "flag.txt": "OK\n" },
        expect: { exit: 1 },
      },
    },
  });

  const mismatchedResult = mismatched.run();
  const mismatchedOutput = combined(mismatchedResult);
  assert.equal(mismatchedResult.status, 1, mismatchedOutput);
  assert.ok(mismatchedOutput.includes(checkId), mismatchedOutput);
  assert.ok(mismatchedOutput.includes(incidentName), mismatchedOutput);
  assert.ok(
    mismatchedOutput.includes("exit 0 != expected 1"),
    mismatchedOutput,
  );

  const invalidZeroExit = suiteFixture(t, {
    checks: [commandEntry(checkId, [process.execPath, "-e", checkScript])],
    incidents: {
      "2026-11-27-invalid-zero": {
        name: "zero exit is invalid for an incident",
        check: checkId,
        files: { "flag.txt": "OK\n" },
        expect: { exit: 0 },
      },
    },
  });

  const zeroResult = invalidZeroExit.run();
  assert.equal(zeroResult.status, 1, combined(zeroResult));
});

test("electron-ipc-contract records blind spots for dynamic channels and dynamic bridge access", async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "braid-ipc-blindspots-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));

  fs.mkdirSync(path.join(root, "desktop", "electron"), { recursive: true });
  fs.mkdirSync(path.join(root, "src", "platform"), { recursive: true });

  fs.writeFileSync(
    path.join(root, "desktop", "electron", "preload.cts"),
    [
      'const { contextBridge, ipcRenderer } = require("electron");',
      "const bridge = {",
      '  alpha: () => ipcRenderer.invoke("braid:alpha"),',
      "};",
      'contextBridge.exposeInMainWorld("braidDesktop", bridge);',
      "export function dynamic(name: string) {",
      "  return ipcRenderer.invoke(name);",
      "}",
      "",
    ].join("\n"),
  );
  fs.writeFileSync(
    path.join(root, "desktop", "electron", "commands.ts"),
    [
      'import { ipcMain } from "electron";',
      'ipcMain.handle("braid:alpha", () => null);',
      "export function dynamic(name: string) {",
      "  return ipcMain.handle(name, () => null);",
      "}",
      "",
    ].join("\n"),
  );
  fs.writeFileSync(
    path.join(root, "src", "platform", "electron-adapter.ts"),
    [
      "declare function bridge(): Record<string, (...args: unknown[]) => unknown>;",
      "export function calls() {",
      "  return bridge().alpha();",
      "}",
      "export function dynamic(name: string) {",
      "  return (bridge() as any)[name]();",
      "}",
      "",
    ].join("\n"),
  );

  const result = await electronIpcContract({ root, changedFiles: null });
  assert.equal(result.ok, true);
  assert.deepEqual(result.findings, []);
  assert.equal(
    result.blindSpots.length,
    3,
    `expected 3 blind spots, got ${JSON.stringify(result.blindSpots)}`,
  );
  assert.deepEqual(result.blindSpots.map((spot) => spot.path).sort(), [
    "desktop/electron/commands.ts",
    "desktop/electron/preload.cts",
    "src/platform/electron-adapter.ts",
  ]);
});
