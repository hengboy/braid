import assert from "node:assert/strict";
import test from "node:test";
import { validateRegistry } from "../../scripts/check-registry.js";

const TODAY = "2026-11-26";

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
    owner: "test",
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
    owner: "test",
    invariant: "The fixture rule reports no finding.",
    review_by: day(30),
    ...extra,
  };
}

function validRegistry() {
  return {
    checks: [commandCheck("fast-command"), ruleCheck("rule-with-fixture")],
  };
}

const GOOD_CI = [
  "name: CI",
  "on:",
  "  push:",
  "jobs:",
  "  verify:",
  "    steps:",
  "      - run: pnpm verify",
  "",
].join("\n");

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

test("a complete registry and one CI gate step pass", () => {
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

test("a review date before today fails and today passes", () => {
  const expired = validRegistry();
  expired.checks[0].review_by = day(-1);
  const errors = expectErrors({
    registry: expired,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
  hasError(
    errors,
    (error) => error.id === "fast-command" && error.field === "review_by",
    "expired review",
  );

  const current = validRegistry();
  current.checks[0].review_by = TODAY;
  expectValid({
    registry: current,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
});

test("a freeze end date before today fails and today passes", () => {
  const expired = validRegistry();
  expired.checks[0].frozen_until = day(-1);
  const errors = expectErrors({
    registry: expired,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
  hasError(
    errors,
    (error) => error.id === "fast-command" && error.field === "frozen_until",
    "expired freeze",
  );

  const current = validRegistry();
  current.checks[0].frozen_until = TODAY;
  expectValid({
    registry: current,
    fixtureIds: ["rule-with-fixture"],
    ciText: GOOD_CI,
  });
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

test("CI must contain exactly one direct gate step", () => {
  const twoGates = expectErrors({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: `${GOOD_CI}      - run: cargo test --locked\n`,
  });
  hasError(twoGates, (error) => error.field === "ci", "second direct gate");

  expectErrors({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: "name: CI\njobs:\n  verify:\n    steps: []\n",
  });
  expectErrors({
    registry: validRegistry(),
    fixtureIds: ["rule-with-fixture"],
    ciText: `${GOOD_CI}      - run: pnpm verify\n`,
  });
});
