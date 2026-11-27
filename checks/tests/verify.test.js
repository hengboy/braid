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

function cleanGitEnv(extra = {}) {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith("GIT_")) {
      delete env[key];
    }
  }
  return { ...env, ...extra };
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
        env: cleanGitEnv(),
      });
    },
    runWithEnv(env, ...args) {
      return spawnSync(process.execPath, ["scripts/verify.js", ...args], {
        cwd: root,
        encoding: "utf8",
        env: cleanGitEnv(env),
      });
    },
  };
}

function ruleCheck(id, modulePath, extra = {}) {
  return {
    id,
    kind: "rule",
    tier: "fast",
    module: modulePath,
    covers: "rule runner behavior",
    blind: "No other check is exercised in this fixture.",
    owner: "test",
    invariant: "The fixture rule produces the same result on every run.",
    review_by: utcDate(30),
    ...extra,
  };
}

function writeRule(root, name, source) {
  const rulesDir = path.join(root, "checks", "rules");
  fs.mkdirSync(rulesDir, { recursive: true });
  const relative = path.posix.join("checks/rules", name);
  fs.writeFileSync(path.join(root, relative), source);
  return relative;
}

function git(repo, ...args) {
  const result = spawnSync("git", args, {
    cwd: repo,
    encoding: "utf8",
    env: cleanGitEnv(),
  });
  assert.equal(result.status, 0, `git ${args.join(" ")}: ${combined(result)}`);
}

function initGitRepo(repo) {
  git(repo, "init", "-q");
  git(repo, "config", "user.email", "verify@example.invalid");
  git(repo, "config", "user.name", "Verify Fixture");
  git(repo, "add", ".");
  git(repo, "-c", "commit.gpgsign=false", "commit", "-q", "-m", "初始提交");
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
  assert.equal(record.blindSpots, 0);
});

test("a noisy failing command reports exactly 80 trailing output lines by default", (t) => {
  const id = "noisy-check";
  const script =
    "for (let i = 0; i < 500; i += 1) console.log('LINE ' + i); process.exitCode = 1;";
  const app = fixture(t, [commandCheck(id, [process.execPath, "-e", script])]);
  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 1, output.slice(0, 4000));
  assert.ok(output.includes(id), `expected output to name ${id}`);
  assert.ok(
    output.includes("output (last 80 lines):"),
    "expected failure header to announce 80 lines",
  );
  const emitted = output
    .split("\n")
    .filter((line) => /^ {4}LINE \d+$/.test(line));
  assert.equal(
    emitted.length,
    80,
    `expected 80 LINE lines, got ${emitted.length}`,
  );
  assert.equal(emitted[0], "    LINE 420");
  assert.equal(emitted[emitted.length - 1], "    LINE 499");
});

test("--tail caps failure output to the requested line count", (t) => {
  const id = "tail-check";
  const script =
    "for (let i = 0; i < 20; i += 1) console.log('LINE ' + i); process.exitCode = 1;";
  const app = fixture(t, [commandCheck(id, [process.execPath, "-e", script])]);
  const result = app.run("--tail", "5");
  const output = combined(result);
  assert.equal(result.status, 1, output);
  assert.ok(
    output.includes("output (last 5 lines):"),
    "expected failure header to announce 5 lines",
  );
  const emitted = output
    .split("\n")
    .filter((line) => /^ {4}LINE \d+$/.test(line));
  assert.equal(
    emitted.length,
    5,
    `expected 5 LINE lines, got ${emitted.length}`,
  );
  assert.equal(emitted[0], "    LINE 15");
  assert.equal(emitted[emitted.length - 1], "    LINE 19");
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

test("--fast runs only fast-tier checks and never spawns full-tier commands", (t) => {
  const app = fixture(t, (root) => {
    const fullMarker = path.join(root, "full-ran");
    return [
      commandCheck("fast-check", [process.execPath, "-e", "process.exit(0)"], {
        tier: "fast",
      }),
      commandCheck(
        "full-check",
        [
          process.execPath,
          "-e",
          `require('node:fs').writeFileSync(${JSON.stringify(fullMarker)}, 'x')`,
        ],
        { tier: "full" },
      ),
    ];
  });

  const result = app.run("--fast");
  const output = combined(result);
  assert.equal(result.status, 0, output);
  assert.ok(output.includes("fast-check"), "expected fast check to run");
  assert.equal(
    output.includes("full-check"),
    false,
    "full check must not appear in --fast output",
  );
  assert.equal(
    fs.existsSync(path.join(app.root, "full-ran")),
    false,
    "--fast must never spawn full-tier commands",
  );
});

test("--diff passes changedFiles only to rules declaring diff: true", (t) => {
  const app = fixture(t, (root) => {
    const scopedMarker = path.join(root, "scoped-rule.json");
    const unscopedMarker = path.join(root, "unscoped-rule.json");
    const scopedModule = writeRule(
      root,
      "scoped.js",
      [
        'import fs from "node:fs";',
        "export default function scoped(context) {",
        `  fs.writeFileSync(${JSON.stringify(scopedMarker)}, JSON.stringify(context));`,
        "  return { ok: true };",
        "}",
        "",
      ].join("\n"),
    );
    const unscopedModule = writeRule(
      root,
      "unscoped.js",
      [
        'import fs from "node:fs";',
        "export default function unscoped(context) {",
        `  fs.writeFileSync(${JSON.stringify(unscopedMarker)}, JSON.stringify(context));`,
        "  return { ok: true };",
        "}",
        "",
      ].join("\n"),
    );
    fs.writeFileSync(path.join(root, "tracked.txt"), "initial\n");
    return [
      ruleCheck("scoped-rule", scopedModule, { diff: true }),
      ruleCheck("unscoped-rule", unscopedModule),
    ];
  });

  initGitRepo(app.root);
  fs.writeFileSync(path.join(app.root, "tracked.txt"), "modified\n");
  fs.writeFileSync(path.join(app.root, "untracked.txt"), "new\n");

  const result = app.run("--diff");
  assert.equal(result.status, 0, combined(result));

  const scopedContext = JSON.parse(
    fs.readFileSync(path.join(app.root, "scoped-rule.json"), "utf8"),
  );
  const unscopedContext = JSON.parse(
    fs.readFileSync(path.join(app.root, "unscoped-rule.json"), "utf8"),
  );
  assert.deepEqual(scopedContext.changedFiles, [
    "tracked.txt",
    "untracked.txt",
  ]);
  assert.equal(
    unscopedContext.changedFiles,
    null,
    "a rule without diff: true must receive null changedFiles",
  );
});

test("blindSpots trigger WARN output and JSON count, and fail when exceeding max_blind_spots", (t) => {
  const app = fixture(t, (root) => {
    const warnModule = writeRule(
      root,
      "warn-blind.js",
      [
        "export default function warnBlind() {",
        "  return {",
        "    ok: true,",
        '    blindSpots: [{ path: "src/a.ts", line: 10, message: "dynamic invoke" }],',
        "  };",
        "}",
        "",
      ].join("\n"),
    );
    const limitPassModule = writeRule(
      root,
      "limit-pass.js",
      [
        "export default function limitPass() {",
        "  return {",
        "    ok: true,",
        '    blindSpots: ["dynamic at src/ok.ts:4"],',
        "  };",
        "}",
        "",
      ].join("\n"),
    );
    const limitFailModule = writeRule(
      root,
      "limit-fail.js",
      [
        "export default function limitFail() {",
        "  return {",
        "    ok: true,",
        "    blindSpots: [",
        '      { path: "src/a.ts", line: 10, message: "dynamic invoke A" },',
        '      { path: "src/b.ts", line: 20, message: "dynamic invoke B" },',
        "    ],",
        "  };",
        "}",
        "",
      ].join("\n"),
    );
    return [
      ruleCheck("warn-blind", warnModule),
      ruleCheck("limit-pass", limitPassModule, { max_blind_spots: 1 }),
      ruleCheck("limit-fail", limitFailModule, { max_blind_spots: 1 }),
    ];
  });

  const warnText = app.run("--only", "warn-blind,limit-pass");
  const warnOutput = combined(warnText);
  assert.equal(warnText.status, 0, warnOutput);
  assert.ok(
    warnOutput.includes("WARN   warn-blind: 1 blind spot(s)"),
    `expected WARN line for warn-blind, got:\n${warnOutput}`,
  );
  assert.ok(
    warnOutput.includes("WARN   limit-pass: 1 blind spot(s)"),
    `expected WARN line for limit-pass, got:\n${warnOutput}`,
  );

  const warnJson = app.run("--only", "warn-blind,limit-pass", "--json");
  assert.equal(warnJson.status, 0, combined(warnJson));
  const warnReport = JSON.parse(warnJson.stdout);
  assert.equal(warnReport.ok, true);
  assert.equal(warnReport.checks[0].blindSpots, 1);
  assert.equal(warnReport.checks[1].blindSpots, 1);

  const failText = app.run("--only", "limit-fail");
  const failOutput = combined(failText);
  assert.equal(failText.status, 1, failOutput);
  assert.ok(failOutput.includes("FAIL   limit-fail"), failOutput);
  assert.ok(
    failOutput.includes("blind spots exceeded limit (2 > 1)"),
    failOutput,
  );
  assert.ok(failOutput.includes("dynamic invoke A"), failOutput);
  assert.ok(failOutput.includes("dynamic invoke B"), failOutput);
  assert.ok(
    failOutput.includes("WARN   limit-fail: 2 blind spot(s)"),
    failOutput,
  );

  const failJson = app.run("--only", "limit-fail", "--json");
  assert.equal(failJson.status, 1, combined(failJson));
  const failReport = JSON.parse(failJson.stdout);
  assert.equal(failReport.ok, false);
  assert.equal(failReport.checks[0].status, "failed");
  assert.equal(failReport.checks[0].blindSpots, 2);
});

test("an invalid max_blind_spots registry field exits 2", (t) => {
  const app = fixture(t, (root) => {
    const mod = writeRule(
      root,
      "ok.js",
      "export default function ok() { return { ok: true }; }\n",
    );
    return [ruleCheck("bad-limit", mod, { max_blind_spots: -1 })];
  });

  const result = app.run();
  assert.equal(result.status, 2, combined(result));
  assert.match(combined(result), /max_blind_spots/);
});

test("a throwing rule exits 1 and reports the thrown error", (t) => {
  const app = fixture(t, (root) => {
    const mod = writeRule(
      root,
      "throws.js",
      'export default function boom() { throw new Error("rule exploded"); }\n',
    );
    return [ruleCheck("throwing-rule", mod)];
  });

  const result = app.run();
  const output = combined(result);
  assert.equal(result.status, 1, output);
  assert.ok(output.includes("throwing-rule"), output);
  assert.ok(output.includes("rule exploded"), output);
});

test("an invalid --diff-base exits 2", (t) => {
  const app = fixture(t, [
    commandCheck("ok-check", [process.execPath, "-e", "process.exit(0)"]),
  ]);
  initGitRepo(app.root);

  const result = app.run("--diff-base", "nonexistent-ref-for-test");
  const output = combined(result);
  assert.equal(result.status, 2, output);
  assert.match(output, /diff input unavailable/);
});

test("unavailable git executable exits 2 under --diff", (t) => {
  const app = fixture(t, [
    commandCheck("ok-check", [process.execPath, "-e", "process.exit(0)"]),
  ]);

  const result = app.runWithEnv({ PATH: "" }, "--diff");
  const output = combined(result);
  assert.equal(result.status, 2, output);
  assert.match(output, /git executable not found/);
});

test("--keep-going continues running subsequent checks after the first failure", (t) => {
  const app = fixture(t, (root) => {
    const marker = path.join(root, "second-ran");
    return [
      commandCheck("first-fail", [process.execPath, "-e", "process.exit(1)"]),
      commandCheck("second-pass", [
        process.execPath,
        "-e",
        `require('node:fs').writeFileSync(${JSON.stringify(marker)}, 'ok')`,
      ]),
    ];
  });

  const stopEarly = app.run();
  assert.equal(stopEarly.status, 1, combined(stopEarly));
  assert.equal(
    fs.existsSync(path.join(app.root, "second-ran")),
    false,
    "default mode must stop at the first failure",
  );

  const keepGoing = app.run("--keep-going");
  const output = combined(keepGoing);
  assert.equal(keepGoing.status, 1, output);
  assert.equal(
    fs.existsSync(path.join(app.root, "second-ran")),
    true,
    "--keep-going must execute checks after a failure",
  );
  assert.ok(output.includes("FAIL   first-fail"), output);
  assert.ok(output.includes("PASS   second-pass"), output);
  assert.ok(output.includes("1 passed, 1 failed"), output);
});
