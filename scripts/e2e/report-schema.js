// `braid-e2e-report.v1` contract: one normalized JSON document is the only
// source both the HTML reporter and downstream checks render from.

import { existsSync } from "node:fs";

export const REPORT_SCHEMA = "braid-e2e-report.v1";

const STATUSES = new Set(["passed", "failed", "skipped"]);

/** Builds the normalized report document from raw suite records. */
export function assembleReport({
  runId,
  startedAt,
  finishedAt = new Date().toISOString(),
  environment = {},
  coverage = null,
  suites = [],
  selfContained = false,
}) {
  const screenshots = suites.flatMap((suite) =>
    (suite.screenshots ?? []).map((shot) => ({
      ...shot,
      suiteTitle: suite.title,
    })),
  );
  const cases = suites.flatMap((suite) => suite.cases);
  const steps = cases.flatMap((testCase) => testCase.steps ?? []);
  const failedCases = cases.filter((testCase) => testCase.status === "failed");
  const failedSuites = suites.filter((suite) => suite.status === "failed");
  const status = failedCases.length === 0 ? "passed" : "failed";
  const startedMs = Date.parse(startedAt);
  const finishedMs = Date.parse(finishedAt);
  return {
    schema: REPORT_SCHEMA,
    generatedAt: finishedAt,
    run: {
      id: runId,
      startedAt,
      finishedAt,
      durationMs:
        Number.isFinite(startedMs) && Number.isFinite(finishedMs)
          ? Math.max(0, finishedMs - startedMs)
          : 0,
      status,
      selfContained,
      counts: {
        suites: suites.length,
        failedSuites: failedSuites.length,
        cases: cases.length,
        passedCases: cases.length - failedCases.length,
        failedCases: failedCases.length,
        steps: steps.length,
        passedSteps: steps.filter((step) => step.status === "passed").length,
        failedSteps: steps.filter((step) => step.status === "failed").length,
        screenshots: screenshots.length,
      },
    },
    environment,
    coverage: coverage ?? {
      manifestVersion: 0,
      features: [],
      total: 0,
      mapped: 0,
      missing: [],
    },
    suites,
    screenshots,
  };
}

/** Validates the normalized document; returns human-readable problems. */
export function validateReport(report) {
  const problems = [];
  const require = (condition, message) => {
    if (!condition) problems.push(message);
  };
  require(report && typeof report === "object", "report must be an object");
  if (!report || typeof report !== "object") return problems;
  require(report.schema === REPORT_SCHEMA, `schema must be ${REPORT_SCHEMA}`);
  require(typeof report.generatedAt === "string", "generatedAt is missing");
  require(report.run && typeof report.run === "object", "run is missing");
  if (report.run) {
    require(typeof report.run.id === "string" &&
      report.run.id.length > 0, "run.id is missing");
    require(report.run.status === "passed" ||
      report.run.status === "failed", "run.status must be passed or failed");
    require(report.run.counts &&
      typeof report.run.counts === "object", "run.counts is missing");
  }
  require(report.environment &&
    typeof report.environment === "object", "environment is missing");
  if (report.environment) {
    require(report.environment.sandbox &&
      typeof report.environment.sandbox.cleaned ===
        "boolean", "environment.sandbox.cleaned must be a boolean");
  }
  require(Array.isArray(report.suites), "suites must be an array");
  const suiteIds = new Set();
  const caseIds = new Set();
  const stepIds = new Set();
  const screenshotIds = new Set();
  for (const suite of report.suites ?? []) {
    require(/^S\d{2}$/.test(
      suite.id ?? "",
    ), `suite id is invalid: ${suite.id}`);
    require(!suiteIds.has(suite.id), `duplicate suite id: ${suite.id}`);
    suiteIds.add(suite.id);
    require(STATUSES.has(
      suite.status,
    ), `suite ${suite.id} has status ${suite.status}`);
    require(typeof suite.durationMs === "number" &&
      suite.durationMs >= 0, `suite ${suite.id} has no durationMs`);
    for (const testCase of suite.cases ?? []) {
      require(/^S\d{2}-C\d{2}$/.test(
        testCase.id ?? "",
      ), `case id is invalid: ${testCase.id}`);
      require(!caseIds.has(testCase.id), `duplicate case id: ${testCase.id}`);
      caseIds.add(testCase.id);
      require(STATUSES.has(
        testCase.status,
      ), `case ${testCase.id} has status ${testCase.status}`);
      if (testCase.status === "failed") {
        require(testCase.error &&
          typeof testCase.error.message === "string" &&
          testCase.error.message.length >
            0, `failed case ${testCase.id} has no error message`);
      }
      for (const step of testCase.steps ?? []) {
        require(/^S\d{2}-C\d{2}-S\d{2}$/.test(
          step.id ?? "",
        ), `step id is invalid: ${step.id}`);
        require(!stepIds.has(step.id), `duplicate step id: ${step.id}`);
        stepIds.add(step.id);
        require(STATUSES.has(
          step.status,
        ), `step ${step.id} has status ${step.status}`);
        if (step.screenshot) {
          require(typeof step.screenshot === "string" &&
            step.screenshot.startsWith(
              "screenshots/",
            ), `step ${step.id} screenshot path must live under screenshots/`);
        }
      }
    }
    for (const shot of suite.screenshots ?? []) {
      require(typeof shot.path === "string" &&
        shot.path.startsWith(
          "screenshots/",
        ), `screenshot ${shot.id} has an invalid path`);
      require(!screenshotIds.has(
        shot.id,
      ), `duplicate screenshot id: ${shot.id}`);
      screenshotIds.add(shot.id);
    }
  }
  if (report.coverage) {
    require(typeof report.coverage.total ===
      "number", "coverage.total must be a number");
    require(typeof report.coverage.mapped ===
      "number", "coverage.mapped must be a number");
  }
  return problems;
}

/** Throws when the report breaks the versioned contract. */
export function assertReport(report) {
  const problems = validateReport(report);
  if (problems.length > 0) {
    throw new Error(`Invalid braid-e2e-report.v1:\n- ${problems.join("\n- ")}`);
  }
  return report;
}

/** Verifies every referenced screenshot exists on disk. */
export function missingScreenshotFiles(report, reportDir) {
  const missing = [];
  for (const shot of report.screenshots ?? []) {
    const absolute = `${reportDir}/${shot.path}`;
    if (!existsSync(absolute)) missing.push(absolute);
  }
  return missing;
}
