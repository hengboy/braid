// S15 — First-run agent setup and session history import.
//
// Two dedicated local-embedded hosts with their own throwaway HOME prove the
// real onboarding gate end to end: the first HOME carries real Claude Code and
// Codex session-history JSONL fixtures for the sandbox Git project and plain
// folder, and the second stays empty to exercise the no-history state. Both
// pages opt out of the shared onboarding preference with `onboarded: false`
// and pair through the UI like a first-launch browser.

import { appendFileSync, existsSync, readdirSync } from "node:fs";
import path from "node:path";

import {
  apiJson,
  DEFAULT_TIMEOUT,
  LONG_TIMEOUT,
  openSettingsCategory,
  pairThroughUi,
  projectFolder,
  waitForWorkbench,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

const SETUP_PAGE = '[data-testid="agent-setup-page"]';
const TIMELINE = '[data-testid="virtual-timeline-scroll"]';

/** Starts one local-embedded host with a fresh HOME, optionally seeded with history. */
async function startOnboardingHost(ctx, name, { seedHistory }) {
  const home = ctx.sandbox.createHome(name);
  if (seedHistory) ctx.sandbox.writeAgentHistory(home);
  const host = await ctx.sandbox.startHost({
    name,
    hostHome: home,
    args: [
      "serve",
      "--bind",
      ctx.sandbox.nextBindPort(),
      "--pair",
      "--local-embedded",
    ],
  });
  await host.ready();
  return { host, home };
}

/** Waits until the onboarding guide has provider health and offers the scan. */
async function waitForOnboardingReady(page) {
  await page
    .locator(SETUP_PAGE)
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await page
    .getByRole("button", { name: "Find sessions", exact: true })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
}

/** One session row in the history panel, matched by a text fragment. */
function sessionRow(page, text) {
  return page.locator("li[data-session-key]").filter({ hasText: text });
}

/** Waits until the rendered timeline contains every required text fragment. */
async function waitForTimelineText(page, needles, timeout = LONG_TIMEOUT) {
  await page.waitForFunction(
    ({ selector, expected }) => {
      const root = document.querySelector(selector);
      if (!root) return false;
      const text = root.textContent ?? "";
      return expected.every((needle) => text.includes(needle));
    },
    { selector: TIMELINE, expected: needles },
    { timeout },
  );
}

/** Finds one seeded Claude Code session JSONL under a sandbox HOME. */
function claudeSessionFile(home, sessionId) {
  const projectsDir = path.join(home, ".claude", "projects");
  for (const entry of readdirSync(projectsDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const candidate = path.join(projectsDir, entry.name, `${sessionId}.jsonl`);
    if (existsSync(candidate)) return candidate;
  }
  throw new Error(`Claude session fixture not found: ${sessionId}`);
}

/** Appends one real user/assistant turn to a seeded Claude Code session. */
function appendBackfillTurn(
  home,
  repoRoot,
  { sessionId, userText, assistantText },
) {
  const filePath = claudeSessionFile(home, sessionId);
  const userAt = Date.now() - 2_000;
  const assistantAt = userAt + 1_500;
  const records = [
    {
      type: "user",
      cwd: repoRoot,
      sessionId,
      timestamp: new Date(userAt).toISOString(),
      message: { role: "user", content: userText },
    },
    {
      type: "assistant",
      cwd: repoRoot,
      sessionId,
      timestamp: new Date(assistantAt).toISOString(),
      message: {
        role: "assistant",
        model: "claude-sonnet-4-5-e2e",
        content: [{ type: "text", text: assistantText }],
      },
    },
  ];
  appendFileSync(
    filePath,
    `${records.map((record) => JSON.stringify(record)).join("\n")}\n`,
  );
}

export default defineSuite({
  id: "S15",
  title: "First-run agent setup and session history import",
  description:
    "First-launch onboarding on a local embedded host: provider readiness, real Claude Code and Codex session history scan, search, preview details, continuing and backfilling sessions, completion persistence, Settings re-entry and the empty history state.",
  feature: "src/features/agent-setup",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S15-C01",
      title:
        "First-run setup continues and backfills real session history and persists completion",
      tags: ["core", "onboarding"],
      timeout: 300_000,
      async run(ctx) {
        const { host, home } = await startOnboardingHost(
          ctx,
          "s15-onboarding",
          {
            seedHistory: true,
          },
        );
        const page = await ctx.newPage({
          host,
          authenticated: false,
          onboarded: false,
        });
        try {
          await ctx.step(
            "S15-C01-S01",
            "Pair the fresh local host and land on the first-run agent guide",
            async ({ check }) => {
              await page.goto(host.baseUrl, { waitUntil: "networkidle" });
              await page
                .locator("#pairing-code")
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              await pairThroughUi(page, host.pairingCode);
              await waitForOnboardingReady(page);
              check(
                (await page.locator(SETUP_PAGE).isVisible()) === true,
                "The first-run agent guide did not open after pairing.",
              );
              check(
                (await page.locator("#pairing-code").count()) === 0,
                "The pairing dialog stayed on screen after pairing.",
              );
              check(
                await page
                  .getByRole("heading", { name: "You're set.", exact: true })
                  .isVisible(),
                "A ready fake provider must render the You're set. heading.",
              );
              check(
                await page
                  .getByRole("heading", {
                    name: "Agent session history",
                    exact: true,
                  })
                  .isVisible(),
                "The guide must offer the Agent session history panel before a scan.",
              );
              check(
                await page
                  .getByRole("button", {
                    name: "Find sessions",
                    exact: true,
                  })
                  .isVisible(),
                "The session scan control is missing.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S02",
            "Scan real Claude Code and Codex history and list all five sessions",
            async ({ check }) => {
              await page
                .getByRole("button", {
                  name: "Find sessions",
                  exact: true,
                })
                .click();
              const summary = page.getByText("5 shown · 5 recent", {
                exact: true,
              });
              await summary.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const firstRow = sessionRow(page, "E2E import hello 1").first();
              await firstRow.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              check(
                await summary.isVisible(),
                "The scan must report all five seeded sessions.",
              );
              check(
                await page
                  .getByRole("textbox", {
                    name: "Search sessions",
                    exact: true,
                  })
                  .isVisible(),
                "The history panel must offer the Search sessions input.",
              );
              check(
                await page
                  .getByRole("button", {
                    name: "Last updated",
                    exact: true,
                  })
                  .isVisible(),
                "The history panel must offer the Last updated sort.",
              );
              check(
                await page
                  .getByRole("button", { name: "View", exact: true })
                  .isVisible(),
                "The history panel must offer the View options control.",
              );
              const notImported = page.getByText("Not imported", {
                exact: true,
              });
              check(
                (await notImported.count()) === 5,
                `All five unimported sessions must show Not imported, saw ${await notImported.count()}.`,
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S03",
            "Search sessions narrows the list to the plain folder and clears back",
            async ({ check }) => {
              const search = page.getByRole("textbox", {
                name: "Search sessions",
                exact: true,
              });
              await search.fill("plain");
              await page
                .getByText("1 shown · 5 recent", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              const plainRow = sessionRow(page, "E2E plain import hello");
              await plainRow.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                (await plainRow.count()) === 1,
                "Searching plain must show exactly the plain folder session.",
              );
              check(
                (await sessionRow(page, "E2E import hello 1").count()) === 0,
                "Searching plain must hide repository sessions.",
              );
              await search.fill("");
              await page
                .getByText("5 shown · 5 recent", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              check(
                (await page
                  .getByText("5 shown · 5 recent", { exact: true })
                  .isVisible()) === true,
                "Clearing the search must restore all five sessions.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S04",
            "Expanded details show the first prompt, recent turns and resume command",
            async ({ check }) => {
              const row = sessionRow(page, "E2E import hello 1").first();
              await row.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await row
                .getByRole("button", { name: "Details", exact: true })
                .click();
              await row
                .getByText("First prompt", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              check(
                await row
                  .getByText("Recent turns", { exact: true })
                  .isVisible(),
                "Expanded details must label recent turns.",
              );
              check(
                await row
                  .getByText("E2E import hello 1", { exact: true })
                  .first()
                  .isVisible(),
                "Expanded details must keep the session title.",
              );
              check(
                await row
                  .getByText("Resume command", { exact: true })
                  .isVisible(),
                "Expanded details must show the resume command label.",
              );
              check(
                await row
                  .getByText("claude --resume e2e-claude-repo-1", {
                    exact: true,
                  })
                  .isVisible(),
                "Expanded details must show the Claude resume command.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S05",
            "Continue in Braid imports the fresh session and shows its timeline",
            async ({ check }) => {
              const row = sessionRow(page, "E2E import hello 1").first();
              await row.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await row
                .getByRole("button", {
                  name: "Continue in Braid",
                  exact: true,
                })
                .first()
                .click();
              await page
                .locator(SETUP_PAGE)
                .waitFor({ state: "hidden", timeout: LONG_TIMEOUT });
              await waitForWorkbench(page);
              await projectFolder(page, "e2e-repo").waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              await page
                .locator(TIMELINE)
                .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              await waitForTimelineText(page, [
                "E2E import hello 1",
                "E2E imported answer 1",
              ]);
              check(
                (await page.locator(SETUP_PAGE).count()) === 0,
                "The onboarding guide must close after the session import completes.",
              );
              check(
                (await projectFolder(page, "e2e-repo").count()) === 1,
                "The sidebar must list the imported e2e-repo project.",
              );
              const timelineText =
                (await page.locator(TIMELINE).textContent()) ?? "";
              check(
                timelineText.includes("E2E import hello 1"),
                "The timeline must render the imported user prompt.",
              );
              check(
                timelineText.includes("E2E imported answer 1"),
                "The timeline must render the imported assistant answer.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S06",
            "The imported session exists on the host with its two turns and persisted completion",
            async ({ check }) => {
              const preferences = await page.evaluate(() => {
                const raw = window.localStorage.getItem("braid.preferences");
                return raw ? JSON.parse(raw) : null;
              });
              check(
                preferences !== null && typeof preferences === "object",
                "braid.preferences must be persisted after completion.",
              );
              check(
                typeof preferences.agentSetup?.completedAt === "number" &&
                  Number.isFinite(preferences.agentSetup.completedAt) &&
                  preferences.agentSetup.completedAt > 0,
                "braid.preferences must record a numeric agentSetup.completedAt.",
              );

              const projectResponse = await apiJson(page, "/api/projects");
              const projectList = Array.isArray(projectResponse)
                ? projectResponse
                : projectResponse.projects;
              const repoProject = projectList.find(
                (project) => project.name === "e2e-repo",
              );
              check(
                Boolean(repoProject),
                "The host project list must include the imported e2e-repo project.",
              );
              check(
                repoProject.root_path === ctx.sandbox.repoRoot,
                `The imported project root ${repoProject.root_path} is not the canonical sandbox project.`,
              );

              const threadResponse = await apiJson(
                page,
                `/api/projects/${repoProject.project_id}/threads`,
              );
              const threads = Array.isArray(threadResponse)
                ? threadResponse
                : threadResponse.threads;
              check(
                threads.length === 1,
                `The imported project must hold 1 thread, saw ${threads.length}.`,
              );
              const thread = threads.find(
                (entry) => entry.title === "E2E import hello 1",
              );
              check(
                Boolean(thread),
                "The imported thread list must include E2E import hello 1.",
              );
              check(
                thread.provider === "claude",
                `The imported thread provider must be claude, saw ${thread.provider}.`,
              );
              check(
                thread.provider_session_id === "e2e-claude-repo-1",
                `The imported thread must keep the native session id, saw ${thread.provider_session_id}.`,
              );

              const turnsResponse = await apiJson(
                page,
                `/api/threads/${thread.thread_id}/turns`,
              );
              const turns = Array.isArray(turnsResponse)
                ? turnsResponse
                : turnsResponse.turns;
              check(
                turns.length === 2,
                `The imported thread must hold two turns, saw ${turns.length}.`,
              );
              check(
                turns[0].user_message?.text === "E2E import hello 1",
                "The imported thread lost its first user prompt.",
              );
              check(
                turns[0].assistant_message === "E2E imported answer 1",
                "The imported thread lost its first assistant answer.",
              );
              check(
                turns[1].user_message?.text === "E2E import follow-up 1",
                "The imported thread lost its second user prompt.",
              );
              check(
                turns[1].assistant_message ===
                  "E2E imported follow-up answer 1",
                "The imported thread lost its second assistant answer.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S07",
            "Settings Providers shows the Agent setup section with an enabled guide action",
            async ({ check }) => {
              const dialog = await openSettingsCategory(page, "Providers");
              const section = dialog.locator(
                'section[aria-label="Agent setup"]',
              );
              await section.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                await section
                  .getByRole("heading", { name: "Agent setup", exact: true })
                  .isVisible(),
                "Settings Providers must title the Agent setup section.",
              );
              const openGuide = dialog.getByRole("button", {
                name: "Open first-run guide",
                exact: true,
              });
              await openGuide.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                !(await openGuide.isDisabled()),
                "Open first-run guide must be enabled on a local embedded host.",
              );
              check(
                (await section.locator("li[data-setup-provider-id]").count()) >=
                  1,
                "The Agent setup section must list at least one first-class agent.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S08",
            "Reopening the guide backfills one appended turn and opens the session",
            async ({ check }) => {
              appendBackfillTurn(home, ctx.sandbox.repoRoot, {
                sessionId: "e2e-claude-repo-1",
                userText: "E2E backfill follow-up",
                assistantText: "E2E backfill answer",
              });
              const dialog = page.getByRole("dialog", { name: "Settings" });
              await dialog.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await dialog
                .getByRole("button", {
                  name: "Open first-run guide",
                  exact: true,
                })
                .click();
              await waitForOnboardingReady(page);
              await page
                .getByRole("button", { name: "Find sessions", exact: true })
                .click();
              const row = sessionRow(page, "E2E import hello 1").first();
              await row.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const backfill = row.getByRole("button", {
                name: "Backfill +1",
                exact: true,
              });
              await backfill.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              check(
                await backfill.isVisible(),
                "A session with one appended turn must offer Backfill +1.",
              );
              await backfill.click();
              await page
                .getByText("Backfilled 1 messages, no duplicates", {
                  exact: true,
                })
                .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              await row
                .getByText("Already in Braid · up to date", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              await row
                .getByText("3 messages", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              const openSession = row.getByRole("button", {
                name: "Open session",
                exact: true,
              });
              await openSession.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await openSession.click();
              await page
                .locator(SETUP_PAGE)
                .waitFor({ state: "hidden", timeout: LONG_TIMEOUT });
              await page
                .locator(TIMELINE)
                .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              await waitForTimelineText(page, [
                "E2E backfill follow-up",
                "E2E backfill answer",
              ]);
              const timelineText =
                (await page.locator(TIMELINE).textContent()) ?? "";
              check(
                timelineText.includes("E2E backfill follow-up"),
                "Opening the session must render the backfilled user prompt.",
              );
              check(
                timelineText.includes("E2E backfill answer"),
                "Opening the session must render the backfilled assistant answer.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S09",
            "Open first-run guide shows the guide and Back returns to the workbench",
            async ({ check }) => {
              const dialog = await openSettingsCategory(page, "Providers");
              await dialog
                .getByRole("button", {
                  name: "Open first-run guide",
                  exact: true,
                })
                .click();
              await page
                .locator(SETUP_PAGE)
                .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              await page
                .getByRole("heading", {
                  name: "You're set.",
                  exact: true,
                })
                .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              const back = page
                .locator(SETUP_PAGE)
                .getByRole("button", { name: "Back", exact: true });
              await back.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await back.click();
              await page
                .locator(SETUP_PAGE)
                .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
              await waitForWorkbench(page);
              check(
                (await page.locator(SETUP_PAGE).count()) === 0,
                "Back from the reopened guide must return to the workbench.",
              );
              check(
                await page
                  .getByRole("button", { name: "Search threads", exact: true })
                  .isVisible(),
                "The workbench shell must be visible after leaving the guide.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S10",
            "A reload keeps the workbench and never reopens the first-run guide",
            async ({ check }) => {
              await page.reload({ waitUntil: "networkidle" });
              await waitForWorkbench(page);
              await projectFolder(page, "e2e-repo").waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              check(
                (await page.locator(SETUP_PAGE).count()) === 0,
                "Reload auto-opened the first-run guide despite agentSetup.completedAt.",
              );
              check(
                await page
                  .getByRole("button", { name: "Search threads", exact: true })
                  .isVisible(),
                "The paired workbench must stay visible after reload.",
              );
              check(
                (await page
                  .getByRole("heading", { name: "You're set.", exact: true })
                  .count()) === 0,
                "The onboarding heading must not render after reload.",
              );
            },
            { page },
          );
        } finally {
          await host.stop();
        }
      },
    }),

    defineCase({
      id: "S15-C02",
      title: "Empty local history shows the no-session-history state",
      tags: ["onboarding"],
      async run(ctx) {
        const { host } = await startOnboardingHost(ctx, "s15-empty", {
          seedHistory: false,
        });
        const page = await ctx.newPage({
          host,
          authenticated: false,
          onboarded: false,
        });
        try {
          await ctx.step(
            "S15-C02-S01",
            "Pair a fresh local host whose HOME holds no agent history",
            async ({ check }) => {
              await page.goto(host.baseUrl, { waitUntil: "networkidle" });
              await page
                .locator("#pairing-code")
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              await pairThroughUi(page, host.pairingCode);
              await waitForOnboardingReady(page);
              check(
                (await page.locator(SETUP_PAGE).isVisible()) === true,
                "The first-run agent guide did not open on the fresh host.",
              );
              check(
                await page
                  .getByRole("heading", { name: "You're set.", exact: true })
                  .isVisible(),
                "The fresh host must still report the ready fake provider.",
              );
              check(
                await page
                  .getByRole("heading", {
                    name: "Agent session history",
                    exact: true,
                  })
                  .isVisible(),
                "The fresh guide must offer the Agent session history panel.",
              );
              check(
                await page
                  .getByRole("button", {
                    name: "Find sessions",
                    exact: true,
                  })
                  .isVisible(),
                "The fresh guide must offer Find sessions.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C02-S02",
            "Scanning with no seeded history reports the empty state and Scan again",
            async ({ check }) => {
              await page
                .getByRole("button", {
                  name: "Find sessions",
                  exact: true,
                })
                .click();
              const empty = page.getByText("No session history found", {
                exact: true,
              });
              await empty.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              const scanAgain = page.getByRole("button", {
                name: "Scan again",
                exact: true,
              });
              await scanAgain.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                await empty.isVisible(),
                "An empty scan must explain that no session history was found.",
              );
              check(
                await scanAgain.isVisible(),
                "The empty state must offer Scan again.",
              );
              check(
                (await page
                  .getByRole("checkbox", {
                    name: "Select all projects",
                    exact: true,
                  })
                  .count()) === 0,
                "The empty state must not render candidate selection controls.",
              );
              const bodyText = (await page.locator("body").textContent()) ?? "";
              check(
                !/\bImport \d+ projects? and (?:its|their) threads\b/.test(
                  bodyText,
                ) &&
                  !bodyText.includes("From your Claude Code and Codex history"),
                "The empty state must not render an old project import summary.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C02-S03",
            "Scan again keeps the empty state without inventing candidates",
            async ({ check }) => {
              await page
                .getByRole("button", { name: "Scan again", exact: true })
                .click();
              await page
                .getByText("No session history found", { exact: true })
                .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              const scanAgain = page.getByRole("button", {
                name: "Scan again",
                exact: true,
              });
              await scanAgain.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                !(await scanAgain.isDisabled()),
                "Scan again must stay available after an empty rescan.",
              );
              check(
                (await page
                  .getByRole("checkbox", {
                    name: "Select all projects",
                    exact: true,
                  })
                  .count()) === 0,
                "A rescan must not render candidate selection controls.",
              );
            },
            { page },
          );
        } finally {
          await host.stop();
        }
      },
    }),
  ],
});
