// Suite/case/step execution engine for the fixed browser E2E run.
//
// A suite is a static module; a case is one isolated browser context; a step is
// one assertion-sized interaction that owns a screenshot. Any step failure
// captures the error, the browser diagnostics, the host log tail and a failure
// screenshot, then moves on to the next independent case.

import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

export const DEFAULT_TIMEOUT = 30_000;
export const LONG_TIMEOUT = 90_000;

const TOKEN_LIKE = /[A-Za-z0-9_-]{64,}/;
const HEX_64 = /^[0-9a-fA-F]{64}$/;

/** Declares one suite. Kept pure so the registry and coverage check can import it. */
export function defineSuite({
  id,
  title,
  description,
  feature,
  profile = "pure-browser",
  cases = [],
}) {
  if (!/^S\d{2}$/.test(id ?? "")) {
    throw new Error(`suite id must look like S01, received ${id}`);
  }
  if (!title) throw new Error(`suite ${id} needs a title`);
  if (!Array.isArray(cases) || cases.length === 0) {
    throw new Error(`suite ${id} needs at least one case`);
  }
  return { id, title, description: description ?? "", feature, profile, cases };
}

/** Declares one case inside a suite. */
export function defineCase({
  id,
  title,
  tags = [],
  timeout = 240_000,
  skipDiagnostics = false,
  run,
}) {
  if (!/^S\d{2}-C\d{2}$/.test(id ?? "")) {
    throw new Error(`case id must look like S01-C01, received ${id}`);
  }
  if (!title) throw new Error(`case ${id} needs a title`);
  if (typeof run !== "function")
    throw new Error(`case ${id} needs a run function`);
  return { id, title, tags, timeout, skipDiagnostics, run };
}

/** Shared run-level state: one project, one thread, one token per host. */
export function createRunState() {
  return {
    tokens: new Map(),
    projects: new Map(),
    threads: new Map(),
    hosts: new Map(),
    notes: new Map(),
  };
}

function nowIso() {
  return new Date().toISOString();
}

function shortError(error) {
  if (error instanceof Error) return error;
  return new Error(String(error));
}

/** True when a browser storage value looks like a bearer token. */
export function looksLikeToken(value) {
  const text = String(value ?? "");
  return HEX_64.test(text) || TOKEN_LIKE.test(text);
}

/** Reads both web storage areas inside the page. */
export async function storageSnapshot(page) {
  return page.evaluate(() => {
    const snapshot = { localStorage: {}, sessionStorage: {} };
    for (const [store, target] of [
      [window.localStorage, snapshot.localStorage],
      [window.sessionStorage, snapshot.sessionStorage],
    ]) {
      for (let index = 0; index < store.length; index += 1) {
        const key = store.key(index);
        if (key !== null) target[key] = store.getItem(key);
      }
    }
    return snapshot;
  });
}

/** Asserts neither storage area leaked a token. */
export async function assertNoBrowserToken(
  page,
  check = (condition, message) => {
    if (!condition) throw new Error(message);
  },
) {
  const snapshot = await storageSnapshot(page);
  for (const [storeName, store] of Object.entries(snapshot)) {
    for (const [key, value] of Object.entries(store)) {
      check(
        !looksLikeToken(value),
        `${storeName} contains a token-like value under "${key}"`,
      );
    }
  }
}

async function withTimeout(promise, timeoutMs, label) {
  let timer;
  try {
    return await Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(
          () => reject(new Error(`${label} timed out after ${timeoutMs}ms`)),
          timeoutMs,
        );
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

class CaseContext {
  constructor({
    suite,
    caseDef,
    sandbox,
    browser,
    shared,
    options,
    screenshotsDir,
  }) {
    this.suite = suite;
    this.caseDef = caseDef;
    this.sandbox = sandbox;
    this.browser = browser;
    this.shared = shared;
    this.options = options;
    this.screenshotsDir = screenshotsDir;
    this.steps = [];
    this.screenshots = [];
    this.contexts = [];
    this.diagnostics = [];
    this.assertions = [];
    this.defaultPage = null;
    this.defaultContext = null;
    this.failure = null;
  }

  get state() {
    return this.shared;
  }

  get check() {
    return (condition, message) => {
      this.assertions.push({ message, passed: Boolean(condition) });
      if (!condition) throw new Error(message);
    };
  }

  async newPage({
    viewport,
    authenticated = true,
    onboarded = true,
    host,
    bypassCSP = false,
  } = {}) {
    const targetHost = host ?? this.sandbox.primaryHost ?? null;
    const context = await this.browser.newContext({
      viewport: viewport ?? { width: 1440, height: 900 },
      acceptDownloads: true,
      bypassCSP,
    });
    this.contexts.push(context);
    const pages = context.pages();
    const page = pages[0] ?? (await context.newPage());
    if (!this.defaultPage) this.defaultPage = page;
    this.attachDiagnostics(page, context);
    if (targetHost && onboarded) {
      // Existing suites expect a local embedded host to open the workbench
      // directly, while first-run tests opt out with `onboarded: false`.
      // Seeding the completion timestamp keeps the onboarding gate closed and
      // preserves any other stored preference fields.
      await context.addInitScript(() => {
        if (location.protocol !== "http:" && location.protocol !== "https:") {
          return;
        }
        try {
          const key = "braid.preferences";
          const raw = window.localStorage.getItem(key);
          let stored = {};
          try {
            const parsed = raw ? JSON.parse(raw) : null;
            if (
              parsed &&
              typeof parsed === "object" &&
              !Array.isArray(parsed)
            ) {
              stored = parsed;
            }
          } catch {
            stored = {};
          }
          const existing = stored.agentSetup;
          if (
            existing &&
            typeof existing === "object" &&
            typeof existing.completedAt === "number" &&
            Number.isFinite(existing.completedAt) &&
            existing.completedAt > 0
          ) {
            return;
          }
          stored.agentSetup = {
            ...(existing && typeof existing === "object" ? existing : {}),
            completedAt: Date.now(),
          };
          window.localStorage.setItem(key, JSON.stringify(stored));
        } catch {
          // Blocked storage leaves the first-run gate at its default.
        }
      });
    }
    if (targetHost && authenticated) {
      let token = this.shared.tokens.get(targetHost.name);
      if (!token) {
        const paired = await this.sandbox.pairDevice(
          targetHost,
          `e2e-${targetHost.name}`,
        );
        token = paired.token;
        this.shared.tokens.set(targetHost.name, token);
      }
      const url = new URL(targetHost.baseUrl);
      await context.addCookies([
        {
          name: "braid_session",
          value: token,
          domain: url.hostname,
          path: "/",
          httpOnly: true,
          sameSite: "Strict",
        },
      ]);
    }
    return page;
  }

  attachDiagnostics(page, context) {
    const entry = {
      label: `page-${this.contexts.length}`,
      page,
      context,
      pageErrors: [],
      consoleErrors: [],
      failedRequests: [],
    };
    this.diagnostics.push(entry);
    page.on("pageerror", (error) => {
      entry.pageErrors.push(String(error?.stack ?? error));
    });
    page.on("console", (message) => {
      if (message.type() === "error") entry.consoleErrors.push(message.text());
    });
    page.on("requestfailed", (request) => {
      entry.failedRequests.push(
        `${request.method()} ${request.url()} — ${request.failure()?.errorText ?? "failed"}`,
      );
    });
    page.on("response", (response) => {
      if (response.status() >= 400) {
        entry.failedRequests.push(
          `${response.request().method()} ${response.url()} — HTTP ${response.status()}`,
        );
      }
    });
  }

  async page() {
    if (!this.defaultPage) {
      this.defaultContext = await this.newPage();
      this.defaultPage = this.defaultContext;
    }
    return this.defaultPage;
  }

  get currentDiagnostics() {
    return this.diagnostics.map((entry) => ({
      label: entry.label,
      pageErrors: [...entry.pageErrors],
      consoleErrors: [...entry.consoleErrors],
      failedRequests: [...entry.failedRequests],
    }));
  }

  async step(
    id,
    title,
    fn,
    { screenshot = true, fullPage = false, page } = {},
  ) {
    if (!/^S\d{2}-C\d{2}-S\d{2}$/.test(id ?? "")) {
      throw new Error(`step id must look like S01-C01-S01, received ${id}`);
    }
    const stepRecord = {
      id,
      title,
      status: "running",
      startedAt: nowIso(),
      durationMs: 0,
      screenshot: null,
      viewport: null,
      assertions: [],
    };
    this.steps.push(stepRecord);
    const startedAt = Date.now();
    const beforeAssertions = this.assertions.length;
    try {
      const targetPage = page ?? (await this.page());
      stepRecord.viewport = targetPage.viewportSize() ?? null;
      await withTimeout(
        Promise.resolve().then(() =>
          fn({ page: targetPage, ctx: this, check: this.check }),
        ),
        this.caseDef.timeout - (Date.now() - startedAt),
        `step ${id}`,
      );
      stepRecord.status = "passed";
      stepRecord.assertions = this.assertions.slice(beforeAssertions);
      if (screenshot && targetPage) {
        const relative = path.posix.join("screenshots", `${id}.png`);
        const absolute = path.join(this.screenshotsDir, `${id}.png`);
        await targetPage.screenshot({ path: absolute, fullPage });
        stepRecord.screenshot = relative;
        stepRecord.viewport = targetPage.viewportSize() ?? stepRecord.viewport;
        this.screenshots.push({
          id,
          stepId: id,
          caseId: this.caseDef.id,
          suiteId: this.suite.id,
          title,
          path: relative,
          viewport: stepRecord.viewport,
          takenAt: nowIso(),
          status: "passed",
        });
      }
      return stepRecord;
    } catch (error) {
      const failure = shortError(error);
      stepRecord.status = "failed";
      stepRecord.assertions = this.assertions.slice(beforeAssertions);
      stepRecord.error = {
        message: failure.message,
        stack: failure.stack ?? failure.message,
      };
      this.failure = failure;
      const targetPage = page ?? this.defaultPage;
      if (targetPage) {
        try {
          const relative = path.posix.join("screenshots", `FAIL-${id}.png`);
          await targetPage.screenshot({
            path: path.join(this.screenshotsDir, `FAIL-${id}.png`),
            fullPage: true,
          });
          stepRecord.screenshot = relative;
          this.screenshots.push({
            id: `FAIL-${id}`,
            stepId: id,
            caseId: this.caseDef.id,
            suiteId: this.suite.id,
            title: `FAILURE: ${title}`,
            path: relative,
            viewport: targetPage.viewportSize() ?? null,
            takenAt: nowIso(),
            status: "failed",
          });
        } catch {
          // A closed page cannot be photographed; the stack still explains it.
        }
      }
      throw failure;
    } finally {
      stepRecord.durationMs = Date.now() - startedAt;
      if (!stepRecord.viewport && this.defaultPage) {
        stepRecord.viewport = this.defaultPage.viewportSize() ?? null;
      }
    }
  }

  async close() {
    for (const context of this.contexts) {
      await context.close().catch(() => undefined);
    }
    this.contexts = [];
  }
}

/** Runs every case of one suite and returns a report-ready suite record. */
export async function runSuite({
  suite,
  sandbox,
  browser,
  shared,
  options = {},
  screenshotsDir,
  log = () => {},
}) {
  const suiteStartedAt = Date.now();
  const suiteRecord = {
    id: suite.id,
    title: suite.title,
    description: suite.description ?? "",
    feature: suite.feature ?? null,
    profile: suite.profile ?? "pure-browser",
    status: "passed",
    startedAt: nowIso(),
    durationMs: 0,
    cases: [],
    screenshots: [],
  };
  log(`[${suite.id}] ${suite.title}`);

  const onlyCase = process.env.BRAID_E2E_ONLY_CASE;
  const selectedCases = onlyCase
    ? suite.cases.filter((testCase) => testCase.id === onlyCase)
    : suite.cases;
  for (const caseDef of selectedCases) {
    const caseStartedAt = Date.now();
    const ctx = new CaseContext({
      suite,
      caseDef,
      sandbox,
      browser,
      shared,
      options,
      screenshotsDir,
    });
    const caseRecord = {
      id: caseDef.id,
      title: caseDef.title,
      tags: caseDef.tags ?? [],
      status: "passed",
      startedAt: nowIso(),
      durationMs: 0,
      steps: ctx.steps,
      error: null,
    };
    log(`  [${caseDef.id}] ${caseDef.title}`);
    try {
      await withTimeout(
        Promise.resolve().then(() => caseDef.run(ctx)),
        caseDef.timeout,
        `case ${caseDef.id}`,
      );
    } catch (error) {
      const failure = shortError(error);
      caseRecord.status = "failed";
      suiteRecord.status = "failed";
      let pageUrl = "";
      let pageTitle = "";
      const livePage = ctx.defaultPage;
      if (livePage && !livePage.isClosed()) {
        pageUrl = livePage.url();
        pageTitle = await livePage.title().catch(() => "");
      }
      caseRecord.error = {
        message: failure.message,
        stack: failure.stack ?? failure.message,
        pageUrl,
        pageTitle,
        pageErrors: ctx.currentDiagnostics.flatMap((entry) => entry.pageErrors),
        consoleErrors: ctx.currentDiagnostics.flatMap(
          (entry) => entry.consoleErrors,
        ),
        failedRequests: ctx.currentDiagnostics.flatMap(
          (entry) => entry.failedRequests,
        ),
        hostLogTail: sandbox.primaryHost ? sandbox.primaryHost.logTail(20) : "",
      };
      log(`  [${caseDef.id}] FAILED: ${failure.message}`);
    } finally {
      caseRecord.durationMs = Date.now() - caseStartedAt;
      caseRecord.screenshots = ctx.screenshots;
      suiteRecord.screenshots.push(...ctx.screenshots);
      await ctx.close();
    }
    suiteRecord.cases.push(caseRecord);
    if (caseRecord.status === "failed" && options.failFast) break;
  }

  suiteRecord.durationMs = Date.now() - suiteStartedAt;
  return suiteRecord;
}

/** Small shared sleep used by suites that must observe a live window. */
export { delay };
