import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { validateRegistry } from "../../scripts/check-registry.js";

const TODAY = "2026-11-26";
const CHECK_REGISTRY_SCRIPT = path.resolve(
  import.meta.dirname,
  "../../scripts/check-registry.js",
);

function day(offset) {
  return new Date(Date.parse(`${TODAY}T00:00:00Z`) + offset * 86400000)
    .toISOString()
    .slice(0, 10);
}

function commandCheck(id, extra = {}) {
  return {
    id,
    kind: "command",
    tier: "fast",
    command: ["node", "-e", "process.exit(0)"],
    covers: "command execution",
    blind: "Does not inspect any file.",
    owner: "backend",
    invariant: "The fixture command exits zero.",
    review_by: day(30),
    ...extra,
  };
}

function ruleCheck(id, extra = {}) {
  return {
    id,
    kind: "rule",
    tier: "full",
    module: `checks/rules/${id}.js`,
    covers: "rule execution",
    blind: "Does not execute other checks.",
    owner: "frontend",
    invariant: "The fixture rule reports no finding.",
    review_by: day(30),
    ...extra,
  };
}

function validRegistry() {
  return {
    checks: [
      commandCheck("fast-command", {
        command: ["cargo", "fmt", "--all", "--", "--check"],
      }),
      commandCheck("check-registry", {
        command: ["node", "scripts/check-registry.js"],
      }),
      commandCheck("check-suite", {
        command: ["node", "scripts/check-suite.js"],
      }),
      commandCheck("check-unit-tests", {
        command: ["node", "--test", "checks/tests"],
      }),
      commandCheck("check-docs", {
        command: ["node", "scripts/check-docs.js"],
        owner: "documentation",
      }),
      ruleCheck("rule-with-fixture"),
    ],
  };
}

function validRequired() {
  return {
    required_checks: [
      {
        id: "fast-command",
        kind: "command",
        tier: "fast",
        command: ["cargo", "fmt", "--all", "--", "--check"],
      },
      {
        id: "check-registry",
        kind: "command",
        tier: "fast",
        command: ["node", "scripts/check-registry.js"],
      },
      {
        id: "check-suite",
        kind: "command",
        tier: "fast",
        command: ["node", "scripts/check-suite.js"],
      },
      {
        id: "check-unit-tests",
        kind: "command",
        tier: "fast",
        command: ["node", "--test", "checks/tests"],
      },
      {
        id: "check-docs",
        kind: "command",
        tier: "fast",
        command: ["node", "scripts/check-docs.js"],
      },
      {
        id: "rule-with-fixture",
        kind: "rule",
        tier: "full",
        module: "checks/rules/rule-with-fixture.js",
      },
    ],
    required_unit_tests: [
      "verify.test.js",
      "changed.test.js",
      "registry.test.js",
      "docs.test.js",
      "suite.test.js",
      "suppressions.test.js",
      "inventory.test.js",
    ],
    allowed_owners: ["backend", "frontend", "documentation"],
  };
}

function validPackageJson() {
  return {
    name: "braid",
    scripts: {
      verify: "node scripts/verify.js",
      "verify:fast": "node scripts/verify.js --fast",
      "verify:diff": "node scripts/verify.js --diff",
      "hooks:install": "git config core.hooksPath .githooks",
    },
  };
}

const GOOD_HOOK = [
  "#!/usr/bin/env bash",
  "# Fast-tier verification for every commit.",
  "set -euo pipefail",
  'cd "$(dirname "$0")/.."',
  "pnpm verify:fast",
  "",
].join("\n");

const GOOD_COMMIT_MSG_HOOK = [
  "#!/usr/bin/env bash",
  "set -euo pipefail",
  'cd "$(dirname "$0")/.."',
  'node scripts/check-commit-messages.js --file "$1"',
  "",
].join("\n");

const DISK_FREE_STEP = [
  "      - name: Free disk space",
  "        run: |",
  "          sudo rm -rf /usr/local/lib/android /usr/share/dotnet",
  "          df -h /",
].join("\n");

const GOOD_CI = [
  "name: ci",
  "on:",
  "  push:",
  "  pull_request:",
  "  merge_group:",
  "jobs:",
  "  verify:",
  "    runs-on: ubuntu-latest",
  "    steps:",
  "      - uses: actions/checkout@v4",
  "        with:",
  "          fetch-depth: 0",
  "      - name: Install frontend dependencies",
  "        run: pnpm install --frozen-lockfile",
  "      - uses: dtolnay/rust-toolchain@stable",
  "        with:",
  '          toolchain: "1.94"',
  "          components: clippy, rustfmt",
  DISK_FREE_STEP,
  "      - name: Run verification gate",
  "        run: pnpm verify",
  "",
].join("\n");

const GOOD_CANARY_CI = [
  "name: verify-canary",
  "on:",
  "  push:",
  "  pull_request:",
  "  merge_group:",
  "jobs:",
  "  canary:",
  "    runs-on: ubuntu-latest",
  "    steps:",
  "      - uses: actions/checkout@v4",
  "      - run: cargo fmt --all -- --check",
  "      - run: pnpm exec biome check .",
  "      - run: node scripts/check-registry.js",
  "      - run: node scripts/check-suite.js",
  "      - run: node --test checks/tests",
  "      - run: pnpm build",
  "      - run: cargo test --locked",
  "",
].join("\n");

function fullValidInput() {
  return {
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
    required: validRequired(),
    packageJson: validPackageJson(),
    hookText: GOOD_HOOK,
    hookExecutable: true,
    commitMsgHookText: GOOD_COMMIT_MSG_HOOK,
    commitMsgHookExecutable: true,
    canaryCiText: GOOD_CANARY_CI,
    unitTestFiles: [...validRequired().required_unit_tests],
  };
}

function validate(input) {
  return validateRegistry({ today: TODAY, ...input });
}

function expectErrors(input) {
  const result = validate(input);
  assert.equal(result.ok, false, "expected the registry to be rejected");
  assert.ok(Array.isArray(result.errors), "expected an errors array");
  assert.ok(result.errors.length > 0, "expected at least one error");
  return result.errors;
}

function hasError(errors, predicate, label) {
  assert.ok(errors.some(predicate), `${label}: ${JSON.stringify(errors)}`);
}

function expectValid(input) {
  const result = validate(input);
  assert.deepEqual(result.errors, [], "expected no validation errors");
  assert.equal(result.ok, true);
}

test("a complete hardened configuration passes validation", () => {
  expectValid(fullValidInput());
});

test("omitted optional inputs are skipped cleanly in unit tests", () => {
  expectValid({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
});

test("a missing blind spot names the check and the field", () => {
  const registry = validRegistry();
  delete registry.checks[0].blind;
  const errors = expectErrors({
    registry,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
  hasError(
    errors,
    (error) => error.id === "fast-command" && error.field === "blind",
    "missing blind",
  );
});

test("a duplicated identifier is rejected", () => {
  const registry = validRegistry();
  registry.checks.push({ ...registry.checks[0] });
  const errors = expectErrors({
    registry,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
  hasError(errors, (error) => error.id === "fast-command", "duplicate id");
});

test("required checks reject missing checks, removed meta-checks, and tampered commands or modules", () => {
  const missingOrdinary = fullValidInput();
  missingOrdinary.registry.checks = missingOrdinary.registry.checks.filter(
    (check) => check.id !== "fast-command",
  );
  hasError(
    expectErrors(missingOrdinary),
    (error) => error.id === "fast-command" && error.field === "required",
    "missing required check",
  );

  for (const metaId of [
    "check-registry",
    "check-suite",
    "check-unit-tests",
    "check-docs",
  ]) {
    const missingMeta = fullValidInput();
    missingMeta.registry.checks = missingMeta.registry.checks.filter(
      (check) => check.id !== metaId,
    );
    hasError(
      expectErrors(missingMeta),
      (error) => error.id === metaId && error.field === "required",
      `missing meta-check ${metaId}`,
    );
  }

  const tamperedCommand = fullValidInput();
  tamperedCommand.registry.checks[0].command = ["true"];
  hasError(
    expectErrors(tamperedCommand),
    (error) => error.id === "fast-command" && error.field === "command",
    "tampered command to true",
  );

  const tamperedTier = fullValidInput();
  tamperedTier.registry.checks[0].tier = "full";
  hasError(
    expectErrors(tamperedTier),
    (error) => error.id === "fast-command" && error.field === "tier",
    "tampered tier",
  );

  const tamperedModule = fullValidInput();
  const rule = tamperedModule.registry.checks.find(
    (check) => check.id === "rule-with-fixture",
  );
  rule.module = "checks/rules/noop.js";
  hasError(
    expectErrors(tamperedModule),
    (error) => error.id === "rule-with-fixture" && error.field === "module",
    "tampered rule module",
  );
});

test("owner must belong to allowed_owners", () => {
  const invalidDefault = fullValidInput();
  invalidDefault.required = null;
  invalidDefault.unitTestFiles = null;
  invalidDefault.registry.checks[0].owner = "unlisted";
  hasError(
    expectErrors(invalidDefault),
    (error) => error.id === "fast-command" && error.field === "owner",
    "invalid default owner",
  );

  const invalidCustom = fullValidInput();
  invalidCustom.required.allowed_owners = ["backend", "frontend"];
  hasError(
    expectErrors(invalidCustom),
    (error) => error.id === "check-docs" && error.field === "owner",
    "owner excluded by custom allowed_owners",
  );
});

test("review_by must fall within today through today + 365 days", () => {
  const expired = validRegistry();
  expired.checks[0].review_by = day(-1);
  hasError(
    expectErrors({
      registry: expired,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "fast-command" && error.field === "review_by",
    "expired review",
  );

  const todayValid = validRegistry();
  todayValid.checks[0].review_by = TODAY;
  expectValid({
    registry: todayValid,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });

  const maxValid = validRegistry();
  maxValid.checks[0].review_by = day(365);
  expectValid({
    registry: maxValid,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });

  const tooFar = validRegistry();
  tooFar.checks[0].review_by = day(366);
  hasError(
    expectErrors({
      registry: tooFar,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "fast-command" && error.field === "review_by",
    "review_by beyond 365 days",
  );

  const farFuture = validRegistry();
  farFuture.checks[0].review_by = "2099-12-31";
  hasError(
    expectErrors({
      registry: farFuture,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "fast-command" && error.field === "review_by",
    "review_by 2099-12-31",
  );
});

test("frozen_until enforces date bounds, freeze_reason, and allowed freeze_owner", () => {
  const validToday = validRegistry();
  validToday.checks[0].frozen_until = TODAY;
  validToday.checks[0].freeze_reason = "Waiting for upstream toolchain patch";
  validToday.checks[0].freeze_owner = "backend";
  expectValid({
    registry: validToday,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });

  const validMax = validRegistry();
  validMax.checks[0].frozen_until = day(30);
  validMax.checks[0].freeze_reason = "Temporary freeze during migration";
  validMax.checks[0].freeze_owner = "frontend";
  expectValid({
    registry: validMax,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });

  const expired = validRegistry();
  expired.checks[0].frozen_until = day(-1);
  expired.checks[0].freeze_reason = "Old issue";
  expired.checks[0].freeze_owner = "backend";
  hasError(
    expectErrors({
      registry: expired,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "fast-command" && error.field === "frozen_until",
    "expired freeze",
  );

  const over30Days = validRegistry();
  over30Days.checks[0].frozen_until = day(31);
  over30Days.checks[0].freeze_reason = "Too long";
  over30Days.checks[0].freeze_owner = "backend";
  hasError(
    expectErrors({
      registry: over30Days,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "fast-command" && error.field === "frozen_until",
    "freeze longer than 30 days",
  );

  const missingReason = validRegistry();
  missingReason.checks[0].frozen_until = day(7);
  missingReason.checks[0].freeze_owner = "backend";
  hasError(
    expectErrors({
      registry: missingReason,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "fast-command" && error.field === "freeze_reason",
    "missing freeze_reason",
  );

  const invalidOwner = validRegistry();
  invalidOwner.checks[0].frozen_until = day(7);
  invalidOwner.checks[0].freeze_reason = "Tracked incident";
  invalidOwner.checks[0].freeze_owner = "nobody";
  hasError(
    expectErrors({
      registry: invalidOwner,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "fast-command" && error.field === "freeze_owner",
    "invalid freeze_owner",
  );
});

test("max_blind_spots accepts non-negative integers and rejects invalid values", () => {
  for (const good of [0, 3]) {
    const registry = validRegistry();
    registry.checks[5].max_blind_spots = good;
    expectValid({
      registry,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    });
  }

  for (const bad of [-1, 1.5, "0", null, Number.NaN]) {
    const registry = validRegistry();
    registry.checks[5].max_blind_spots = bad;
    hasError(
      expectErrors({
        registry,
        fixtureIds: ["rule-with-fixture"],
        ciText: GOOD_CI,
      }),
      (error) =>
        error.id === "rule-with-fixture" && error.field === "max_blind_spots",
      `invalid max_blind_spots ${String(bad)}`,
    );
  }
});

test("a command that re-enters the gate names its check", () => {
  const registry = validRegistry();
  registry.checks[0].command = ["pnpm", "verify"];
  const errors = expectErrors({
    registry,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
  hasError(errors, (error) => error.id === "fast-command", "recursive command");
});

test("fixture directories and rule checks must own each other", () => {
  const errors = expectErrors({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture", "orphan"],
    ciText: GOOD_CI,
  });
  hasError(
    errors,
    (error) => error.message.includes("orphan"),
    "unowned fixture directory",
  );

  const missing = expectErrors({
    registry: validRegistry(),
    fixtureIds: [],
    ciText: GOOD_CI,
  });
  hasError(
    missing,
    (error) => error.id === "rule-with-fixture",
    "rule without a fixture directory",
  );
});

test("unitTestFiles rejects empty directory and missing required unit test files", () => {
  const emptyDir = fullValidInput();
  emptyDir.unitTestFiles = [];
  hasError(
    expectErrors(emptyDir),
    (error) => error.field === "unit_tests",
    "empty unit test directory",
  );

  const missingFile = fullValidInput();
  missingFile.unitTestFiles = missingFile.unitTestFiles.filter(
    (name) => name !== "inventory.test.js",
  );
  hasError(
    expectErrors(missingFile),
    (error) =>
      error.field === "unit_tests" &&
      error.message.includes("inventory.test.js"),
    "missing required unit test file",
  );
});

test("package.json script wiring rejects tampered or missing verification scripts", () => {
  for (const scriptName of [
    "verify",
    "verify:fast",
    "verify:diff",
    "hooks:install",
  ]) {
    const tampered = fullValidInput();
    tampered.packageJson.scripts[scriptName] = "true";
    hasError(
      expectErrors(tampered),
      (error) =>
        error.field === "package" && error.message.includes(scriptName),
      `tampered package.json script ${scriptName}`,
    );
  }

  const noScripts = fullValidInput();
  noScripts.packageJson = { name: "braid" };
  hasError(
    expectErrors(noScripts),
    (error) => error.field === "package",
    "missing package.json scripts object",
  );
});

test("pre-commit hook must be executable and invoke pnpm verify:fast outside comments", () => {
  const notExecutable = fullValidInput();
  notExecutable.hookExecutable = false;
  hasError(
    expectErrors(notExecutable),
    (error) => error.field === "hook",
    "non-executable hook",
  );

  const commentedOut = fullValidInput();
  commentedOut.hookText = [
    "#!/usr/bin/env bash",
    "# pnpm verify:fast",
    "exit 0",
  ].join("\n");
  hasError(
    expectErrors(commentedOut),
    (error) => error.field === "hook",
    "commented out verify:fast in hook",
  );

  const echoed = fullValidInput();
  echoed.hookText = '#!/usr/bin/env bash\necho "pnpm verify:fast"\n';
  hasError(
    expectErrors(echoed),
    (error) => error.field === "hook",
    "echoed verify:fast in hook",
  );
});

test("commit-msg hook must be executable and invoke the commit-message checker outside comments", () => {
  const notExecutable = fullValidInput();
  notExecutable.commitMsgHookExecutable = false;
  hasError(
    expectErrors(notExecutable),
    (error) => error.field === "hook",
    "non-executable commit-msg hook",
  );

  const commentedOut = fullValidInput();
  commentedOut.commitMsgHookText = [
    "#!/usr/bin/env bash",
    "# scripts/check-commit-messages.js",
    "exit 0",
  ].join("\n");
  hasError(
    expectErrors(commentedOut),
    (error) => error.field === "hook",
    "commented out commit-message checker in hook",
  );

  const missingFile = fullValidInput();
  missingFile.commitMsgHookText = "";
  hasError(
    expectErrors(missingFile),
    (error) => error.field === "hook",
    "empty commit-msg hook",
  );
});

test("CI checkout must fetch full history for the commit-message range", () => {
  const shallow = fullValidInput();
  shallow.ciText = GOOD_CI.replace(
    "        with:\n          fetch-depth: 0\n",
    "",
  );
  hasError(
    expectErrors(shallow),
    (error) => error.field === "ci",
    "shallow checkout without fetch-depth",
  );
});

test("CI workflow validates triggers, rust-toolchain components, local actions, and bypasses", () => {
  const missingMergeGroup = GOOD_CI.replace(
    "  merge_group:",
    "  # merge_group:",
  );
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: missingMergeGroup,
    }),
    (error) => error.field === "ci" && error.message.includes("merge_group"),
    "missing merge_group trigger",
  );

  const inlineTriggersCi = GOOD_CI.replace(
    "on:\n  push:\n  pull_request:\n  merge_group:",
    "on: [push, pull_request, merge_group]",
  );
  expectValid({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: inlineTriggersCi,
  });

  const missingComponents = GOOD_CI.replace(
    "          components: clippy, rustfmt\n",
    "",
  );
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: missingComponents,
    }),
    (error) => error.field === "ci" && error.message.includes("rustfmt"),
    "missing rust-toolchain components",
  );

  const onlyClippy = GOOD_CI.replace(
    "          components: clippy, rustfmt",
    "          components: clippy",
  );
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: onlyClippy,
    }),
    (error) => error.field === "ci" && error.message.includes("rustfmt"),
    "missing rustfmt component",
  );

  const localActionCi = `${GOOD_CI}      - uses: ./.github/actions/bypass\n`;
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: localActionCi,
    }),
    (error) => error.field === "ci" && error.message.includes("./"),
    "local composite action",
  );

  const stepContinueOnError = `${GOOD_CI}        continue-on-error: true\n`;
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: stepContinueOnError,
    }),
    (error) =>
      error.field === "ci" && error.message.includes("continue-on-error"),
    "step continue-on-error",
  );

  const stepIf = `${GOOD_CI}        if: false\n`;
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: stepIf,
    }),
    (error) => error.field === "ci" && error.message.includes('"if"'),
    "step if bypass",
  );

  const stepShell = `${GOOD_CI}        shell: true {0}\n`;
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: stepShell,
    }),
    (error) => error.field === "ci" && error.message.includes('"shell"'),
    "step shell override",
  );

  const stepWorkdir = `${GOOD_CI}        working-directory: ./other\n`;
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: stepWorkdir,
    }),
    (error) =>
      error.field === "ci" && error.message.includes('"working-directory"'),
    "step working-directory override",
  );

  const blockRunWithContinueOnError = [
    "name: ci",
    "on: [push, pull_request, merge_group]",
    "jobs:",
    "  verify:",
    "    runs-on: ubuntu-latest",
    "    steps:",
    "      - run: |",
    "          pnpm verify",
    "        continue-on-error: true",
    "",
  ].join("\n");
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: blockRunWithContinueOnError,
    }),
    (error) =>
      error.field === "ci" && error.message.includes("continue-on-error"),
    "block scalar run step with continue-on-error",
  );

  const jobIf = GOOD_CI.replace(
    "    runs-on: ubuntu-latest",
    "    if: github.event_name == 'push'\n    runs-on: ubuntu-latest",
  );
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: jobIf,
    }),
    (error) => error.field === "ci" && error.message.includes('"if"'),
    "job-level if bypass",
  );

  const jobContinueOnError = GOOD_CI.replace(
    "    runs-on: ubuntu-latest",
    "    continue-on-error: true\n    runs-on: ubuntu-latest",
  );
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: jobContinueOnError,
    }),
    (error) =>
      error.field === "ci" && error.message.includes("continue-on-error"),
    "job-level continue-on-error",
  );

  const jobDefaultsShell = GOOD_CI.replace(
    "    runs-on: ubuntu-latest",
    "    defaults:\n      run:\n        shell: true {0}\n    runs-on: ubuntu-latest",
  );
  hasError(
    expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: jobDefaultsShell,
    }),
    (error) => error.field === "ci" && error.message.includes('"shell"'),
    "job defaults.run.shell override",
  );
});

test("CI rejects duplicate gates, missing gates, and expanded direct gate bypass commands", () => {
  expectErrors({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText:
      "name: CI\non: [push, pull_request, merge_group]\njobs:\n  verify:\n    steps: []\n",
  });

  expectErrors({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: `${GOOD_CI}      - run: pnpm verify\n`,
  });

  const bypassCommands = [
    "cargo test --locked",
    "cargo clippy --workspace",
    "cargo fmt --all -- --check",
    "pnpm --filter @braid/client-runtime test",
    "pnpm build",
    "pnpm typecheck",
    "pnpm lint",
    "pnpm verify --fast",
    "pnpm verify:fast",
    "pnpm verify:diff",
    "pnpm verify || true",
    "biome check .",
    "vitest run",
    "tsc --noEmit",
    "bash scripts/verify-protocol-ts.sh",
    "node scripts/check-suite.js",
    "node --test checks/tests",
  ];

  for (const command of bypassCommands) {
    const errors = expectErrors({
      registry: validRegistry(),
      fixtureIds: ["rule-with-fixture"],
      ciText: `${GOOD_CI}      - run: ${command}\n`,
    });
    hasError(
      errors,
      (error) => error.field === "ci" && error.message.includes("direct gate"),
      `direct gate command: ${command}`,
    );
  }
});

test("CI without a disk-free step is rejected", () => {
  const missingDiskCi = GOOD_CI.replace(`${DISK_FREE_STEP}\n`, "");
  assert.notEqual(
    missingDiskCi,
    GOOD_CI,
    "the good CI fixture must contain a disk-free step",
  );
  const errors = validate({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: missingDiskCi,
  }).errors;
  hasError(
    errors,
    (error) => error.field === "ci" && /disk/i.test(error.message),
    "CI without a disk-free step",
  );
});

test("a disk-free step placed after the verification gate is rejected", () => {
  const missingDiskCi = GOOD_CI.replace(`${DISK_FREE_STEP}\n`, "");
  const afterGateCi = `${missingDiskCi}${DISK_FREE_STEP}\n`;
  const errors = validate({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: afterGateCi,
  }).errors;
  hasError(
    errors,
    (error) => error.field === "ci" && /disk/i.test(error.message),
    "disk-free step after the verification gate",
  );
});

test("canary CI workflow validates triggers, no bypasses, no pnpm verify, and all direct commands", () => {
  const emptyCanary = fullValidInput();
  emptyCanary.canaryCiText = "";
  hasError(
    expectErrors(emptyCanary),
    (error) => error.field === "canary_ci",
    "empty canary workflow",
  );

  const missingTrigger = fullValidInput();
  missingTrigger.canaryCiText = GOOD_CANARY_CI.replace("  merge_group:\n", "");
  hasError(
    expectErrors(missingTrigger),
    (error) =>
      error.field === "canary_ci" && error.message.includes("merge_group"),
    "canary missing merge_group",
  );

  const withContinueOnError = fullValidInput();
  withContinueOnError.canaryCiText = `${GOOD_CANARY_CI}        continue-on-error: true\n`;
  hasError(
    expectErrors(withContinueOnError),
    (error) =>
      error.field === "canary_ci" &&
      error.message.includes("continue-on-error"),
    "canary step continue-on-error",
  );

  const withJobIf = fullValidInput();
  withJobIf.canaryCiText = GOOD_CANARY_CI.replace(
    "    runs-on: ubuntu-latest",
    "    if: false\n    runs-on: ubuntu-latest",
  );
  hasError(
    expectErrors(withJobIf),
    (error) => error.field === "canary_ci" && error.message.includes('"if"'),
    "canary job if",
  );

  const withPnpmVerify = fullValidInput();
  withPnpmVerify.canaryCiText = `${GOOD_CANARY_CI}      - run: pnpm verify\n`;
  hasError(
    expectErrors(withPnpmVerify),
    (error) =>
      error.field === "canary_ci" && error.message.includes("pnpm verify"),
    "canary depending on pnpm verify",
  );

  const requiredSnippets = [
    ["pnpm build", "pnpm build"],
    ["cargo test --locked", "cargo test"],
    ["pnpm exec biome check .", "biome"],
    ["node scripts/check-registry.js", "check-registry.js"],
    ["node scripts/check-suite.js", "check-suite.js"],
    ["node --test checks/tests", "node --test"],
  ];

  for (const [snippet, label] of requiredSnippets) {
    const missingCommand = fullValidInput();
    missingCommand.canaryCiText = GOOD_CANARY_CI.replace(
      `      - run: ${snippet}\n`,
      `      - run: |\n          # ${snippet}\n          echo skipped\n`,
    );
    hasError(
      expectErrors(missingCommand),
      (error) => error.field === "canary_ci" && error.message.includes(label),
      `canary missing direct command ${label}`,
    );
  }
});

test("canary CI workflow must build the web client before cargo test", () => {
  const missingBuild = fullValidInput();
  missingBuild.canaryCiText = GOOD_CANARY_CI.replace(
    "      - run: pnpm build\n",
    "",
  );
  hasError(
    expectErrors(missingBuild),
    (error) =>
      error.field === "canary_ci" && error.message.includes("pnpm build"),
    "canary missing pnpm build",
  );

  const misordered = fullValidInput();
  misordered.canaryCiText = GOOD_CANARY_CI.replace(
    "      - run: pnpm build\n      - run: cargo test --locked\n",
    "      - run: cargo test --locked\n      - run: pnpm build\n",
  );
  hasError(
    expectErrors(misordered),
    (error) =>
      error.field === "canary_ci" &&
      error.message.includes("build the web client before"),
    "canary builds the web client after cargo test",
  );
});

test("build-frontend must run before test-rust", () => {
  const ordered = validRegistry();
  ordered.checks.push(
    commandCheck("build-frontend", {
      tier: "full",
      command: ["pnpm", "build"],
    }),
    commandCheck("test-rust", {
      tier: "full",
      command: ["cargo", "test", "--locked"],
    }),
  );
  expectValid({
    registry: ordered,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });

  const misordered = validRegistry();
  misordered.checks.push(
    commandCheck("test-rust", {
      tier: "full",
      command: ["cargo", "test", "--locked"],
    }),
    commandCheck("build-frontend", {
      tier: "full",
      command: ["pnpm", "build"],
    }),
  );
  hasError(
    expectErrors({
      registry: misordered,
      fixtureIds: ["rule-with-fixture"],
      ciText: GOOD_CI,
    }),
    (error) => error.id === "test-rust" && error.field === "order",
    "test-rust before build-frontend",
  );
});

test("CLI exits 0 when all wiring files exist and 1 when required files or executable bits are missing", () => {
  const tempRoot = fs.mkdtempSync(
    path.join(os.tmpdir(), "braid-check-registry-"),
  );
  try {
    fs.mkdirSync(path.join(tempRoot, "scripts"), { recursive: true });
    fs.mkdirSync(
      path.join(tempRoot, "checks", "fixtures", "rule-with-fixture"),
      {
        recursive: true,
      },
    );
    fs.mkdirSync(path.join(tempRoot, "checks", "tests"), { recursive: true });
    fs.mkdirSync(path.join(tempRoot, ".githooks"), { recursive: true });
    fs.mkdirSync(path.join(tempRoot, ".github", "workflows"), {
      recursive: true,
    });

    const scriptCopy = path.join(tempRoot, "scripts", "check-registry.js");
    fs.copyFileSync(CHECK_REGISTRY_SCRIPT, scriptCopy);
    fs.mkdirSync(path.join(tempRoot, "scripts", "lib"), { recursive: true });
    fs.copyFileSync(
      path.resolve(import.meta.dirname, "../../scripts/lib/check-util.js"),
      path.join(tempRoot, "scripts", "lib", "check-util.js"),
    );
    fs.writeFileSync(
      path.join(tempRoot, "checks", "registry.json"),
      JSON.stringify(validRegistry(), null, 2),
    );
    fs.writeFileSync(
      path.join(tempRoot, "checks", "required.json"),
      JSON.stringify(validRequired(), null, 2),
    );
    fs.writeFileSync(
      path.join(tempRoot, "package.json"),
      JSON.stringify(validPackageJson(), null, 2),
    );
    for (const file of validRequired().required_unit_tests) {
      fs.writeFileSync(
        path.join(tempRoot, "checks", "tests", file),
        "// fixture test\n",
      );
    }
    const hookPath = path.join(tempRoot, ".githooks", "pre-commit");
    fs.writeFileSync(hookPath, GOOD_HOOK);
    fs.chmodSync(hookPath, 0o755);
    const commitMsgHookPath = path.join(tempRoot, ".githooks", "commit-msg");
    fs.writeFileSync(commitMsgHookPath, GOOD_COMMIT_MSG_HOOK);
    fs.chmodSync(commitMsgHookPath, 0o755);
    fs.writeFileSync(
      path.join(tempRoot, ".github", "workflows", "ci.yml"),
      GOOD_CI,
    );
    fs.writeFileSync(
      path.join(tempRoot, ".github", "workflows", "verify-canary.yml"),
      GOOD_CANARY_CI,
    );

    const runCli = () =>
      spawnSync(process.execPath, [scriptCopy, "--today", TODAY], {
        cwd: tempRoot,
        encoding: "utf8",
      });

    const okRun = runCli();
    assert.equal(okRun.status, 0, `${okRun.stdout}\n${okRun.stderr}`);
    assert.match(okRun.stdout, /check-registry: OK/);

    fs.chmodSync(hookPath, 0o644);
    const nonExecRun = runCli();
    assert.equal(nonExecRun.status, 1, "non-executable hook must fail CLI");
    fs.chmodSync(hookPath, 0o755);

    const requiredFiles = [
      path.join(tempRoot, ".github", "workflows", "verify-canary.yml"),
      path.join(tempRoot, ".githooks", "pre-commit"),
      path.join(tempRoot, "package.json"),
      path.join(tempRoot, "checks", "required.json"),
    ];

    for (const target of requiredFiles) {
      const backup = fs.readFileSync(target);
      const mode = fs.statSync(target).mode;
      fs.unlinkSync(target);
      const missingRun = runCli();
      assert.equal(
        missingRun.status,
        1,
        `missing ${path.relative(tempRoot, target)} must exit 1`,
      );
      fs.writeFileSync(target, backup);
      fs.chmodSync(target, mode);
    }
  } finally {
    fs.rmSync(tempRoot, { recursive: true, force: true });
  }
});
