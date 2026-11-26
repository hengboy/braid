import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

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
    covers: "runner behavior",
    blind: "No other check is exercised in this fixture.",
    owner: "test",
    invariant: "The fixture produces the same result on every run.",
    review_by: utcDate(30),
    ...extra,
  };
}

function fixture(t, entries) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "braid-verify-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));

  fs.mkdirSync(path.join(root, "scripts"), { recursive: true });
  const runnerSource = path.join(sourceRoot, "scripts", "verify.js");
  const libSource = path.join(sourceRoot, "scripts", "lib");
  // Absent sources stay absent so the public entry point itself reports the failure.
  if (fs.existsSync(runnerSource)) {
    fs.cpSync(runnerSource, path.join(root, "scripts", "verify.js"));
  }
  if (fs.existsSync(libSource)) {
    fs.cpSync(libSource, path.join(root, "scripts", "lib"), {
      recursive: true,
    });
  }

  fs.mkdirSync(path.join(root, "checks"), { recursive: true });
  fs.writeFileSync(
    path.join(root, "checks", "registry.json"),
    JSON.stringify({
      checks: typeof entries === "function" ? entries(root) : entries,
    }),
  );

  return {
    root,
    run(...args) {
      return spawnSync(process.execPath, ["scripts/verify.js", ...args], {
        cwd: root,
        encoding: "utf8",
      });
    },
  };
}

function combined(result) {
  return `${result.stdout ?? ""}${result.stderr ?? ""}`;
}

test("a failing command exits 1 and names the check id", (t) => {
  const id = "failing-check";
  const app = fixture(t, [
    commandCheck(id, [process.execPath, "-e", "process.exit(3)"]),
  ]);
  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 1, output);
  assert.ok(output.includes(id), `expected output to name ${id}`);
});

test("an unknown flag exits 2", (t) => {
  const app = fixture(t, [
    commandCheck("passing-check", [process.execPath, "-e", "process.exit(0)"]),
  ]);
  const result = app.run("--nope");
  assert.equal(result.status, 2, combined(result));
});

test("a frozen check reports frozen and never spawns its command", (t) => {
  const id = "frozen-check";
  const app = fixture(t, (root) => {
    const marker = path.join(root, "frozen-marker");
    return [
      commandCheck(
        id,
        [
          process.execPath,
          "-e",
          `require('node:fs').writeFileSync(${JSON.stringify(marker)}, 'x')`,
        ],
        { frozen_until: utcDate(1) },
      ),
    ];
  });
  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 0, output);
  assert.ok(output.includes(id), `expected output to name ${id}`);
  assert.match(output, /frozen/i, "expected output to report frozen");
  assert.equal(
    fs.existsSync(path.join(app.root, "frozen-marker")),
    false,
    "a frozen check must not spawn its command",
  );
});

test("a frozen check ending today reports frozen and never spawns its command", (t) => {
  const id = "frozen-today-check";
  const app = fixture(t, (root) => {
    const marker = path.join(root, "frozen-today-marker");
    return [
      commandCheck(
        id,
        [
          process.execPath,
          "-e",
          `require('node:fs').writeFileSync(${JSON.stringify(marker)}, 'x')`,
        ],
        { frozen_until: utcDate(0) },
      ),
    ];
  });
  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 0, output);
  assert.ok(output.includes(id), `expected output to name ${id}`);
  assert.match(output, /frozen/i, "expected output to report frozen");
  assert.equal(
    fs.existsSync(path.join(app.root, "frozen-today-marker")),
    false,
    "a check frozen through today must not spawn its command",
  );
});

test("a missing executable exits 1 and names the check id", (t) => {
  const id = "missing-tool-check";
  const app = fixture(t, [
    commandCheck(id, ["braid-verify-tool-that-does-not-exist"]),
  ]);
  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 1, output);
  assert.ok(output.includes(id), `expected output to name ${id}`);
});

test("--json emits one structured record for a passing check", (t) => {
  const id = "json-passing-check";
  const app = fixture(t, [
    commandCheck(id, [process.execPath, "-e", "process.exit(0)"]),
  ]);
  const result = app.run("--json");
  assert.equal(result.status, 0, combined(result));

  const report = JSON.parse(result.stdout);
  assert.ok(
    report !== null && typeof report === "object" && !Array.isArray(report),
    "expected one JSON object",
  );
  assert.equal(report.ok, true);
  assert.ok(Array.isArray(report.checks), "expected a checks array");
  assert.equal(report.checks.length, 1);
  const [record] = report.checks;
  assert.equal(record.id, id);
  assert.equal(record.status, "passed");
  assert.equal(typeof record.durationMs, "number");
  assert.ok(
    Number.isFinite(record.durationMs),
    "expected a numeric durationMs",
  );
  assert.equal(record.exitCode, 0);
});

test("a noisy failing command reports at most 80 output lines", (t) => {
  const id = "noisy-check";
  const script =
    "for (let i = 0; i < 500; i += 1) console.log('LINE ' + i); process.exit(1);";
  const app = fixture(t, [commandCheck(id, [process.execPath, "-e", script])]);
  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 1, output.slice(0, 4000));
  assert.ok(output.includes(id), `expected output to name ${id}`);
  const emitted = output
    .split("\n")
    .filter((line) => line.includes("LINE ")).length;
  assert.ok(emitted > 0, "expected a bounded tail of the command output");
  assert.ok(emitted <= 80, `expected at most 80 LINE lines, got ${emitted}`);
});

test("a rule receives null changedFiles when no diff scope is requested", (t) => {
  const app = fixture(t, (root) => {
    const marker = path.join(root, "rule-context.json");
    const rulesDir = path.join(root, "checks", "rules");
    fs.mkdirSync(rulesDir, { recursive: true });
    fs.writeFileSync(
      path.join(rulesDir, "probe.js"),
      [
        'import fs from "node:fs";',
        "export default function probe(context) {",
        `  fs.writeFileSync(${JSON.stringify(marker)}, JSON.stringify(context));`,
        "  return { ok: true };",
        "}",
        "",
      ].join("\n"),
    );
    return [
      {
        id: "rule-context",
        kind: "rule",
        tier: "fast",
        module: "checks/rules/probe.js",
        covers: "rule context probe",
        blind: "test fixture",
        owner: "test",
        invariant: "rules receive the unmodified diff context",
        review_by: "2099-12-31",
      },
    ];
  });

  const result = app.run();
  assert.equal(result.status, 0, combined(result));

  const context = JSON.parse(
    fs.readFileSync(path.join(app.root, "rule-context.json"), "utf8"),
  );
  assert.equal(
    context.changedFiles,
    null,
    "plain verify passes no diff scope to rules",
  );
  assert.equal(
    fs.realpathSync(context.root),
    fs.realpathSync(app.root),
    "rule root is the fixture root",
  );
});
